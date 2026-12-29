//! `move`, `copy`, `rename`, `trash` and `delete`.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::{fmt, fs};

use rocas_system::mover::{self, OnConflict, Placed};
use rocas_system::{paths, trash};

use crate::action::{Action, Context, Done, Failure, Item};
use crate::template::{Facts, Template};
use crate::work::Work;

/// `move` and `copy`.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct PlaceConfig {
    /// Folder; may contain placeholders such as `{year}`
    pub to: String,
    /// New file name; may contain placeholders. Keeps the name when unset
    pub name: Option<String>,
    pub on_conflict: Option<OnConflict>,
}

impl From<String> for PlaceConfig {
    fn from(to: String) -> Self {
        Self { to, name: None, on_conflict: None }
    }
}

/// `rename`: a new name in the same folder.
#[derive(Debug, Clone, PartialEq, forgeconf::Config)]
#[config(deny_unknown_fields)]
pub struct RenameConfig {
    /// New file name with placeholders, extension included
    pub to: String,
    pub on_conflict: Option<OnConflict>,
}

impl From<String> for RenameConfig {
    fn from(to: String) -> Self {
        Self { to, on_conflict: None }
    }
}

/// [`mover::move_to`] or [`mover::copy_to`].
type Transfer = fn(&Path, &Path, &OsStr, OnConflict) -> io::Result<Placed>;

/// A folder and maybe a new name, both templates.
#[derive(Debug)]
pub struct Place {
    to: Template,
    name: Option<Template>,
    on_conflict: OnConflict,
}

impl Place {
    pub fn compile(config: &PlaceConfig, on_conflict: OnConflict) -> Result<Self, String> {
        Ok(Self {
            to: Template::parse(&config.to)?,
            name: config
                .name
                .as_deref()
                .map(Template::parse)
                .transpose()?,
            on_conflict: config
                .on_conflict
                .unwrap_or(on_conflict),
        })
    }

    /// The folder `item` goes to: `~` expanded, a relative one taken from the
    /// item's home folder.
    fn folder(&self, item: &Item) -> Result<PathBuf, Failure> {
        Ok(item.home.join(self.target(item)?))
    }

    /// [`folder`](Self::folder) before a relative one is taken from the home
    /// folder.
    fn target(&self, item: &Item) -> Result<PathBuf, Failure> {
        Ok(self.target_for(&facts(item)?))
    }

    fn target_for(&self, facts: &Facts<'_>) -> PathBuf {
        let folder = PathBuf::from(self.to.render(facts));
        // Only a `~` the user wrote: a file named `~` must not mean home.
        if self.to.as_str().starts_with('~') { paths::expand_home(&folder) } else { folder }
    }

    fn move_file(&self, item: &Item) -> Result<Done, Failure> {
        self.move_file_as(item, self.on_conflict)
    }

    /// [`move_file`](Self::move_file) with another conflict policy.
    fn move_file_as(&self, item: &Item, on_conflict: OnConflict) -> Result<Done, Failure> {
        let (folder, to) = self.transfer(item, mover::move_to, "move", on_conflict)?;
        let note = format!("moved {} to {}", short(&item.path), to.display());
        Ok(moved(Item { path: to, home: folder }, note))
    }

    fn copy_file(&self, item: &Item) -> Result<Done, Failure> {
        self.copy_file_as(item, self.on_conflict)
    }

    /// [`copy_file`](Self::copy_file) with another conflict policy.
    fn copy_file_as(&self, item: &Item, on_conflict: OnConflict) -> Result<Done, Failure> {
        let (folder, to) = self.transfer(item, mover::copy_to, "copy", on_conflict)?;
        // Nothing was written, so a later `delete` would take the only copy.
        if mover::is_same_file(&item.path, &to) {
            return Err(Failure::Skipped(format!(
                "'{}' already is in the folder '{}', so it is not copied and the rest of the rule \
                 is skipped",
                item.path.display(),
                folder.display()
            )));
        }
        let note = format!("copied {} to {}", short(&item.path), to.display());
        Ok(Done {
            files: vec![item.clone()],
            left: vec![to],
            original: None,
            incomplete: false,
            note,
        })
    }

    /// The file [`move_file`](Self::move_file) or
    /// [`copy_file`](Self::copy_file) would overwrite, when `on_conflict` lets
    /// it.
    fn replaces(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        if self.on_conflict != OnConflict::Overwrite {
            return Ok(None);
        }
        let (folder, name) = self.destination(item)?;
        Ok(Some(folder.join(name)))
    }

