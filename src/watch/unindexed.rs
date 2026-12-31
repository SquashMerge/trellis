//! Changes in folders that the index leaves out (#2099).
//!
//! Once a comparison with the disk has covered every reported change, ingress drops changes
//! inside the folders that comparison left out. Whatever it can't tell counts.
use super::{Event, EventKind, ModifyKind, relevant_input, source, whole_checkout};
use crate::capture::Capture;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// The folders one comparison left out, by path, and by device and inode, so that a folder that
/// took the place of one since isn't taken for it.
#[derive(Debug)]
pub(crate) struct Unindexed {
    /// The checkout root as configured, and as resolved: events may use either.
    roots: [PathBuf; 2],
    walked: BTreeSet<PathBuf>,
    left_out: BTreeMap<PathBuf, (u64, u64)>,
}

/// What a change is to the index, for telemetry. Fixed names: never a path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChangeKind {
    pub(crate) what: &'static str,
    pub(crate) how: &'static str,
}

impl Unindexed {
    pub(crate) fn of(capture: &Capture, root: &Path) -> Self {
        let resolved = capture.physical_root();
        let relative = |path: &Path| path.strip_prefix(resolved).ok().map(Path::to_owned);
        let identities: HashSet<_> = capture.walked_folders().map(|(_, id)| id).collect();
        let left_out = capture
            .left_out_folders()
            // The same folder reached twice, such as through a mount, is also one it walked.
            .filter(|(_, id)| !identities.contains(id))
            .filter_map(|(path, id)| Some((relative(path)?, id)))
            .collect();
        let walked = capture
            .walked_folders()
            .filter_map(|(path, _)| relative(path))
            .collect();
        Self {
            roots: [root.to_owned(), resolved.to_owned()],
            walked,
            left_out,
        }
    }

    /// Whether every path `event` names lies inside a folder the comparison left out.
    pub(crate) fn ignores(&self, event: &Event, executable: Option<&Path>) -> bool {
        // A program that no longer resolves may be the very thing that changed.
        let Some(executable) = executable else {
            return false;
        };
        let Ok(resolved) = fs::canonicalize(executable) else {
            return false;
        };
        !self.roots.iter().any(|root| whole_checkout(event, root))
            && event.paths.iter().all(|path| {
                path != executable
                    && fs::canonicalize(path).ok().as_ref() != Some(&resolved)
                    && self.left_out(path)
            })
    }

    /// Whether `event` removes or renames a folder the comparison walked. An ignore file in it
    /// goes without an event of its own.
    fn moves_walked_folder(&self, event: &Event) -> bool {
        matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        ) && event.paths.iter().any(|path| {
            self.relative(path)
                .is_some_and(|relative| self.walked.contains(relative))
        })
    }

    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let relative = self
            .roots
            .iter()
            .find_map(|root| path.strip_prefix(root).ok())?;
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            .then_some(relative)
    }

    /// Whether `path` lies inside a folder the comparison left out, reached without a symbolic
    /// link. The folder itself doesn't: its own removal or renaming can matter.
    fn left_out(&self, path: &Path) -> bool {
        let Some(relative) = self.relative(path) else {
            return false;
        };
        let mut current = PathBuf::new();
        let mut inside = false;
        for part in relative.components() {
            current.push(part);
            let meta = match fs::symlink_metadata(self.roots[1].join(&current)) {
                Ok(meta) => meta,
                Err(error) => return inside && error.kind() == std::io::ErrorKind::NotFound,
            };
            if meta.is_symlink() {
                return false;
            }
            inside |= current != relative
                && meta.is_dir()
                && self.left_out.get(&current) == Some(&(meta.dev(), meta.ino()));
        }
        inside
    }

    /// The kind of `event`, as seen from this comparison.
    pub(crate) fn kind(&self, event: &Event) -> ChangeKind {
        let any = |test: fn(&Path) -> bool| {
            event
                .paths
                .iter()
                .any(|path| self.relative(path).is_some_and(test))
        };
        let what = if self.roots.iter().any(|root| whole_checkout(event, root)) {
            "lost_events"
        } else if event.paths.iter().all(|path| self.left_out(path)) {
            "left_out_folder"
        } else if names_ignore_file(event) {
            "ignore_file"
        } else if any(source) {
            "source"
        } else if any(|path| relevant_input(path) || crate::capture::config_input_name(path)) {
            "input"
        } else {
            "other"
        };
        let how = match event.kind {
            EventKind::Create(_) => "created",
            EventKind::Remove(_) => "removed",
            EventKind::Modify(ModifyKind::Name(_)) => "renamed",
            _ => "edited",
        };
        ChangeKind { what, how }
    }
}

