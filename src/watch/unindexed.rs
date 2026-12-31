//! Changes that can't affect the index (#2099).
//!
//! Once a comparison with the disk has covered every reported change, ingress drops changes in
//! the folders that comparison left out, and changes to the content of existing files it walked
//! past that are neither sources nor inputs. Whatever it can't tell counts.
use super::{Event, EventKind, ModifyKind, relevant_input, source, whole_checkout};
use crate::capture::Capture;
use notify::event::{AccessKind, AccessMode};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// The folders one comparison walked and left out, by device and inode, so that a folder
/// replaced since, or one reached under another spelling, isn't taken for the one it saw.
#[derive(Debug)]
pub(crate) struct Unindexed {
    /// The checkout root as configured, and as resolved: events may use either.
    roots: [PathBuf; 2],
    walked: HashSet<(u64, u64)>,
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
        let walked: HashSet<_> = capture.walked_folders().collect();
        let left_out = capture
            .left_out_folders()
            // The same folder mounted or spelled twice is also one the walk went into.
            .filter(|(_, identity)| !walked.contains(identity))
            .filter_map(|(path, identity)| {
                Some((path.strip_prefix(resolved).ok()?.to_owned(), identity))
            })
            .collect();
        Self {
            roots: [root.to_owned(), resolved.to_owned()],
            walked,
            left_out,
        }
    }

    /// Whether `event` can't affect the index: every path it names is left out, or is an
    /// existing unindexed file of which only the content or metadata changed.
    pub(crate) fn ignores(&self, event: &Event, executable: Option<&Path>) -> bool {
        // A program that no longer resolves may be the very thing that changed.
        let Some(executable) = executable else {
            return false;
        };
        let Ok(resolved) = fs::canonicalize(executable) else {
            return false;
        };
        let edit = is_edit(event.kind);
        !whole_checkout(event, &self.roots[0])
            && !whole_checkout(event, &self.roots[1])
            && event.paths.iter().all(|path| {
                path != executable
                    && fs::canonicalize(path).ok().as_ref() != Some(&resolved)
                    && (self.left_out(path) || edit && self.unindexed_file(path))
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

    /// Whether `path` is an existing regular file in a walked folder that is neither a source
    /// nor an input.
    fn unindexed_file(&self, path: &Path) -> bool {
        let Some(relative) = self.relative(path) else {
            return false;
        };
        let path = self.roots[1].join(relative);
        path.parent()
            .and_then(|folder| fs::symlink_metadata(folder).ok())
            .is_some_and(|folder| {
                folder.is_dir() && self.walked.contains(&(folder.dev(), folder.ino()))
            })
            && fs::symlink_metadata(&path).is_ok_and(|file| file.is_file())
            && !is_source(relative)
            && !is_input(relative)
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
        } else if any(is_source) {
            "source"
        } else if any(is_input) {
            "input"
        } else if event.paths.iter().all(|path| self.unindexed_file(path)) {
            "unindexed_file"
        } else {
            "other"
        };
        let how = match event.kind {
            EventKind::Create(_) => "created",
            EventKind::Remove(_) => "removed",
            EventKind::Modify(ModifyKind::Name(_)) => "renamed",
            kind if is_edit(kind) => "edited",
            _ => "other",
        };
        ChangeKind { what, how }
    }
}

/// A change of an existing file's content or metadata, and nothing else.
fn is_edit(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

/// File systems that ignore case open `Package.json` as `package.json`, so names are compared
/// without it here.
fn lowercase(path: &Path) -> Option<PathBuf> {
    path.to_str().map(|path| path.to_lowercase().into())
}

fn is_source(relative: &Path) -> bool {
    // A name that isn't UTF-8 can't be compared: it counts.
    source(relative) || lowercase(relative).is_none_or(|path| source(&path))
}

fn is_input(relative: &Path) -> bool {
    let Some(lower) = lowercase(relative) else {
        return true;
    };
    relevant_input(relative) || relevant_input(&lower) || crate::capture::config_input_name(&lower)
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

    fn is(&self, judged: &Arc<Unindexed>) -> bool {
        self.get()
            .is_some_and(|current| Arc::ptr_eq(&current, judged))
    }
}

/// How ingress judged an event outside its lock.
pub(super) struct Judged {
    pub(super) ingress: super::Ingress,
    /// The filter that dropped the event.
    ignored_by: Option<Arc<Unindexed>>,
    /// Counting the event switches the filter off.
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
    let ingress = super::classify(event, root, executable);
    let mut judged = Judged {
        ingress,
        ignored_by: None,
        clears: false,
    };
    if ingress != super::Ingress::Capture {
        return judged;
    }
    let filter = filter.get();
    match event {
        Err(_) => judged.clears = true,
        Ok(event) => match filter {
            Some(unindexed) if unindexed.ignores(event, executable) => {
                judged.ingress = if super::changes_rules(event, root) {
                    super::Ingress::Wake
                } else {
                    super::Ingress::Drop
                };
                judged.ignored_by = Some(unindexed);
            }
            filter => {
                judged.clears = whole_checkout(event, root)
                    || event.paths.iter().any(|path| {
                        is_ignore_file(path)
                            && !filter
                                .as_ref()
                                .is_some_and(|unindexed| unindexed.left_out(path))
                    });
            }
        },
    }
    judged
}

impl Judged {
    /// Dropped whatever the filter says.
    pub(super) fn is_noise(&self) -> bool {
        self.ingress == super::Ingress::Drop && self.ignored_by.is_none()
    }

    /// The effect to apply, under the ingress lock. An event judged by a filter that has been
    /// replaced or switched off since counts. Switches the filter off where the event asks
    /// for it.
    pub(super) fn settle(
        mut self,
        filter: &Filter,
        event: &notify::Result<Event>,
    ) -> super::Ingress {
        if self
            .ignored_by
            .as_ref()
            .is_some_and(|judged| !filter.is(judged))
        {
            self.ingress = super::Ingress::Capture;
            self.clears = event.as_ref().is_ok_and(names_ignore_file);
        }
        if self.clears {
            filter.set(None);
        }
        self.ingress
    }
}

#[cfg(test)]
#[path = "unindexed_tests.rs"]
mod tests;
