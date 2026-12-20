//! The rules bundle (#1569, slice 4): the root `.trellis/rules.toml`, then the rules file of
//! each nested app, read once, outside in, against the head's Cargo manifests. One capture
//! serves every reader: its `contentHash` covers every file it read.
use super::{
    COLLECTION_LIMIT, CONFIG_BYTES, Config, ExceptionKind, PATTERN_LIMIT, RULES_PATH, RuleError,
    apps::{FileHidden, candidate_root},
    error,
    parse::parse_nested,
};
use crate::architecture_inputs::ManifestInput;
use crate::references::work::{self, Work};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The most nested rules files one bundle reads.
pub(crate) const NESTED_FILE_LIMIT: usize = 64;

/// A nested app's own rules file (#1569, slice 4).
pub(crate) struct NestedFile {
    /// The nested app's root, `R`: every path in the file is relative to it.
    pub(crate) root: String,
    /// The file's checkout-relative path, `<R>/.trellis/rules.toml`.
    pub(crate) path: String,
    /// The parsed file. Its layer, app and rule names are local; its exception paths are
    /// checkout-relative.
    pub(crate) config: Config,
    /// Each of its layers' reported name, `<R>:<name>`, by local name.
    pub(crate) reported: BTreeMap<String, String>,
}

impl NestedFile {
    /// The reported name of the file's app or layer `local`: `<R>:<local>`.
    pub(crate) fn report(&self, local: &str) -> String {
        format!("{}:{local}", self.root)
    }

    /// `path` relative to the file's root, for a path under it.
    pub(crate) fn relative<'p>(&self, path: &'p str) -> Option<&'p str> {
        path.strip_prefix(self.root.as_str())?.strip_prefix('/')
    }
}

/// What a bundle holds besides its root file (#1569).
#[derive(Default)]
pub(super) struct Nested {
    /// The nested files read, in root order.
    pub(super) files: Vec<NestedFile>,
    /// Every nested app root the capture looked up: its file's index in `files`, or `None`
    /// when it has none and keeps its implicit layer.
    pub(super) looked_up: BTreeMap<String, Option<usize>>,
    /// Each nested file's layer by reported name: the file's index and the local name.
    pub(super) layers: BTreeMap<String, (usize, String)>,
    /// How many nested rules files were not read because the file above absorbs their
    /// workspace.
    pub(super) unread: usize,
    /// The Cargo manifests the nested apps were decided against, for a proposed root file
    /// read with the same nested files.
    pub(super) manifests: Vec<ManifestInput>,
}

impl Config {
    /// `self`, a root file read alone, with the nested rules files of `base`, a bundle (#1569,
    /// slice 4): the nested apps decided against the manifests `base` was captured with, each
    /// nested file's text as `base` read it. A nested app `base` did not read a file for keeps
    /// its implicit layer: nothing is read again.
    pub(crate) fn with_nested_of(self, base: &Config) -> Result<Config> {
        if base.nested.manifests.is_empty() {
            return Ok(self);
        }
        let mut texts: BTreeMap<String, String> = base
            .nested
            .files
            .iter()
            .map(|file| (file.path.clone(), file.config.text.clone()))
            .collect();
        with_nested(self, &base.nested.manifests, &mut texts, &mut || Ok(()))
    }

    /// The root of the innermost nested app this bundle looked up whose root holds `path`
    /// (#1569): a path its own scope governs, not the root file.
    pub(crate) fn nested_scope_of<'p>(&self, path: &'p str) -> Option<&'p str> {
        if self.nested.looked_up.is_empty() {
            return None;
        }
        crate::apps::ancestors(path).find(|dir| self.nested.looked_up.contains_key(*dir))
    }
}

/// Where a capture reads nested rules files from: the checkout, or a test's texts.
pub(crate) trait NestedSource {
    /// The text of the checkout-relative file `path`; `None` when it does not exist.
    fn read(&mut self, path: &str) -> std::io::Result<Option<String>>;
    /// Whether the checkout-relative file `path` exists, without reading it.
    fn exists(&mut self, path: &str) -> bool;
}

