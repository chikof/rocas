//! Text with placeholders: `~/Pictures/{year}/{month}`, `{date} {name}`.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::mem;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rocas_system::{clock, paths};

/// The file a template is filled in for.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    pub path: &'a Path,
    /// The folder the file belongs to. Not always the parent of `path`: a
    /// file still being worked on lives in a hidden work folder.
    pub home: &'a Path,
    /// When the file was last changed; the date placeholders use it.
    pub modified: SystemTime,
}

/// A parsed template.
///
/// Placeholders: `{name}` (with extension), `{stem}`, `{ext}` (lower case,
/// no dot), `{path}`, `{dir}` (the home folder), `{parent}` (its name),
/// `{year}`, `{month}`, `{day}`, `{date}` (2026-12-29), `{time}` (14-05-09).
/// `{{` and `}}` are literal braces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    text: String,
    parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Field(Field),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Stem,
    Ext,
    Path,
    Dir,
    Parent,
    Year,
    Month,
    Day,
    Date,
    Time,
}

const FIELDS: [(&str, Field); 11] = [
    ("name", Field::Name),
    ("stem", Field::Stem),
    ("ext", Field::Ext),
    ("path", Field::Path),
    ("dir", Field::Dir),
    ("parent", Field::Parent),
    ("year", Field::Year),
    ("month", Field::Month),
    ("day", Field::Day),
    ("date", Field::Date),
    ("time", Field::Time),
];

impl Template {
    /// Parses `text`; the error names the unknown placeholder and lists the
    /// known ones.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(['{', '}']) {
            literal.push_str(&rest[..at]);
            let brace = &rest[at..=at];
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix(brace) {
                literal.push_str(brace);
                rest = after;
                continue;
            }
            if brace == "}" {
                return Err(format!(
                    "'{text}' has a '}}' with no '{{' before it; write '}}}}' for a plain brace"
                ));
            }
            let Some((name, after)) = rest.split_once('}') else {
                return Err(format!(
                    "'{text}' has a '{{' that is never closed; write '{{{{' for a plain brace"
                ));
            };
            let Some(&(_, field)) = FIELDS
                .iter()
                .find(|(known, _)| *known == name)
            else {
                let known = FIELDS
                    .map(|(known, _)| format!("{{{known}}}"))
                    .join(", ");
                return Err(format!(
                    "'{text}' has the unknown placeholder '{{{name}}}'; known ones are {known}"
                ));
            };
            if !literal.is_empty() {
                parts.push(Part::Text(mem::take(&mut literal)));
            }
            parts.push(Part::Field(field));
            rest = after;
        }
        literal.push_str(rest);
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        Ok(Self { text: text.to_owned(), parts })
    }

    /// Fills in the placeholders. A value taken from a file name never adds a
    /// path separator and never becomes `.` or `..`, so a hostile name cannot
    /// point a folder template elsewhere.
    pub fn render(&self, facts: &Facts<'_>) -> String {
        let mut civil = None;
        let mut modified = || *civil.get_or_insert_with(|| clock::local(facts.modified));
        let path = facts.path;
        let mut out = String::with_capacity(self.text.len());
        for part in &self.parts {
            let field = match part {
                Part::Text(text) => {
                    out.push_str(text);
                    continue;
                },
                Part::Field(field) => *field,
            };
            // Writing to a `String` cannot fail.
            match field {
                Field::Name => push_value(&mut out, &lossy(path.file_name())),
                Field::Stem => push_value(&mut out, &lossy(path.file_stem())),
                Field::Ext => push_value(&mut out, &lossy(path.extension()).to_lowercase()),
                Field::Path => out.push_str(&path.to_string_lossy()),
                Field::Dir => out.push_str(&facts.home.to_string_lossy()),
                Field::Parent => out.push_str(&lossy(facts.home.file_name())),
                Field::Year => {
                    let _ = write!(out, "{:04}", modified().year);
                },
                Field::Month => {
                    let _ = write!(out, "{:02}", modified().month);
                },
                Field::Day => {
                    let _ = write!(out, "{:02}", modified().day);
                },
                Field::Date => {
                    let at = modified();
                    let _ = write!(out, "{:04}-{:02}-{:02}", at.year, at.month, at.day);
                },
                Field::Time => {
                    let at = modified();
                    let _ = write!(out, "{:02}-{:02}-{:02}", at.hour, at.minute, at.second);
                },
            }
        }
        out
    }

    /// The folder or file the template names: a leading `~` is the home folder,
    /// and a relative result lies in `facts.home`.
    pub fn render_path(&self, facts: &Facts<'_>) -> PathBuf {
        let path = PathBuf::from(self.render(facts));
        facts
            .home
            .join(if self.starts_at_home() { paths::expand_home(&path) } else { path })
    }

    /// Whether the template itself starts with `~`. One that comes from a file
    /// name is an ordinary character.
    pub fn starts_at_home(&self) -> bool {
        let Some(Part::Text(text)) = self.parts.first() else {
            return false;
        };
        text.strip_prefix('~')
            .is_some_and(|rest| {
                rest.starts_with(['/', '\\']) || (rest.is_empty() && self.parts.len() == 1)
            })
    }

    /// The text to use when there is no placeholder to fill in.
    pub fn literal(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [] => Some(""),
            [Part::Text(text)] => Some(text),
            _ => None,
        }
    }

    /// Whether every piece of a path that [`render`](Self::render) inserts is
    /// the real one, not one with invalid Unicode replaced by `U+FFFD`.
    pub fn is_exact(&self, facts: &Facts<'_>) -> bool {
        self.parts.iter().all(|part| {
            let Part::Field(field) = part else {
                return true;
            };
            let value = match field {
                Field::Name => facts.path.file_name(),
                Field::Stem => facts.path.file_stem(),
                Field::Ext => facts.path.extension(),
                Field::Path => Some(facts.path.as_os_str()),
                Field::Dir => Some(facts.home.as_os_str()),
                Field::Parent => facts.home.file_name(),
                Field::Year | Field::Month | Field::Day | Field::Date | Field::Time => None,
            };
            value.is_none_or(|value| value.to_str().is_some())
        })
    }

    /// The text it was parsed from.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