    /// Whether `file` is in that folder already. A folder whose path ends in a
    /// relative destination is that folder too: `PDF/a.pdf` does not move on
    /// to `PDF/PDF`.
    fn is_home(&self, file: &Path) -> bool {
        let Some(parent) = file.parent() else {
            return false;
        };
        let item = Item {
            path: file.to_path_buf(),
            home: parent.to_path_buf(),
        };
        self.target(&item)
            .is_ok_and(|target| target.is_relative() && ends_in(parent, &target))
            // Canonical paths see through symlinks, Windows path prefixes and case.
            || self.folder(&item).is_ok_and(|folder| {
                matches!(
                    (fs::canonicalize(folder), fs::canonicalize(parent)),
                    (Ok(to), Ok(from)) if to == from
                )
            })
    }

    /// The folder and the name `item` is to get there.
    fn destination<'a>(&self, item: &'a Item) -> Result<(PathBuf, Cow<'a, OsStr>), Failure> {
        let facts = facts(item)?;
        let folder = facts.home.join(self.target_for(&facts));
        let name = match &self.name {
            Some(template) => Cow::Owned(OsString::from(file_name(template, &facts)?)),
            None => Cow::Borrowed(item.path.file_name().ok_or_else(|| {
                Failure::Failed(format!("'{}' has no file name", item.path.display()))
            })?),
        };
        Ok((folder, name))
    }

    /// Returns the destination folder and where in it the file went.
    fn transfer(
        &self,
        item: &Item,
        transfer: Transfer,
        verb: &str,
        on_conflict: OnConflict,
    ) -> Result<(PathBuf, PathBuf), Failure> {
        let (folder, name) = self.destination(item)?;
        let result = transfer(&item.path, &folder, &name, on_conflict);
        let to = placed(result, verb, &item.path, &folder.join(&name))?;
        Ok((folder, to))
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to.as_str())?;
        if let Some(name) = &self.name {
            write!(f, " as {}", name.as_str())?;
        }
        Ok(())
    }
}

/// `move`: the rule goes on with the file in its new folder.
#[derive(Debug)]
pub struct Move(pub Place);

impl Action for Move {
    fn run(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        self.0.move_file(item)
    }

    fn is_slow(&self) -> bool {
        false
    }

    fn is_home(&self, file: &Path) -> bool {
        self.0.name.is_none() && self.0.is_home(file)
    }

    fn places_into(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        self.0.folder(item).map(Some)
    }

    fn replaces(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        self.0.replaces(item)
    }

    fn run_sparing(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        self.0
            .move_file_as(item, OnConflict::Rename)
    }
}

impl fmt::Display for Move {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "move to {}", self.0)
    }
}

/// `copy`: the rule goes on with the file where it was.
#[derive(Debug)]
pub struct Copy(pub Place);

impl Action for Copy {
    fn run(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        self.0.copy_file(item)
    }

    fn is_slow(&self) -> bool {
        false
    }

    fn places_into(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        self.0.folder(item).map(Some)
    }

    fn replaces(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        self.0.replaces(item)
    }

    fn run_sparing(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        self.0
            .copy_file_as(item, OnConflict::Rename)
    }
}

impl fmt::Display for Copy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "copy to {}", self.0)
    }
}

#[derive(Debug)]
pub struct Rename {
    to: Template,
    on_conflict: OnConflict,
}

impl Rename {
    pub fn compile(config: &RenameConfig, on_conflict: OnConflict) -> Result<Self, String> {
        Ok(Self {
            to: Template::parse(&config.to)?,
            on_conflict: config
                .on_conflict
                .unwrap_or(on_conflict),
        })
    }

    fn rename_file(&self, item: &Item) -> Result<Done, Failure> {
        let name = OsString::from(file_name(&self.to, &facts(item)?)?);
        let folder = item
            .path
            .parent()
            .unwrap_or_else(|| Path::new(""));
        let result = mover::move_to(&item.path, folder, &name, self.on_conflict);
        let to = placed(result, "rename", &item.path, &folder.join(&name))?;
        let note = format!("renamed {} to {}", short(&item.path), short(&to));
        Ok(moved(Item { path: to, home: item.home.clone() }, note))
    }
}

impl Action for Rename {
    fn run(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        self.rename_file(item)
    }

    fn is_slow(&self) -> bool {
        false
    }

    fn places_into(&self, item: &Item) -> Result<Option<PathBuf>, Failure> {
        Ok(item
            .path
            .parent()
            .map(Path::to_path_buf))
    }
}

impl fmt::Display for Rename {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rename to {}", self.to.as_str())
    }
}

#[derive(Debug)]
pub struct Trash;

impl Action for Trash {
    fn run(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        trash_file(item)
    }

    fn is_slow(&self) -> bool {
        false
    }

    fn removes_input(&self) -> bool {
        true
    }

    fn ends_rule(&self) -> Option<&'static str> {
        Some("`trash` leaves no file, so no action or `destination` can come after it")
    }
}

impl fmt::Display for Trash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("move to the trash")
    }
}

#[derive(Debug)]
pub struct Delete;

