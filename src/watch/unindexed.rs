//! Changes in folders that the index leaves out (#2099).
//!
//! Once a comparison with the disk has covered every reported change, ingress drops changes
//! inside the folders that its walk left out, or would leave out if they are new. Whatever it
//! can't tell counts.
use super::{Event, EventKind, ModifyKind, relevant_input, source, whole_checkout};
use crate::capture::{AdmissionRules, Capture};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// The folders one comparison walked, and the rules by which it left out others.
pub(crate) struct Unindexed {
    /// The checkout root as configured, and as resolved: events may use either.
    roots: [PathBuf; 2],
    /// By path, with device and inode, so that a folder that took the place of one since isn't
    /// taken for it.
    walked: BTreeMap<PathBuf, (u64, u64)>,
    /// Their paths as [`any_case`] gives them.
    walked_any_case: HashSet<String>,
    identities: HashSet<(u64, u64)>,
    rules: AdmissionRules,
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
        let walked: BTreeMap<_, _> = capture
            .walked_folders()
            .filter_map(|(path, id)| Some((path.strip_prefix(resolved).ok()?.to_owned(), id)))
            .collect();
        Self {
            roots: [root.to_owned(), resolved.to_owned()],
            identities: walked.values().copied().collect(),
            walked_any_case: walked.keys().map(|path| any_case(path)).collect(),
            walked,
            rules: capture.admission_rules(),
        }
    }

    /// Whether every path `event` names lies inside a left-out folder.
    pub(crate) fn ignores(&self, event: &Event, executable: Option<&Path>) -> bool {
        if self.names_whole_checkout(event) || !event.paths.iter().all(|path| self.left_out(path)) {
            return false;
        }
        // A program that is gone may be the very thing that changed.
        let Some(Ok(program)) = executable.map(fs::metadata) else {
            return false;
        };
        !event.paths.iter().any(|path| {
            fs::symlink_metadata(path)
                .is_ok_and(|file| (file.dev(), file.ino()) == (program.dev(), program.ino()))
        })
    }

    /// [`whole_checkout`] for either path of the root.
    fn names_whole_checkout(&self, event: &Event) -> bool {
        self.roots.iter().any(|root| whole_checkout(event, root))
    }

    /// Whether `event` removes or renames a folder the comparison walked, in any case: a file
    /// system can ignore it. An ignore file in it goes without an event of its own.
    fn moves_walked_folder(&self, event: &Event) -> bool {
        matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        ) && event.paths.iter().any(|path| {
            self.relative(path)
                .is_some_and(|relative| self.walked_any_case.contains(&any_case(relative)))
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

    /// Whether `path` lies inside a folder that the comparison left out, or that is new since and
    /// that its rules leave out. The folder itself doesn't: its coming, going or renaming can
    /// matter. Its parent must be a folder the comparison walked, whose rules are known, and no
    /// symbolic link may lead there.
    fn left_out(&self, path: &Path) -> bool {
        let Some(relative) = self.relative(path) else {
            return false;
        };
        let root = &self.roots[1];
        // Another folder may have taken the checkout's place, or a link to it may lead elsewhere.
        let walked_root = self.walked.get(Path::new(""));
        if !self.roots.iter().all(|root| {
            fs::metadata(root).is_ok_and(|meta| walked_root == Some(&(meta.dev(), meta.ino())))
        }) {
            return false;
        }
        let mut current = PathBuf::new();
        let mut inside = false;
        for part in relative.components() {
            current.push(part);
            let meta = match fs::symlink_metadata(root.join(&current)) {
                Ok(meta) => meta,
                Err(error) => return inside && error.kind() == std::io::ErrorKind::NotFound,
            };
            if meta.is_symlink() {
                return false;
            }
            if inside {
                continue;
            }
            let id = (meta.dev(), meta.ino());
            match self.walked.get(&current) {
                Some(walked) if *walked == id => {}
                Some(_) => return false,
                None => {
                    let folder = root.join(&current);
                    inside = current != relative
                        && meta.is_dir()
                        // A walked folder under another name.
                        && !self.identities.contains(&id)
                        && self.rules.leaves_out_folder(&current)
                        // The rules hold for the spelling on disk, which a file system that
                        // ignores case can differ from.
                        && fs::canonicalize(&folder).is_ok_and(|resolved| resolved == folder);
                    if !inside {
                        return false;
                    }
                }
            }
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
        let what = if self.names_whole_checkout(event) {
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

/// `path` without its upper and lower case.
fn any_case(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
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
#[derive(Clone, Default)]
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
            // An event can name the resolved root, below a folder that is excluded by its name.
            let rules = |root: &PathBuf| super::changes_rules(event, root);
            judged.ingress = if unindexed.roots.iter().any(rules) {
                super::Ingress::Wake
            } else {
                super::Ingress::Drop
            };
        }
        (Ok(event), Some(unindexed)) => {
            judged.clears = unindexed.names_whole_checkout(event)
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
