//! Watching the folders: keeping the watches in step with the plan and putting
//! the files already there in front of the tracker.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use notify::event::{CreateKind, ModifyKind, RenameMode};
use notify::{Event, EventKind};
use rocas_system::stat::Stat;

use super::Engine;
use crate::plan::{Plan, Root};
use crate::rule::File;
use crate::tracker::{FsProbe, Tracker};

/// How long to wait before looking for a missing watch folder again.
const ROOT_RETRY: Duration = Duration::from_mins(1);

/// The spellings of a file's path: some backends report canonical paths. Only
/// the given one is known while the directory is missing.
pub(super) fn spellings(path: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(2);
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon) = fs::canonicalize(dir)
    {
        paths.push(canon.join(name));
    }
    paths.push(path.to_path_buf());
    paths.dedup();
    paths
}

/// Which files a scan is about. With `scan_on_start` off, files that were
/// there before rocas are the user's to keep, whatever starts the scan.
#[derive(Debug, Clone, Copy)]
pub(super) enum Scope {
    All,
    /// Files changed or created since then.
    Since(SystemTime),
    /// Files a rule with `older_than` takes.
    Aged,
}

impl Scope {
    fn covers(self, plan: &Plan, path: &Path) -> bool {
        match self {
            Self::All => true,
            Self::Since(start) => fs::metadata(path).is_ok_and(|meta| {
                [meta.modified(), meta.created()]
                    .into_iter()
                    .flatten()
                    .any(|time| time >= start)
            }),
            Self::Aged => Stat::of(path).is_ok_and(|stat| {
                let file = File {
                    path,
                    len: stat.len,
                    modified: stat.modified,
                };
                plan.rule_for(&file, SystemTime::now())
                    .is_some_and(|rule| rule.waits_for_age())
            }),
        }
    }
}

/// Puts the files already under `dir` in front of the tracker.
pub(super) fn scan(tracker: &mut Tracker, dir: &Path, scope: Scope) {
    let now = Instant::now();
    let mut files = tracker.plan().scan(dir);
    files.retain(|file| scope.covers(tracker.plan(), file));
    for file in files {
        tracker.admit(file, now, &FsProbe);
    }
}

impl Engine {
    /// Makes the watches match the plan: drops those no longer wanted or whose
    /// folder is gone and tries every missing one. Returns how many were added
    /// and removed.
    pub(super) fn sync_watches(&mut self) -> (usize, usize) {
        let wanted = &self.tracker.plan().roots;
        let stale: Vec<Root> = self
            .watched
            .extract_if(.., |root| !wanted.contains(root) || !root.path.is_dir())
            .collect();
        for root in &stale {
            self.unwatch(&root.path);
        }

        let new: Vec<Root> = self
            .tracker
            .plan()
            .roots
            .iter()
            .filter(|root| !self.watched.contains(root))
            .cloned()
            .collect();
        let mut added = 0;
        let mut missing = Vec::new();
        for root in new {
            // The poll backend accepts folders that do not exist.
            let watched = if root.path.is_dir() {
                self.fs
                    .watch(&root.path, root.recursive)
                    .map_err(|e| e.to_string())
            } else {
                Err("there is no such folder".to_string())
            };
            match watched {
                Ok(()) => {
                    log::info!("Watching {} (recursive: {})", root.path.display(), root.recursive);
                    if self.config.watcher.scan_on_start {
                        scan(&mut self.tracker, &root.path, Scope::All);
                    }
                    self.watched.push(root);
                    added += 1;
                },
                Err(e) => {
                    if self.missing.contains(&root.path) {
                        log::debug!("Still cannot watch '{}': {e}", root.path.display());
                    } else {
                        log::error!(
                            "Cannot watch '{}': {e}. Create the folder, or change \
                             watcher.watch_paths or the rule's folders.",
                            root.path.display()
                        );
                    }
                    missing.push(root.path);
                },
            }
        }
        self.retry_at = (!missing.is_empty()).then(|| Instant::now() + ROOT_RETRY);
        self.missing = missing;
        self.watch_config_dir();
        (added, stale.len())
    }

    pub(super) fn unwatch(&mut self, path: &Path) {
        // The OS may have dropped the watch together with the folder.
        if let Err(e) = self.fs.unwatch(path) {
            log::debug!("Unwatching '{}': {e}", path.display());
        }
    }

    /// A watched folder that is removed or renamed loses its watch. It is set
    /// up again as soon as the folder is back.
    pub(super) fn check_roots(&mut self, event: &Event) {
        let certainly_gone = match event.kind {
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => true,
            EventKind::Modify(ModifyKind::Name(_)) => false,
            _ => return,
        };
        let lost: Vec<Root> = self
            .watched
            .extract_if(.., |root| {
                event.paths.contains(&root.path) && (certainly_gone || !root.path.is_dir())
            })
            .collect();
        if lost.is_empty() {
            return;
        }
        for root in &lost {
            self.unwatch(&root.path);
        }
        self.sync_watches();
    }

    /// Scans folders that appear below a recursive root: files can be in them
    /// before they are watched, and a folder moved in brings no file events.
    pub(super) fn scan_new_dirs(&mut self, event: &Event) {
        let may_be_a_folder = matches!(
            event.kind,
            EventKind::Create(CreateKind::Any | CreateKind::Folder | CreateKind::Other)
                | EventKind::Modify(ModifyKind::Name(_))
        );
        if !(may_be_a_folder && self.config.watcher.recursive) {
            return;
        }
        for path in &event.paths {
            // A root has its own rules for when it is scanned. Whether the
            // folder is below one, and not too deep, is up to the plan's scan,
            // which also knows the other spellings of the roots.
            let is_root = self
                .tracker
                .plan()
                .roots
                .iter()
                .any(|root| root.path == *path);
            if !is_root && path.is_dir() {
                scan(&mut self.tracker, path, Scope::All);
            }
        }
    }
}