impl Action for Delete {
    fn run(&self, item: &Item, _work: &Work, _cx: &Context<'_>) -> Result<Done, Failure> {
        delete_file(item)
    }

    fn is_slow(&self) -> bool {
        false
    }

    fn removes_input(&self) -> bool {
        true
    }

    fn ends_rule(&self) -> Option<&'static str> {
        Some("`delete` leaves no file, so no action or `destination` can come after it")
    }
}

impl fmt::Display for Delete {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("delete")
    }
}

fn trash_file(item: &Item) -> Result<Done, Failure> {
    // A work file is rocas's own: nothing of the user's is in it.
    let work = mover::is_work(&item.path);
    let removed = if work { fs::remove_file(&item.path) } else { trash::trash(&item.path) };
    removed.map_err(|error| {
        failure(error, &item.path, || format!("cannot move '{}' to the trash", item.path.display()))
    })?;
    let note = if work {
        format!("deleted the unfinished {}", short(&item.path))
    } else {
        format!("moved {} to the trash", short(&item.path))
    };
    Ok(removed_file(note))
}

fn delete_file(item: &Item) -> Result<Done, Failure> {
    fs::remove_file(&item.path).map_err(|error| {
        failure(error, &item.path, || format!("cannot delete '{}'", item.path.display()))
    })?;
    Ok(removed_file(format!("deleted {}", short(&item.path))))
}

/// The file is now `to`.
fn moved(to: Item, note: String) -> Done {
    Done {
        files: vec![to],
        left: Vec::new(),
        original: None,
        incomplete: false,
        note,
    }
}

fn removed_file(note: String) -> Done {
    Done {
        files: Vec::new(),
        left: Vec::new(),
        original: None,
        incomplete: false,
        note,
    }
}

/// Whether the last parts of `folder` are those of the relative path `tail`.
fn ends_in(folder: &Path, tail: &Path) -> bool {
    let mut parts = folder.components().rev();
    tail.components()
        .rev()
        .filter(|wanted| *wanted != Component::CurDir)
        .all(|wanted| {
            parts
                .next()
                .is_some_and(|part| paths::same_part(part, wanted))
        })
}

fn short(path: &Path) -> std::path::Display<'_> {
    path.file_name()
        .map_or(path, Path::new)
        .display()
}

fn facts(item: &Item) -> Result<Facts<'_>, Failure> {
    item.facts().map_err(|error| {
        if error.kind() == ErrorKind::NotFound { Failure::Gone } else { error.into() }
    })
}

/// A source that is not there means the file is gone; any other problem is
/// reported with `context`.
fn failure(error: io::Error, source: &Path, context: impl FnOnce() -> String) -> Failure {
    match fs::symlink_metadata(source) {
        Err(e) if e.kind() == ErrorKind::NotFound => Failure::Gone,
        _ if mover::is_busy(&error) => Failure::Busy(error),
        _ => Failure::Failed(format!("{}: {error}", context())),
    }
}

/// The mover's answer in the words of a rule.
fn placed(
    result: io::Result<Placed>,
    verb: &str,
    from: &Path,
    wanted: &Path,
) -> Result<PathBuf, Failure> {
    match result {
        Ok(Placed::At(to)) => Ok(to),
        Ok(Placed::Skipped) => Err(Failure::Skipped(format!(
            "'{}' already exists, so on_conflict = \"skip\" leaves '{}' where it is",
            wanted.display(),
            from.display()
        ))),
        Err(error) => Err(failure(error, from, || {
            format!("cannot {verb} '{}' to '{}'", from.display(), wanted.display())
        })),
    }
}

/// The file name `template` gives for this file: one name, never a path.
fn file_name(template: &Template, facts: &Facts<'_>) -> Result<String, Failure> {
    let name = template.render(facts);
    if matches!(name.as_str(), "" | "." | "..") || name.contains(std::path::is_separator) {
        return Err(Failure::Failed(format!(
            "the name template '{}' gives '{name}', which is not a file name; change it in \
             rocas.toml",
            template.as_str()
        )));
    }
    Ok(if cfg!(windows) { windows_safe(&name) } else { name })
}