/// Whether `path` names an ignore file, in any case.
fn is_ignore_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case(".gitignore") || name.eq_ignore_ascii_case(".ignore")
    })
}

fn names_ignore_file(event: &Event) -> bool {
    event.paths.iter().any(|path| is_ignore_file(path))
}

/// The newest covering comparison's [`Unindexed`], or `None` while every change counts.
/// Installed and cleared only under the watcher's ingress lock, so that a change is either
/// counted before an installation, which then doesn't happen, or judged again after it.
#[derive(Clone, Debug, Default)]
pub(super) struct Filter(Arc<Mutex<Option<Arc<Unindexed>>>>);

impl Filter {
    pub(super) fn get(&self) -> Option<Arc<Unindexed>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set(&self, unindexed: Option<Arc<Unindexed>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = unindexed;
    }
}

/// How ingress judged an event outside its lock.
pub(super) struct Judged {
    pub(super) ingress: super::Ingress,
    /// The filter it was judged by. Unset for an event that is noise to every filter.
    by: Option<Option<Arc<Unindexed>>>,
    /// The event switches the filter off.
    clears: bool,
}

/// Judge an event. This may read file metadata, so a callback runs it before taking its
/// liveness lock.
pub(super) fn judge(
    filter: &Filter,
    event: &notify::Result<Event>,
    root: &Path,
    executable: Option<&Path>,
) -> Judged {
    let mut judged = Judged {
        ingress: super::classify(event, root, executable),
        by: None,
        clears: false,
    };
    if judged.ingress != super::Ingress::Capture {
        return judged;
    }
    let filter = filter.get();
    match (event, &filter) {
        (Ok(event), Some(unindexed)) if unindexed.ignores(event, executable) => {
            judged.ingress = if super::changes_rules(event, root) {
                super::Ingress::Wake
            } else {
                super::Ingress::Drop
            };
        }
        (Ok(event), Some(unindexed)) => {
            judged.clears = whole_checkout(event, root)
                || unindexed.moves_walked_folder(event)
                || event
                    .paths
                    .iter()
                    .any(|path| is_ignore_file(path) && !unindexed.left_out(path));
        }
        (Err(_), _) => judged.clears = true,
        (Ok(_), None) => {}
    }
    judged.by = Some(filter);
    judged
}

impl Judged {
    /// Dropped whatever the filter says.
    pub(super) fn is_noise(&self) -> bool {
        self.ingress == super::Ingress::Drop && self.by.is_none()
    }

    /// The effect to apply, under the ingress lock. If the filter changed since it judged the
    /// event, the event counts and leaves no filter: it may be one the new filter missed.
    pub(super) fn settle(mut self, filter: &Filter) -> super::Ingress {
        if let Some(by) = &self.by {
            let same = match (by, &filter.get()) {
                (Some(by), Some(current)) => Arc::ptr_eq(by, current),
                (None, None) => true,
                _ => false,
            };
            if !same {
                self.ingress = super::Ingress::Capture;
            }
            if !same || self.clears {
                filter.set(None);
            }
        }
        self.ingress
    }
}

#[cfg(test)]
#[path = "unindexed_tests.rs"]
mod tests;