impl NestedSource for crate::file_tree::SourceDir {
    fn read(&mut self, path: &str) -> std::io::Result<Option<String>> {
        match self.read_file(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn exists(&mut self, path: &str) -> bool {
        std::fs::symlink_metadata(self.root.join(path)).is_ok()
    }
}

impl NestedSource for BTreeMap<String, String> {
    fn read(&mut self, path: &str) -> std::io::Result<Option<String>> {
        Ok(self.get(path).cloned())
    }

    fn exists(&mut self, path: &str) -> bool {
        self.contains_key(path)
    }
}

/// The rules file of the nested app at `root`.
pub(crate) fn nested_rules_path(root: &str) -> String {
    format!("{root}/{RULES_PATH}")
}

/// `error`, a rules error located in the root file's text, located in `path` instead.
pub(super) fn relocate(path: &str, error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<RuleError>() {
        Ok(mut located) => {
            located.path = path.to_owned();
            located.into()
        }
        Err(error) => error,
    }
}

/// The checkout's rules bundle (#1569): the root file, then each nested app's file, the
/// nested apps decided against the head's `manifests`, which are asked for only when the root
/// file exists. `None` without a root file: a nested file alone governs nothing.
pub(crate) fn load_bundle(
    root: &Path,
    manifests: impl FnOnce() -> Result<Vec<ManifestInput>>,
) -> Result<Option<Config>> {
    let config = super::load(root)?.unwrap_or_else(absent_root);
    let manifests = manifests()?;
    let mut dir = crate::file_tree::SourceDir::open(root)?;
    with_nested(config, &manifests, &mut dir, &mut || Ok(())).map(governing)
}

/// The root of a checkout with no root rules file (#1569, owner ruling 2026-12-17): an
/// empty file that declares, absorbs and judges nothing, so each nested app's own file still
/// governs it and every other file is ungoverned.
pub(super) fn absent_root() -> Config {
    let mut config = super::parse("version = 1\n").expect("the empty rules file parses");
    config.text = String::new();
    config.root_absent = true;
    config
}

/// `config` when it governs anything: a root file, or with no root file at least one nested
/// app's own file. With neither there are no rules.
fn governing(config: Config) -> Option<Config> {
    (!config.root_absent || !config.nested.files.is_empty()).then_some(config)
}

impl Config {
    /// The root rules file's text; `None` when the checkout has none (#1569).
    pub(crate) fn root_text(&self) -> Option<&str> {
        (!self.root_absent).then_some(self.text.as_str())
    }
}

/// `root`, a root rules file read alone, with the rules file of each nested app of
/// `manifests` that the files above it do not absorb, read from `source` outside in. A
/// missing file leaves its app's implicit layer. The first error wins: the root file's, then
/// the nested files' in root order.
pub(crate) fn with_nested(
    mut root: Config,
    manifests: &[ManifestInput],
    source: &mut dyn NestedSource,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Config> {
    if let Some(nested) = capture_nested(&root, manifests, source, check)? {
        root.content_hash = bundle_hash(&root, &nested);
        root.nested = nested;
    }
    Ok(root)
}

/// The rules bundle for a reference read, lenient per file (#1569): the bundle when every
/// file loads; when a nested file does not, the root file alone, from the same capture, so
/// its own mappings and test features still apply; `None` when the root file is missing or
/// does not load. Nothing of a nested file serves a reference read yet.
pub(crate) fn load_lenient(
    root: &Path,
    manifests: impl FnOnce() -> Result<Vec<ManifestInput>>,
) -> Option<Config> {
    load_owner(root, manifests).0
}

/// The rules the Architecture owner builds under (#1569), from one capture, and whether
/// they did not load: the bundle when every file loads; when only a nested file (or the
/// manifests that decide the nested apps) does not, the root file alone, the same bytes the
/// strict attempt read; `None` without a root file or when it does not load.
pub(crate) fn load_owner(
    root: &Path,
    manifests: impl FnOnce() -> Result<Vec<ManifestInput>>,
) -> (Option<Config>, bool) {
    load_owner_from(root, manifests, |root| {
        Ok(Box::new(crate::file_tree::SourceDir::open(root)?))
    })
}

/// [`load_owner`], reading the nested files from the source `open` gives.
pub(super) fn load_owner_from(
    root: &Path,
    manifests: impl FnOnce() -> Result<Vec<ManifestInput>>,
    open: impl FnOnce(&Path) -> Result<Box<dyn NestedSource>>,
) -> (Option<Config>, bool) {
    // The root file is read once: the lenient result is these bytes, never a second read.
    let mut config = match super::load(root) {
        Ok(Some(config)) => config,
        Ok(None) => absent_root(),
        Err(_) => return (None, true),
    };
    let nested = manifests().and_then(|manifests| {
        let mut source = open(root)?;
        capture_nested(&config, &manifests, source.as_mut(), &mut || Ok(()))
    });
    match nested {
        Ok(Some(nested)) => {
            config.content_hash = bundle_hash(&config, &nested);
            config.nested = nested;
            (governing(config), false)
        }
        Ok(None) => (governing(config), false),
        Err(_) => (governing(config), true),
    }
}

/// The nested files of the bundle of `root` (#1569): `None` when `manifests` have no nested
/// app candidate.
fn capture_nested(
    root: &Config,
    manifests: &[ManifestInput],
    source: &mut dyn NestedSource,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<Nested>> {
    let candidates = cargo_candidates(manifests, check)?;
    if candidates.nested.is_empty() {
        return Ok(None);
    }
    let mut nested = Nested::default();
    let mut active = vec![false; candidates.nested.len()];
    // Each candidate's file, an index into `nested.files`.
    let mut file_of: Vec<Option<usize>> = vec![None; candidates.nested.len()];
    let mut bytes = root.text.len();
    let mut patterns = root.patterns;
    let mut collections = [root.layers.len(), root.apps.len(), root.exceptions.len()];
    for (at, candidate) in candidates.nested.iter().enumerate() {
        check()?;
        let dir = candidate_root(candidate);
        let manifest = candidates.manifests[candidate.manifest].0.as_str();
        let absorbed = match crate::apps::active_enclosing(&candidates, &active, candidate.within) {
            None => FileHidden::new(root, ".").absorbs(dir, manifest, check)?,
            Some(outer) => match file_of[outer] {
                Some(index) => {
                    let file = &nested.files[index];
                    FileHidden::new(&file.config, &file.root)
                        .absorbs(dir, manifest, check)
                        .map_err(|e| relocate(&file.path, e))?
                }
                None => false,
            },
        };
        active[at] = !absorbed;
        let path = nested_rules_path(dir);
        if absorbed {
            if source.exists(&path) {
                nested.unread += 1;
            }
            continue;
        }
        let text = match source.read(&path) {
            Ok(None) => {
                nested.looked_up.insert(dir.to_owned(), None);
                continue;
            }
            Ok(Some(text)) => text,
            Err(e) => {
                let kind = if e.kind() == std::io::ErrorKind::FileTooLarge {
                    "too_large"
                } else {
                    "read"
                };
                return Err(relocate(
                    &path,
                    error("", 0..0, kind, "file", e.to_string()),
                ));
            }
        };
        if nested.files.len() == NESTED_FILE_LIMIT {
            let message = format!("more than {NESTED_FILE_LIMIT} nested rules files");
            // At the root file, or with none at the first nested file past the bound.
            let located = error(&root.text, 0..0, "too_large", "file", message);
            return Err(if root.root_absent {
                relocate(&path, located)
            } else {
                located
            });
        }
        bytes = bytes.saturating_add(text.len());
        if bytes > CONFIG_BYTES {
            return Err(relocate(
                &path,
                error(
                    &text,
                    text.len()..text.len(),
                    "too_large",
                    "boundary",
                    "the rules files exceed 2 MiB together",
                ),
            ));
        }
        let mut config = parse_nested(&text).map_err(|e| relocate(&path, e))?;
        patterns = patterns.saturating_add(config.patterns);
        for (total, count) in collections.iter_mut().zip([
            config.layers.len(),
            config.apps.len(),
            config.exceptions.len(),
        ]) {
            *total += count;
        }
        if patterns > PATTERN_LIMIT || collections.iter().any(|n| *n > COLLECTION_LIMIT) {
            return Err(relocate(
                &path,
                error(
                    &text,
                    0..0,
                    "too_large",
                    "file",
                    "the rules files exceed a named collection or the glob pattern limit together",
                ),
            ));
        }
        // Exception paths are relative to the file's root; evaluation matches them as
        // checkout-relative paths.
        for exception in &mut config.exceptions {
            if let ExceptionKind::ModulePair {
                source,
                destination,
                ..
            } = &mut exception.kind
            {
                source.path = format!("{dir}/{}", source.path);
                destination.path = format!("{dir}/{}", destination.path);
            }
        }
        let reported = config
            .layers
            .keys()
            .map(|local| (local.clone(), format!("{dir}:{local}")))
            .collect();
        let index = nested.files.len();
        nested.files.push(NestedFile {
            root: dir.to_owned(),
            path,
            config,
            reported,
        });
        file_of[at] = Some(index);
        nested.looked_up.insert(dir.to_owned(), Some(index));
    }
    index_reported(root, &mut nested)?;
    nested.manifests = manifests
        .iter()
        .filter(|manifest| manifest.path == "Cargo.toml" || manifest.path.ends_with("/Cargo.toml"))
        .cloned()
        .collect();
    Ok(Some(nested))
}

/// Each nested file's layers by reported name (#1569). A reported name that another
/// declaration of the bundle already has, a root-file layer or an earlier nested file's, is a
/// located `ambiguity` error at the later declaration; so is a nested authored app whose
/// reported name a root-file app has.
fn index_reported(root: &Config, nested: &mut Nested) -> Result<()> {
    let mut apps: BTreeSet<String> = root.apps.iter().map(|app| app.name.clone()).collect();
    for (at, file) in nested.files.iter().enumerate() {
        for (local, layer) in &file.config.layers {
            let name = &file.reported[local];
            if root.layers.contains_key(name) || nested.layers.contains_key(name) {
                return Err(relocate(
                    &file.path,
                    error(
                        &file.config.text,
                        layer.span.clone(),
                        "ambiguity",
                        "token",
                        format!(
                            "layer {local} is reported as {name}, which another layer is named"
                        ),
                    ),
                ));
            }
            nested.layers.insert(name.clone(), (at, local.clone()));
        }
        for app in &file.config.apps {
            let name = file.report(&app.name);
            if !apps.insert(name.clone()) {
                return Err(relocate(
                    &file.path,
                    error(
                        &file.config.text,
                        app.span.clone(),
                        "ambiguity",
                        "token",
                        format!(
                            "app {} is reported as {name}, which another app is named",
                            app.name
                        ),
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The bundle's identity: the root file's bytes alone without a nested app; otherwise those
/// bytes, then each nested app looked up, in root order, with its file's bytes or none.
fn bundle_hash(root: &Config, nested: &Nested) -> String {
    let mut hash = Sha256::new();
    // A checkout with no root file is told apart from one with an empty root file.
    if root.root_absent {
        hash.update(b"\0no root rules file\0");
    } else {
        hash.update(root.text.as_bytes());
    }
    if nested.looked_up.is_empty() {
        return hex::encode(hash.finalize());
    }
    for (dir, file) in &nested.looked_up {
        hash.update(b"\0nested\0");
        hash.update(dir.as_bytes());
        match file {
            Some(index) => {
                hash.update(b"\0file\0");
                hash.update((nested.files[*index].config.text.len() as u64).to_le_bytes());
                hash.update(nested.files[*index].config.text.as_bytes());
            }
            None => hash.update(b"\0implicit"),
        }
    }
    hex::encode(hash.finalize())
}

/// The nested app candidates of the head's `Cargo.toml` files (#1569), under their own work
/// bound. Only Cargo manifests are read: no other manifest makes a nested app.
pub(super) fn cargo_candidates(
    manifests: &[ManifestInput],
    check: &mut impl FnMut() -> Result<()>,
) -> Result<crate::apps::Candidates> {
    let cargo: Vec<ManifestInput> = manifests
        .iter()
        .filter(|manifest| manifest.path == "Cargo.toml" || manifest.path.ends_with("/Cargo.toml"))
        .cloned()
        .collect();
    if !cargo.iter().any(|manifest| manifest.path != "Cargo.toml") {
        return Ok(Default::default());
    }
    let mut bytes = 0usize;
    for manifest in &cargo {
        check()?;
        bytes = bytes.saturating_add(manifest.bytes.as_ref().map_or(0, Vec::len));
    }
    let mut work = Work::new(work::rules_limit(cargo.len(), bytes));
    crate::apps::candidates(&cargo, &BTreeSet::new(), &mut work, check)
}