/// Replaces what Windows does not allow in a file name with `_`.
fn windows_safe(name: &str) -> String {
    let end = name.trim_end_matches(['.', ' ']).len();
    name.char_indices()
        .map(|(at, c)| if at >= end || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "rocas-files-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn item(&self, name: &str) -> Item {
            let path = self.0.join(name);
            fs::write(&path, name).unwrap();
            Item { path, home: self.0.clone() }
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn place(to: &str, name: Option<&str>, on_conflict: OnConflict) -> Place {
        let config = PlaceConfig {
            to: to.into(),
            name: name.map(Into::into),
            on_conflict: None,
        };
        Place::compile(&config, on_conflict).unwrap()
    }

    #[test]
    fn a_relative_destination_is_inside_the_home_folder() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");

        let done = place("docs", None, OnConflict::Rename)
            .move_file(&item)
            .unwrap();

        let docs = dir.0.join("docs");
        assert_eq!(
            done.files,
            [Item {
                path: docs.join("a.pdf"),
                home: docs.clone()
            }]
        );
        assert_eq!(done.left, Vec::<PathBuf>::new());
        assert_eq!(done.note, format!("moved a.pdf to {}", docs.join("a.pdf").display()));
        assert!(!item.path.exists());
    }

    #[test]
    fn a_copy_leaves_the_item_in_place() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");

        let done = place("backup", Some("b.pdf"), OnConflict::Rename)
            .copy_file(&item)
            .unwrap();

        assert_eq!(done.files, std::slice::from_ref(&item));
        assert_eq!(done.left, [dir.0.join("backup").join("b.pdf")]);
        assert!(item.path.exists());
    }

    #[test]
    fn a_copy_onto_itself_stops_the_rule_and_a_move_onto_itself_succeeds() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");
        let here = place(".", None, OnConflict::Overwrite);

        let copied = here.copy_file(&item).unwrap_err();
        let moved = here.move_file(&item);

        assert!(
            matches!(&copied, Failure::Skipped(text) if text.contains("already is in")),
            "{copied}"
        );
        assert!(moved.is_ok());
        assert_eq!(fs::read_to_string(&item.path).unwrap(), "a.pdf");
    }

    #[test]
    fn a_name_that_is_a_path_is_refused_and_the_template_is_named() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");

        for template in ["x/{name}", "..", "."] {
            let failure = place("docs", Some(template), OnConflict::Rename)
                .move_file(&item)
                .unwrap_err();
            assert!(
                matches!(&failure, Failure::Failed(text) if text.contains(&format!("'{template}'"))),
                "{failure}"
            );
        }
        assert!(item.path.exists());
        assert!(!dir.0.join("docs").exists());
    }

    #[test]
    fn a_taken_name_is_skipped_and_named() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");
        dir.item("b.pdf");

        let failure = Rename::compile(&RenameConfig::from("b.pdf".to_string()), OnConflict::Skip)
            .unwrap()
            .rename_file(&item)
            .unwrap_err();

        let taken = dir
            .0
            .join("b.pdf")
            .display()
            .to_string();
        assert!(matches!(&failure, Failure::Skipped(text) if text.contains(&taken)), "{failure}");
        assert!(item.path.exists());
    }

    #[test]
    fn a_missing_source_is_gone() {
        let dir = Dir::new();
        let item = Item {
            path: dir.0.join("gone.pdf"),
            home: dir.0.clone(),
        };

        let moved = place("docs", None, OnConflict::Rename).move_file(&item);

        assert!(matches!(moved, Err(Failure::Gone)));
        assert!(matches!(delete_file(&item), Err(Failure::Gone)));
    }

    #[test]
    fn rename_stays_in_the_folder_of_the_item_and_keeps_its_home() {
        let dir = Dir::new();
        let step = dir.0.join(".rocas-1-1");
        fs::create_dir(&step).unwrap();
        fs::write(step.join("a.mp4"), "video").unwrap();
        let item = Item {
            path: step.join("a.mp4"),
            home: dir.0.clone(),
        };
        let rename =
            Rename::compile(&RenameConfig::from("b.mp4".to_string()), OnConflict::Rename).unwrap();

        let done = rename.rename_file(&item).unwrap();

        assert_eq!(
            done.files,
            [Item {
                path: step.join("b.mp4"),
                home: dir.0.clone()
            }]
        );
        assert_eq!(done.note, "renamed a.mp4 to b.mp4");
    }

    #[test]
    fn trashing_a_work_file_deletes_it() {
        let dir = Dir::new();
        let step = dir.0.join(".rocas-1-2");
        fs::create_dir(&step).unwrap();
        fs::write(step.join("a.mp4"), "video").unwrap();
        let item = Item {
            path: step.join("a.mp4"),
            home: dir.0.clone(),
        };

        let done = trash_file(&item).unwrap();

        assert_eq!(done.files, []);
        assert!(!item.path.exists());
    }

    #[test]
    fn delete_removes_the_file() {
        let dir = Dir::new();
        let item = dir.item("a.pdf");

        let done = delete_file(&item).unwrap();

        assert_eq!(done.files, []);
        assert_eq!(done.note, "deleted a.pdf");
        assert!(!item.path.exists());
    }

    #[test]
    fn characters_windows_refuses_are_replaced() {
        assert_eq!(windows_safe("a<b>c:d\"e|f?g*.txt"), "a_b_c_d_e_f_g_.txt");
        assert_eq!(windows_safe("name. ."), "name___");
        assert_eq!(windows_safe(".hidden"), ".hidden");
    }
}