fn lossy(part: Option<&OsStr>) -> std::borrow::Cow<'_, str> {
    part.unwrap_or_default()
        .to_string_lossy()
}

/// Appends a piece of a file name so that it stays one harmless piece of a
/// path.
fn push_value(out: &mut String, value: &str) {
    if value == "." || value == ".." {
        out.push('_');
        return;
    }
    out.extend(value.chars().map(
        |c| {
            if matches!(c, '/' | '\\') || c.is_control() { '_' } else { c }
        },
    ));
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    fn render(template: &str, path: &str) -> String {
        Template::parse(template)
            .expect("test template is valid")
            .render(&Facts {
                path: Path::new(path),
                home: Path::new("/home/u/Downloads"),
                modified: UNIX_EPOCH,
            })
    }

    #[test]
    fn name_parts_are_filled_in() {
        assert_eq!(render("{name}|{stem}|{ext}", "/in/Report.PDF"), "Report.PDF|Report|pdf");
        assert_eq!(render("{stem}|{ext}", "/in/archive.tar.gz"), "archive.tar|gz");
        assert_eq!(render("{stem}|{ext}|", "/in/Makefile"), "Makefile||");
        assert_eq!(render("{stem}|{ext}|", "/in/.bashrc"), ".bashrc||");
    }

    #[test]
    fn paths_and_folders_are_inserted_unchanged() {
        assert_eq!(
            render("{path} {dir} {parent}", "/in/a.txt"),
            "/in/a.txt /home/u/Downloads Downloads"
        );
    }

    #[test]
    fn only_a_tilde_written_in_the_template_is_the_home_folder() {
        let user = dirs::home_dir().expect("tests run with a home folder");
        let inbox = Path::new("/home/u/Downloads");
        let path = |template: &str, file: &str| {
            Template::parse(template)
                .expect("test template is valid")
                .render_path(&Facts {
                    path: Path::new(file),
                    home: inbox,
                    modified: UNIX_EPOCH,
                })
        };

        assert_eq!(path("~/sorted/{stem}", "/in/a.tar"), user.join("sorted/a"));
        assert_eq!(path("~", "/in/a.tar"), user.join(""));
        assert_eq!(path("{stem}", "/in/~.tar"), inbox.join("~"));
        assert_eq!(path("{name}/x", "/in/~"), inbox.join("~/x"));
        assert_eq!(path("~{stem}", "/in/a.tar"), inbox.join("~a"));
        assert_eq!(path("sorted", "/in/a.tar"), inbox.join("sorted"));
    }

    #[test]
    fn a_template_without_placeholders_is_literal() {
        let literal = |text: &str| {
            Template::parse(text)
                .expect("test template is valid")
                .literal()
                .map(str::to_owned)
        };

        assert_eq!(literal("~/bin/{{x}}.sh").as_deref(), Some("~/bin/{x}.sh"));
        assert_eq!(literal("{dir}/s.sh"), None);
    }

    #[test]
    fn doubled_braces_are_literal() {
        assert_eq!(render("{{name}} {{{stem}}}", "/in/a.txt"), "{name} {a}");
    }

    #[test]
    fn a_name_cannot_climb_out_of_a_folder() {
        assert_eq!(render("sorted/{stem}", "/in/...pdf"), "sorted/_");
        assert_eq!(render("sorted/{stem}", "/in/..pdf"), "sorted/_");
        assert_eq!(render("{name}", "/in/a\nb\u{7f}.txt"), "a_b_.txt");
        assert_eq!(render("{ext}", "/in/a.t\tx"), "t_x");
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_name_is_replaced() {
        assert_eq!(render("{name}|{stem}", "/in/..\\x.txt"), ".._x.txt|.._x");
    }

    #[test]
    fn dates_come_from_the_change_time_in_local_time() {
        // 2026-03-15T12:34:56Z is in March 2026 in every time zone.
        let modified = UNIX_EPOCH + Duration::from_secs(1_773_578_096);
        let facts = Facts {
            path: Path::new("/in/a.txt"),
            home: Path::new("/in"),
            modified,
        };
        let text = |template| {
            Template::parse(template)
                .expect("test template is valid")
                .render(&facts)
        };
        assert_eq!(text("{year}/{month}"), "2026/03");

        let at = clock::local(modified);
        assert_eq!(text("{day}"), format!("{:02}", at.day));
        assert_eq!(text("{date}"), format!("2026-03-{:02}", at.day));
        assert_eq!(text("{time}"), format!("{:02}-{:02}-56", at.hour, at.minute));
    }

    #[test]
    fn bad_templates_are_refused() {
        for text in ["{", "a{name", "}", "a}b", "{}", "{nonsense}", "{Name}"] {
            assert!(Template::parse(text).is_err(), "{text}");
        }
        let error = Template::parse("x/{nonsense}").expect_err("nonsense is not a placeholder");
        assert!(error.contains("{nonsense}") && error.contains("{name}, {stem}"), "{error}");
    }

    #[test]
    fn the_source_text_is_kept() {
        let text = "~/Pictures/{year}/{{x}}";
        assert_eq!(
            Template::parse(text)
                .expect("valid")
                .as_str(),
            text
        );
    }
}
