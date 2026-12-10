//! The Cargo target of each Rust document, derived only from authenticated inputs.
//!
//! Owner ruling 2026-10-30 (#394): each Cargo target (lib, bin, build script, example, test,
//! bench) is its own symbol namespace, so rust-analyzer keys repeated across targets (`crate/`,
//! `main().`) are distinct symbols. A target is read from the `Cargo.toml` files retained in
//! the captured native config (the root manifest and every nested one above a Rust source),
//! with Cargo's target rules, and from the captured source bytes: a document belongs to the
//! target whose crate root reaches it through `mod` declarations (`#[path]` included) or a
//! literal `include!`. A document reached by more than one target, by none, or through a
//! construct this module cannot follow exactly has no target and keeps the global key.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Cargo target kinds, as they appear in a claim's `cargoTarget.kind`.
pub const TARGET_KINDS: [&str; 6] = ["lib", "bin", "build", "example", "test", "bench"];

/// One Cargo target: its kind, its crate root document path, and its package's `[package]`
/// name and literal version (`None` when the manifest has none or inherits it). The root path
/// is the target's namespace identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CargoTarget {
    pub kind: String,
    pub root: String,
    pub package: String,
    pub version: Option<String>,
}

impl CargoTarget {
    pub fn is_lib(&self) -> bool {
        self.kind == "lib"
    }
}

/// How a module file is reached: by a conventional `mod name;`, by `#[path]`, or by a literal
/// `include!`.
#[derive(Debug, Clone)]
enum ModRef {
    Conventional { inline: Vec<String>, name: String },
    Path { inline: Vec<String>, path: String },
    Include(String),
}

#[derive(Debug, Default, Clone)]
struct FileModules {
    refs: Vec<ModRef>,
    /// A construct that names a module file this module cannot resolve exactly.
    uncertain: bool,
    /// The source wasn't read (#576): it could declare any module, anywhere in the workspace.
    unread: bool,
}

/// One package manifest: its directory (`""` for the workspace root) and its parsed table,
/// or `None` when it could not be parsed.
struct Manifest {
    dir: String,
    table: Option<toml::Table>,
    unread: bool,
}

/// Collects the manifests and module references of one captured revision.
pub struct CargoTargetsBuilder {
    manifests: Vec<Manifest>,
    files: BTreeMap<String, FileModules>,
}

/// The Cargo target of every Rust document whose target is determined.
#[derive(Debug, Default, Clone)]
pub struct CargoTargets {
    owners: BTreeMap<String, CargoTarget>,
}

impl CargoTargets {
    /// The target of a Rust document, or `None` when it is not determined.
    pub fn target_of(&self, path: &str) -> Option<&CargoTarget> {
        self.owners.get(path)
    }
}

impl CargoTargetsBuilder {
    /// Reads the present `Cargo.toml` entries of a retained native config.
    pub fn from_native_config(config: &[Value]) -> Self {
        let mut manifests = Vec::new();
        for entry in config {
            let (Some(path), Some("present"), Some(bytes)) = (
                entry["path"].as_str(),
                entry["type"].as_str(),
                entry["bytes"].as_str(),
            ) else {
                continue;
            };
            let dir = match path.strip_suffix("Cargo.toml") {
                Some("") => "",
                Some(dir) => match dir.strip_suffix('/') {
                    Some(dir) => dir,
                    None => continue,
                },
                None => continue,
            };
            if manifests.iter().any(|m: &Manifest| m.dir == dir) {
                continue;
            }
            let bytes = hex::decode(bytes).ok();
            let unread = bytes.as_deref() == Some(crate::skipped_config::PLACEHOLDER);
            let table = bytes
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|text| toml::from_str::<toml::Table>(&text).ok());
            manifests.push(Manifest {
                dir: dir.to_owned(),
                table,
                unread,
            });
        }
        Self {
            manifests,
            files: BTreeMap::new(),
        }
    }

    /// Whether any manifest was retained; without one no document has a target.
    pub fn is_empty(&self) -> bool {
        self.manifests.is_empty()
    }

    /// Records the module references of one captured Rust document.
    pub fn add_document(&mut self, path: &str, source: &[u8]) {
        self.record(path, source, cfg_if_refs);
    }

    /// Records one document, reading a module-level `cfg_if!` with `cfg_if` (#1614).
    fn record(&mut self, path: &str, source: &[u8], cfg_if: CfgIfReader) {
        if self.is_empty() {
            return;
        }
        // A source Trellis didn't read (#576) names no modules, but it could declare any.
        let unread = std::str::from_utf8(source)
            .is_ok_and(|text| crate::skipped_source::skipped("rust", text).is_some());
        let modules = (!unread).then(|| module_refs(source, cfg_if)).flatten();
        self.files.insert(
            path.to_owned(),
            modules.unwrap_or(FileModules {
                refs: vec![],
                uncertain: true,
                unread,
            }),
        );
    }

    /// Resolves every document's target through the same resumable graph cursor.
    pub fn finish(self) -> CargoTargets {
        let mut continuation = self.into_continuation();
        loop {
            if let Some(targets) = continuation.advance() {
                return targets;
            }
        }
    }

    pub(crate) fn into_continuation(self) -> CargoTargetsContinuation {
        CargoTargetsContinuation::new(self)
    }
}

#[cfg(test)]
impl CargoTargetsBuilder {
    /// Records one document with the oracle's own `cfg_if!` reader, for equivalence tests.
    fn add_document_oracle(&mut self, path: &str, source: &[u8]) {
        self.record(path, source, oracle_cfg_if::refs);
    }

    /// Original implementation retained only for equivalence tests.
    fn finish_oracle(self) -> CargoTargets {
        // A skipped manifest may name any workspace file as an explicit target via `../`.
        if self.manifests.iter().any(|manifest| manifest.unread) {
            return CargoTargets::default();
        }
        let documents: BTreeSet<&str> = self.files.keys().map(String::as_str).collect();
        let mut targets: Vec<(usize, CargoTarget)> = Vec::new();
        let mut poisoned = BTreeSet::new();
        for (package, manifest) in self.manifests.iter().enumerate() {
            let Some(table) = &manifest.table else {
                // An unreadable manifest may declare any target: nothing below it is owned.
                poisoned.insert(package);
                continue;
            };
            match package_targets(&manifest.dir, table, &documents, &self.manifests) {
                Some(found) => targets.extend(found.into_iter().map(|t| (package, t))),
                None => {
                    poisoned.insert(package);
                }
            }
        }
        let mut owners: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
        for (index, (package, target)) in targets.iter().enumerate() {
            // A partial reach still records its owners, so a file it shares stays shared.
            let (reached, complete) = reach(&target.root, &self.files, &documents);
            if !complete {
                poisoned.insert(*package);
            }
            // An unread module of a target can reach past its package with `#[path]`, so no
            // file of the workspace is proved to have one owner (#576).
            if reached
                .iter()
                .any(|path| self.files.get(*path).is_some_and(|file| file.unread))
            {
                return CargoTargets::default();
            }
            for path in reached {
                owners.entry(path).or_default().insert(index);
            }
        }
        // Nothing below a manifest whose targets could not all be followed is owned.
        let poisoned_dirs: Vec<&str> = poisoned
            .iter()
            .map(|package| self.manifests[*package].dir.as_str())
            .collect();
        let mut result = BTreeMap::new();
        for (path, owning) in owners {
            let [index] = owning.into_iter().collect::<Vec<_>>()[..] else {
                continue;
            };
            let target = &targets[index].1;
            // A root shared by two targets is no single namespace.
            let shared = targets
                .iter()
                .filter(|(_, other)| other.root == target.root)
                .count()
                > 1;
            let poisoned = poisoned_dirs
                .iter()
                .any(|dir| dir.is_empty() || path.starts_with(&format!("{dir}/")));
            if !shared && !poisoned {
                result.insert(path.to_owned(), target.clone());
            }
        }
        CargoTargets { owners: result }
    }
}

#[cfg(test)]
fn reach<'d>(
    root: &str,
    files: &BTreeMap<String, FileModules>,
    documents: &BTreeSet<&'d str>,
) -> (BTreeSet<&'d str>, bool) {
    let mut reached = BTreeSet::new();
    let Some(root) = documents.get(root).copied() else {
        return (reached, true);
    };
    // (file, owns its directory like a crate root or mod.rs, reached through include!)
    let mut pending = vec![(root, true, false)];
    let mut seen = BTreeSet::new();
    let mut complete = true;
    while let Some((file, mod_rs, included)) = pending.pop() {
        reached.insert(file);
        if !seen.insert((file, mod_rs)) {
            continue;
        }
        let Some(modules) = files.get(file) else {
            complete = false;
            continue;
        };
        // An included file's own modules resolve against its includer; not followed.
        if modules.uncertain
            || included
                && modules
                    .refs
                    .iter()
                    .any(|r| !matches!(r, ModRef::Include(_)))
        {
            complete = false;
            continue;
        }
        let owned = if mod_rs {
            parent(file).to_owned()
        } else {
            file.strip_suffix(".rs").unwrap_or(file).to_owned()
        };
        for module in &modules.refs {
            let (candidates, child_mod_rs, child_included) = match module {
                ModRef::Conventional { inline, name } => {
                    let base = join(&owned, &inline.join("/")).unwrap_or_default();
                    let prefix = if base.is_empty() {
                        name.clone()
                    } else {
                        format!("{base}/{name}")
                    };
                    (
                        vec![format!("{prefix}.rs"), format!("{prefix}/mod.rs")],
                        None,
                        false,
                    )
                }
                ModRef::Path { inline, path } => {
                    let base = if inline.is_empty() {
                        parent(file).to_owned()
                    } else {
                        join(&owned, &inline.join("/")).unwrap_or_default()
                    };
                    (join(&base, path).into_iter().collect(), Some(true), false)
                }
                ModRef::Include(path) => (
                    join(parent(file), path).into_iter().collect::<Vec<_>>(),
                    Some(mod_rs),
                    true,
                ),
            };
            let found: Vec<&str> = candidates
                .iter()
                .filter_map(|c| documents.get(c.as_str()).copied())
                .collect();
            match found[..] {
                // A declared module whose file was not captured may declare modules shared
                // with another target: never assign around it. An included file that was not
                // captured (a build input such as `build/*.rs` outside the sources) declares
                // nothing this module follows.
                [] if child_included => {}
                [] => complete = false,
                [child] => {
                    let child_mod_rs = child_mod_rs.unwrap_or_else(|| child.ends_with("/mod.rs"));
                    pending.push((child, child_mod_rs, child_included));
                }
                // Both `name.rs` and `name/mod.rs`: rustc rejects it; never guess.
                _ => complete = false,
            }
        }
    }
    (reached, complete)
}

/// Resolves retained Cargo module metadata without an artifact-wide graph traversal.
/// Each advance handles one manifest header, inferred document, explicit target, module
/// vertex, module edge, owner association or final eligibility probe.
pub(crate) struct CargoTargetsContinuation {
    manifests: Vec<Manifest>,
    /// Each retained manifest by directory, for the workspace search.
    manifest_dirs: BTreeMap<String, usize>,
    /// Each `[workspace]` root's membership, read once on first use.
    workspaces: BTreeMap<String, WorkspaceIndex>,
    /// Workspace search units taken, so tests can see that a literal edition takes none.
    #[cfg(test)]
    workspace_steps: usize,
    /// Membership entries read and member patterns tried, so tests can bound the work.
    #[cfg(test)]
    membership_work: usize,
    files: BTreeMap<String, FileModules>,
    package: usize,
    discovery: Option<TargetDiscovery>,
    targets: Vec<(usize, CargoTarget)>,
    roots: BTreeMap<String, usize>,
    poisoned: BTreeSet<usize>,
    target: usize,
    pending: Vec<(String, bool, bool)>,
    seen: BTreeSet<(String, bool)>,
    reached: BTreeSet<String>,
    edge: Option<(String, bool, bool, usize, bool)>,
    owners: BTreeMap<String, BTreeSet<usize>>,
    output: BTreeMap<String, CargoTarget>,
    check: Option<(String, usize, usize)>,
    phase: CargoPhase,
}

#[derive(Clone, Copy)]
enum CargoPhase {
    Discover,
    Start,
    Vertex,
    Associate,
    ClearSeen,
    Output,
    Done,
}

struct TargetDiscovery {
    name: String,
    version: Option<String>,
    edition_2015: Option<bool>,
    /// Cargo's search for the workspace an inherited edition comes from, while it runs.
    workspace: Option<WorkspaceSearch>,
    kind: usize,
    cursor: String,
    inferred: BTreeMap<String, String>,
    explicit: usize,
    explicit_names: BTreeSet<String>,
    explicit_paths: BTreeSet<String>,
    scanning: bool,
    emitting: bool,
    discover: bool,
    found: Vec<CargoTarget>,
}

const DISCOVERY_KINDS: [(&str, &str, &str, &str); 4] = [
    ("bin", "bin", "autobins", "src/bin"),
    ("example", "example", "autoexamples", "examples"),
    ("test", "test", "autotests", "tests"),
    ("bench", "bench", "autobenches", "benches"),
];

impl TargetDiscovery {
    fn new(manifest: &Manifest, files: &BTreeMap<String, FileModules>) -> Option<Self> {
        let table = manifest.table.as_ref()?;
        let package = table.get("package")?.as_table()?;
        let name = package.get("name")?.as_str()?.to_owned();
        let version = package
            .get("version")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        // Only an inherited edition searches for its workspace, one manifest per unit.
        let (edition_2015, workspace) = match stated_edition(package) {
            Edition::Known(edition_2015) => (Some(edition_2015), None),
            Edition::Unknown => (None, None),
            Edition::Inherited => (None, WorkspaceSearch::new(&manifest.dir, package)),
        };
        let mut found = vec![];
        let mut push = |kind: &str, root: String| {
            found.push(CargoTarget {
                kind: kind.to_owned(),
                root,
                package: name.clone(),
                version: version.clone(),
            })
        };
        let at = |path: &str| join(&manifest.dir, path);
        let autolib = bool_field(package, "autolib").ok()?.unwrap_or(true);
        match table.get("lib") {
            Some(lib) => {
                let lib = lib.as_table()?;
                push(
                    "lib",
                    match lib.get("path") {
                        Some(path) => at(path.as_str()?)?,
                        None => at("src/lib.rs")?,
                    },
                );
            }
            None if autolib => {
                let path = at("src/lib.rs")?;
                if files.contains_key(&path) {
                    push("lib", path);
                }
            }
            None => {}
        }
        match package.get("build") {
            Some(toml::Value::String(path)) => push("build", at(path)?),
            Some(toml::Value::Boolean(false)) => {}
            Some(toml::Value::Boolean(true)) | None => {
                let path = at("build.rs")?;
                if files.contains_key(&path) {
                    push("build", path);
                }
            }
            Some(_) => return None,
        }
        Some(Self {
            name,
            version,
            edition_2015,
            workspace,
            kind: 0,
            cursor: String::new(),
            inferred: BTreeMap::new(),
            explicit: 0,
            explicit_names: BTreeSet::new(),
            explicit_paths: BTreeSet::new(),
            scanning: true,
            emitting: false,
            discover: false,
            found,
        })
    }

    /// `None` is an invalid manifest; `Some(true)` completes its target inventory.
    fn advance(
        &mut self,
        manifest: &Manifest,
        files: &BTreeMap<String, FileModules>,
    ) -> Option<bool> {
        let Some(&(kind, section, auto, directory)) = DISCOVERY_KINDS.get(self.kind) else {
            return Some(true);
        };
        let table = manifest.table.as_ref()?;
        let package = table.get("package")?.as_table()?;
        let at = |path: &str| join(&manifest.dir, path);
        let prefix = format!("{}/", at(directory)?);
        if self.scanning {
            if self.cursor.is_empty() {
                if kind == "bin" {
                    let main = at("src/main.rs")?;
                    if files.contains_key(&main) {
                        self.inferred.insert(self.name.clone(), main);
                    }
                }
                self.cursor = prefix.clone();
            }
            use std::ops::Bound::{Excluded, Unbounded};
            let next = files
                .range((Excluded(self.cursor.clone()), Unbounded))
                .next();
            if let Some((path, _)) = next.filter(|(path, _)| path.starts_with(&prefix)) {
                self.cursor = path.clone();
                let rest = path.strip_prefix(&prefix)?;
                match rest.split('/').collect::<Vec<_>>()[..] {
                    [file] => {
                        if let Some(stem) = file.strip_suffix(".rs") {
                            self.inferred
                                .entry(stem.to_owned())
                                .or_insert_with(|| path.clone());
                        }
                    }
                    [stem, "main.rs"] => {
                        self.inferred
                            .entry(stem.to_owned())
                            .or_insert_with(|| path.clone());
                    }
                    _ => {}
                }
                return Some(false);
            }
            self.scanning = false;
            return Some(false);
        }
        if !self.emitting {
            let entries = match table.get(section) {
                None => None,
                Some(toml::Value::Array(entries)) => Some(entries),
                Some(_) => return None,
            };
            if let Some(entry) = entries.and_then(|entries| entries.get(self.explicit)) {
                let entry = entry.as_table()?;
                let path = match (entry.get("path"), entry.get("name")) {
                    (Some(path), _) => at(path.as_str()?)?,
                    (None, Some(name)) => {
                        let name = name.as_str()?;
                        self.inferred
                            .get(name)
                            .cloned()
                            .or_else(|| at(&format!("{directory}/{name}.rs")))?
                    }
                    _ => return None,
                };
                if let Some(name) = entry.get("name") {
                    self.explicit_names.insert(name.as_str()?.to_owned());
                }
                self.explicit_paths.insert(path.clone());
                self.found.push(CargoTarget {
                    kind: kind.to_owned(),
                    root: path,
                    package: self.name.clone(),
                    version: self.version.clone(),
                });
                self.explicit += 1;
                return Some(false);
            }
            let discover = match bool_field(package, auto).ok()? {
                Some(value) => value,
                None => table.get(section).is_none() || !self.edition_2015?,
            };
            self.discover = discover;
            self.emitting = true;
            return Some(false);
        }
        if let Some((name, path)) = self.inferred.pop_first() {
            if self.discover
                && !self.explicit_names.contains(&name)
                && !self.explicit_paths.contains(&path)
            {
                self.found.push(CargoTarget {
                    kind: kind.to_owned(),
                    root: path,
                    package: self.name.clone(),
                    version: self.version.clone(),
                });
            }
            return Some(false);
        }
        if self.explicit_names.pop_first().is_some() {
            return Some(false);
        }
        if self.explicit_paths.pop_first().is_some() {
            return Some(false);
        }
        self.kind += 1;
        self.cursor.clear();
        self.explicit = 0;
        self.scanning = true;
        self.emitting = false;
        Some(false)
    }
}

impl CargoTargetsContinuation {
    fn new(builder: CargoTargetsBuilder) -> Self {
        let manifest_dirs = builder
            .manifests
            .iter()
            .enumerate()
            .map(|(index, manifest)| (manifest.dir.clone(), index))
            .collect();
        Self {
            manifest_dirs,
            workspaces: BTreeMap::new(),
            #[cfg(test)]
            workspace_steps: 0,
            #[cfg(test)]
            membership_work: 0,
            manifests: builder.manifests,
            files: builder.files,
            package: 0,
            discovery: None,
            targets: vec![],
            roots: BTreeMap::new(),
            poisoned: BTreeSet::new(),
            target: 0,
            pending: vec![],
            seen: BTreeSet::new(),
            reached: BTreeSet::new(),
            edge: None,
            owners: BTreeMap::new(),
            output: BTreeMap::new(),
            check: None,
            phase: CargoPhase::Discover,
        }
    }

    /// One unit a call: the step of the current phase. `None` is a yield; `Some` is the result.
    pub(crate) fn advance(&mut self) -> Option<CargoTargets> {
        match self.phase {
            CargoPhase::Discover => self.step_discover(),
            CargoPhase::Start => self.step_start(),
            CargoPhase::Vertex if self.edge.is_some() => self.step_edge(),
            CargoPhase::Vertex => self.step_vertex(),
            CargoPhase::Associate => self.step_associate(),
            CargoPhase::ClearSeen => self.step_clear_seen(),
            CargoPhase::Output => self.step_output(),
            CargoPhase::Done => Some(CargoTargets::default()),
        }
    }

    /// One manifest header, or one unit of its target discovery.
    fn step_discover(&mut self) -> Option<CargoTargets> {
        if self.package >= self.manifests.len() {
            self.phase = CargoPhase::Start;
            return None;
        }
        let manifest = &self.manifests[self.package];
        if manifest.unread {
            self.phase = CargoPhase::Done;
            return Some(CargoTargets::default());
        }
        if self.discovery.is_none() {
            if manifest
                .table
                .as_ref()
                .is_some_and(|table| !table.contains_key("package"))
            {
                self.package += 1;
                return None;
            }
            self.discovery = TargetDiscovery::new(manifest, &self.files);
            if self.discovery.is_none() {
                self.poisoned.insert(self.package);
                self.package += 1;
            }
            return None;
        }
        let discovery = self.discovery.as_mut().expect("discovery");
        if let Some(search) = discovery.workspace.as_mut() {
            #[cfg(test)]
            {
                self.workspace_steps += 1;
            }
            if let Some(edition_2015) = search.step(
                &self.manifests,
                &self.manifest_dirs,
                &mut self.workspaces,
                #[cfg(test)]
                &mut self.membership_work,
            ) {
                discovery.edition_2015 = edition_2015;
                discovery.workspace = None;
            }
            return None;
        }
        match discovery.advance(manifest, &self.files) {
            Some(false) => {}
            Some(true) => {
                self.phase = CargoPhase::Start;
                // Drain one target per subsequent unit, before the next manifest.
            }
            None => {
                self.poisoned.insert(self.package);
                self.discovery = None;
                self.package += 1;
            }
        }
        None
    }

    /// Drains one discovered target of the current manifest, or starts the next target's graph.
    fn step_start(&mut self) -> Option<CargoTargets> {
        if let Some(discovery) = self.discovery.as_mut() {
            if let Some(target) = discovery.found.pop() {
                *self.roots.entry(target.root.clone()).or_default() += 1;
                self.targets.push((self.package, target));
            } else {
                self.discovery = None;
                self.package += 1;
                self.phase = CargoPhase::Discover;
            }
            return None;
        }
        if self.target >= self.targets.len() {
            self.phase = CargoPhase::Output;
            return None;
        }
        let root = &self.targets[self.target].1.root;
        if self.files.contains_key(root) {
            self.pending.push((root.clone(), true, false));
        }
        self.phase = CargoPhase::Vertex;
        None
    }

    /// One module edge of the vertex in hand: an include preflight, or the reference resolved.
    /// The edge is taken, and put back advanced unless the vertex is finished.
    fn step_edge(&mut self) -> Option<CargoTargets> {
        let (file, mod_rs, included, index, preflight) = self.edge.take()?;
        let modules = self.files.get(&file).expect("captured module");
        let Some(module) = modules.refs.get(index) else {
            if preflight {
                self.edge = Some((file, mod_rs, included, 0, false));
            }
            return None;
        };
        if preflight {
            if !matches!(module, ModRef::Include(_)) {
                self.poisoned.insert(self.targets[self.target].0);
            } else {
                self.edge = Some((file, mod_rs, included, index + 1, true));
            }
            return None;
        }
        self.edge = Some((file.clone(), mod_rs, included, index + 1, false));
        let owned = if mod_rs {
            parent(&file).to_owned()
        } else {
            file.strip_suffix(".rs").unwrap_or(&file).to_owned()
        };
        let (candidates, child_mod_rs, child_included) = match module {
            ModRef::Conventional { inline, name } => {
                let base = join(&owned, &inline.join("/")).unwrap_or_default();
                let prefix = if base.is_empty() {
                    name.clone()
                } else {
                    format!("{base}/{name}")
                };
                (
                    vec![format!("{prefix}.rs"), format!("{prefix}/mod.rs")],
                    None,
                    false,
                )
            }
            ModRef::Path { inline, path } => {
                let base = if inline.is_empty() {
                    parent(&file).to_owned()
                } else {
                    join(&owned, &inline.join("/")).unwrap_or_default()
                };
                (join(&base, path).into_iter().collect(), Some(true), false)
            }
            ModRef::Include(path) => (
                join(parent(&file), path).into_iter().collect::<Vec<_>>(),
                Some(mod_rs),
                true,
            ),
        };
        let found: Vec<_> = candidates
            .into_iter()
            .filter(|path| self.files.contains_key(path))
            .collect();
        match found.as_slice() {
            [] if child_included => {}
            [child] => self.pending.push((
                child.clone(),
                child_mod_rs.unwrap_or_else(|| child.ends_with("/mod.rs")),
                child_included,
            )),
            _ => {
                self.poisoned.insert(self.targets[self.target].0);
            }
        }
        None
    }

    /// One module vertex: the next pending file of the current target.
    fn step_vertex(&mut self) -> Option<CargoTargets> {
        if let Some((file, mod_rs, included)) = self.pending.pop() {
            self.reached.insert(file.clone());
            if !self.seen.insert((file.clone(), mod_rs)) {
                return None;
            }
            let modules = self.files.get(&file).expect("captured module");
            if modules.unread {
                self.phase = CargoPhase::Done;
                return Some(CargoTargets::default());
            }
            if modules.uncertain {
                self.poisoned.insert(self.targets[self.target].0);
            } else {
                self.edge = Some((file, mod_rs, included, 0, included));
            }
        } else {
            self.phase = CargoPhase::Associate;
        }
        None
    }

    /// One reached file gets the current target as an owner.
    fn step_associate(&mut self) -> Option<CargoTargets> {
        if let Some(path) = self.reached.pop_first() {
            self.owners.entry(path).or_default().insert(self.target);
        } else {
            self.phase = CargoPhase::ClearSeen;
        }
        None
    }

    /// Forgets one seen vertex; when none is left, moves to the next target.
    fn step_clear_seen(&mut self) -> Option<CargoTargets> {
        if self.seen.pop_first().is_none() {
            self.target += 1;
            self.phase = CargoPhase::Start;
        }
        None
    }

    /// One poisoned-package probe of a candidate, or the next single-owner file.
    fn step_output(&mut self) -> Option<CargoTargets> {
        if let Some((path, index, package)) = self.check.take() {
            if package < self.manifests.len() {
                let dir = &self.manifests[package].dir;
                let poisoned = self.poisoned.contains(&package)
                    && (dir.is_empty() || path.starts_with(&format!("{dir}/")));
                if !poisoned {
                    self.check = Some((path, index, package + 1));
                }
            } else {
                self.output.insert(path, self.targets[index].1.clone());
            }
        } else if let Some((path, owning)) = self.owners.pop_first() {
            if owning.len() == 1 {
                let index = *owning.first().expect("one owner");
                if self.roots.get(&self.targets[index].1.root) == Some(&1) {
                    self.check = Some((path, index, 0));
                }
            }
        } else {
            self.phase = CargoPhase::Done;
            return Some(CargoTargets {
                owners: std::mem::take(&mut self.output),
            });
        }
        None
    }
}

/// What a package manifest states about its edition.
enum Edition {
    /// Read exactly: whether it is edition 2015 (also when `edition` is absent).
    Known(bool),
    /// An edition this module can't read: a value Cargo doesn't accept, or another shape.
    Unknown,
    /// `edition.workspace = true`: the workspace's `[workspace.package] edition`.
    Inherited,
}

fn stated_edition(package: &toml::Table) -> Edition {
    match package.get("edition") {
        None => Edition::Known(true),
        Some(toml::Value::String(edition)) => {
            known_edition(edition).map_or(Edition::Unknown, Edition::Known)
        }
        Some(toml::Value::Table(inherit))
            if inherit.len() == 1
                && inherit.get("workspace") == Some(&toml::Value::Boolean(true)) =>
        {
            Edition::Inherited
        }
        Some(_) => Edition::Unknown,
    }
}

/// Whether an edition Cargo accepts is 2015; `None` for any other value.
fn known_edition(edition: &str) -> Option<bool> {
    match edition {
        "2015" => Some(true),
        "2018" | "2021" | "2024" => Some(false),
        _ => None,
    }
}

/// Cargo's search for the workspace root of the package at `member` (#1610): from the
/// package's own directory upward, the first retained manifest with a `[workspace]` table
/// that doesn't exclude the package is the root, as in Cargo's `find_root`. The root's
/// `members` must then include the package. The search proves no root, so the edition stays
/// unknown, when the package or a manifest on the way names its root by `package.workspace`,
/// a manifest on the way isn't readable, the root's `members` or `exclude` can't be read
/// exactly, or the root doesn't list the package.
struct WorkspaceSearch {
    member: String,
    next: Option<String>,
}

impl WorkspaceSearch {
    fn new(member: &str, package: &toml::Table) -> Option<Self> {
        (!package.contains_key("workspace")).then(|| Self {
            member: member.to_owned(),
            next: Some(member.to_owned()),
        })
    }

    /// One directory of the search. `Some` ends it with the edition proved (`Some(edition_2015)`)
    /// or not (`None`).
    fn step(
        &mut self,
        manifests: &[Manifest],
        manifest_dirs: &BTreeMap<String, usize>,
        workspaces: &mut BTreeMap<String, WorkspaceIndex>,
        #[cfg(test)] work: &mut usize,
    ) -> Option<Option<bool>> {
        let Some(dir) = self.next.take() else {
            return Some(None);
        };
        self.next = (!dir.is_empty()).then(|| parent(&dir).to_owned());
        // A directory without a retained manifest: look further up.
        let &index = manifest_dirs.get(&dir)?;
        let Some(table) = manifests[index].table.as_ref() else {
            return Some(None);
        };
        let Some(workspace) = table.get("workspace") else {
            // A member manifest naming its own root redirects Cargo's search.
            let names_root = table
                .get("package")
                .and_then(toml::Value::as_table)
                .is_some_and(|package| package.contains_key("workspace"));
            return names_root.then_some(None);
        };
        // Each root's `members` and `exclude` are read once, for all its members.
        let workspace = workspaces.entry(dir.clone()).or_insert_with(|| {
            WorkspaceIndex::new(
                workspace,
                &dir,
                #[cfg(test)]
                work,
            )
        });
        match workspace.root_of(&dir, &self.member) {
            Root::Not => None,
            Root::Unproved => Some(None),
            // A selected root without an edition proves none: Cargo rejects the member.
            Root::Found(edition) => Some(edition.and_then(known_edition)),
        }
    }
}

/// One `members` or `exclude` entry whose matches this module can prove (#1610): a literal
/// path, or (in `members` only) `dir/*`, every child directory of `dir`. Any other glob is
/// one this module doesn't match, and Cargo rejects some of them.
enum WorkspaceEntry {
    Path(String),
    Children(String),
}

/// A root's `members` (`children` true) or `exclude` entries, resolved against `dir`.
/// `None` when the key isn't a list of strings or any entry is outside the supported forms,
/// so membership in that root can't be proved.
fn workspace_entries(
    workspace: &toml::Table,
    dir: &str,
    key: &str,
    children: bool,
) -> Option<Vec<WorkspaceEntry>> {
    const GLOB: [char; 6] = ['*', '?', '[', ']', '{', '}'];
    let entry = |raw: &str| -> Option<WorkspaceEntry> {
        // An absolute path (`/x`, `/*`, `C:/x`) or a `\` separator is no relative entry.
        if raw.starts_with('/') || raw.contains('\\') || raw.get(1..2) == Some(":") {
            return None;
        }
        if !raw.contains(GLOB) {
            return relative(dir, raw).map(WorkspaceEntry::Path);
        }
        let raw = raw.trim_end_matches('/');
        let parent = match raw.rsplit_once('/') {
            Some((parent, "*")) => parent,
            None if raw == "*" => "",
            _ => return None,
        };
        let literal = !parent.contains(GLOB) && !parent.split('/').any(|part| part == "..");
        if !(children && literal) {
            return None;
        }
        relative(dir, parent).map(WorkspaceEntry::Children)
    };
    match workspace.get(key) {
        None => Some(vec![]),
        Some(toml::Value::Array(values)) => {
            values.iter().map(|value| entry(value.as_str()?)).collect()
        }
        Some(_) => None,
    }
}

/// The most `members` plus `exclude` entries one root may have and still prove membership:
/// one continuation unit reads a root's whole list, so this bounds that unit's work. A root
/// with more leaves its members' inherited editions unknown.
const MAX_WORKSPACE_ENTRIES: usize = 256;

/// The most bytes a root's `members` plus `exclude` entries may total and still prove
/// membership, for the same reason: normalizing them is one unit's work, and one long entry
/// can be as costly as many short ones. 64 KiB keeps that unit well under a millisecond.
const MAX_WORKSPACE_ENTRY_BYTES: usize = 64 * 1024;

/// A root's `members` and `exclude` entries, or `None` when its membership can't be proved:
/// over `MAX_WORKSPACE_ENTRIES` entries or `MAX_WORKSPACE_ENTRY_BYTES` bytes of entries, or
/// an entry `workspace_entries` doesn't accept.
fn workspace_membership(
    workspace: &toml::Table,
    dir: &str,
) -> Option<(Vec<WorkspaceEntry>, Vec<WorkspaceEntry>)> {
    let values = |key: &str| {
        workspace
            .get(key)
            .and_then(toml::Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let (members, exclude) = (values("members"), values("exclude"));
    if members.len() + exclude.len() > MAX_WORKSPACE_ENTRIES {
        return None;
    }
    let bytes: usize = members
        .iter()
        .chain(exclude)
        .map(|value| value.as_str().map_or(0, str::len))
        .sum();
    if bytes > MAX_WORKSPACE_ENTRY_BYTES {
        return None;
    }
    Some((
        workspace_entries(workspace, dir, "members", true)?,
        workspace_entries(workspace, dir, "exclude", false)?,
    ))
}

/// One `[workspace]` root's membership, read once for all its members: literal paths in sets
/// probed with the member's directories (Cargo's `is_excluded` prefix rule and literal
/// membership), and the parents named by `dir/*` entries, probed with the member's parent.
struct WorkspaceIndex {
    /// `members` or `exclude` can't be proved, or the edition isn't a string.
    unproved: bool,
    members: BTreeSet<String>,
    children_of: BTreeSet<String>,
    exclude: BTreeSet<String>,
    edition: Option<String>,
}

impl WorkspaceIndex {
    fn new(workspace: &toml::Value, dir: &str, #[cfg(test)] work: &mut usize) -> Self {
        let mut index = Self {
            unproved: true,
            members: BTreeSet::new(),
            children_of: BTreeSet::new(),
            exclude: BTreeSet::new(),
            edition: None,
        };
        let Some(workspace) = workspace.as_table() else {
            return index;
        };
        let Some((members, exclude)) = workspace_membership(workspace, dir) else {
            return index;
        };
        #[cfg(test)]
        {
            *work += members.len() + exclude.len();
        }
        for entry in members {
            match entry {
                WorkspaceEntry::Path(path) => index.members.insert(path),
                WorkspaceEntry::Children(parent) => index.children_of.insert(parent),
            };
        }
        for entry in exclude {
            if let WorkspaceEntry::Path(path) = entry {
                index.exclude.insert(path);
            }
        }
        match workspace
            .get("package")
            .and_then(|package| package.get("edition"))
        {
            None => {}
            Some(toml::Value::String(edition)) => index.edition = Some(edition.clone()),
            Some(_) => return index,
        }
        index.unproved = false;
        index
    }

    /// Whether this root at `dir` is the workspace root of the package at `member`.
    fn root_of(&self, dir: &str, member: &str) -> Root<'_> {
        if self.unproved {
            return Root::Unproved;
        }
        // `member` and each of its directories up to `dir`, nearest first.
        let mut ancestors = vec![member];
        while let Some(last) = ancestors.last().copied().filter(|last| *last != dir) {
            ancestors.push(parent(last));
        }
        let under = |set: &BTreeSet<String>| ancestors.iter().any(|path| set.contains(*path));
        if under(&self.exclude) && !under(&self.members) {
            return Root::Not;
        }
        let listed = member == dir
            || self.members.contains(member)
            || self.children_of.contains(parent(member));
        if !listed {
            return Root::Unproved;
        }
        Root::Found(self.edition.as_deref())
    }
}

enum Root<'t> {
    /// Not the package's workspace root: Cargo looks further up.
    Not,
    /// The search can't go on exactly.
    Unproved,
    /// The root, with its `[workspace.package] edition` when it states one.
    Found(Option<&'t str>),
}

/// The test oracle's reading of whether the manifest at `dir` is the workspace root of the
/// package at `member` (at or below `dir`), by Cargo's rules, without an index.
#[cfg(test)]
fn workspace_root<'t>(table: &'t toml::Table, dir: &str, member: &str) -> Root<'t> {
    let Some(workspace) = table.get("workspace") else {
        // A member manifest naming its own root redirects Cargo's search.
        let names_root = table
            .get("package")
            .and_then(toml::Value::as_table)
            .is_some_and(|package| package.contains_key("workspace"));
        return if names_root {
            Root::Unproved
        } else {
            Root::Not
        };
    };
    let Some(workspace) = workspace.as_table() else {
        return Root::Unproved;
    };
    let Some((members, exclude)) = workspace_membership(workspace, dir) else {
        return Root::Unproved;
    };
    let under = |entry: &WorkspaceEntry| match entry {
        WorkspaceEntry::Path(prefix) => {
            prefix.is_empty() || member == prefix || member.starts_with(&format!("{prefix}/"))
        }
        WorkspaceEntry::Children(_) => false,
    };
    // Cargo's `is_excluded`: under an `exclude` path and not under a literal `members` path.
    if exclude.iter().any(under) && !members.iter().any(under) {
        return Root::Not;
    }
    let listed = member == dir
        || members.iter().any(|entry| match entry {
            WorkspaceEntry::Path(path) => path == member,
            WorkspaceEntry::Children(children_of) => parent(member) == children_of,
        });
    if !listed {
        return Root::Unproved;
    }
    let edition = workspace
        .get("package")
        .and_then(|package| package.get("edition"));
    match edition {
        None => Root::Found(None),
        Some(toml::Value::String(edition)) => Root::Found(Some(edition)),
        Some(_) => Root::Unproved,
    }
}

/// `entry` resolved against `dir`, normalized; `""` is the workspace root itself. `None` when
/// it leaves the workspace or is not a relative path.
fn relative(dir: &str, entry: &str) -> Option<String> {
    if entry.starts_with('/') || entry.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in entry.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The test oracle's inherited edition: the same rule as `WorkspaceSearch`, as one loop.
#[cfg(test)]
fn oracle_inherited_edition(manifests: &[Manifest], member: &str) -> Option<bool> {
    let own = manifests.iter().find(|manifest| manifest.dir == member)?;
    let package = own.table.as_ref()?.get("package")?.as_table()?;
    if package.contains_key("workspace") {
        return None;
    }
    let mut dir = member.to_owned();
    loop {
        if let Some(manifest) = manifests.iter().find(|manifest| manifest.dir == dir) {
            match workspace_root(manifest.table.as_ref()?, &dir, member) {
                Root::Not => {}
                Root::Unproved => return None,
                Root::Found(edition) => return known_edition(edition?),
            }
        }
        if dir.is_empty() {
            return None;
        }
        dir = parent(&dir).to_owned();
    }
}

/// `dir/path`, normalized; `None` when it leaves the workspace or is not a document path.
fn join(dir: &str, path: &str) -> Option<String> {
    if path.starts_with('/') || path.contains('\\') {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Every document a crate root reaches, and whether every file it reached names only modules
/// this module can follow exactly. A root that is not a captured document reaches nothing.
fn bool_field(table: &toml::Table, key: &str) -> Result<Option<bool>, ()> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(value)) => Ok(Some(*value)),
        Some(_) => Err(()),
    }
}

/// The targets one package manifest declares or Cargo infers, by Cargo's target rules.
/// `None` when the manifest declares something this module cannot read exactly.
#[cfg(test)]
fn package_targets(
    dir: &str,
    manifest: &toml::Table,
    documents: &BTreeSet<&str>,
    manifests: &[Manifest],
) -> Option<Vec<CargoTarget>> {
    let Some(package) = manifest.get("package") else {
        // A virtual (workspace-only) manifest declares no target.
        return Some(vec![]);
    };
    let package = package.as_table()?;
    let name = package.get("name")?.as_str()?;
    let version = package
        .get("version")
        .and_then(toml::Value::as_str)
        .map(str::to_owned);
    let edition_2015 = match stated_edition(package) {
        Edition::Known(edition_2015) => Some(edition_2015),
        Edition::Unknown => None,
        Edition::Inherited => oracle_inherited_edition(manifests, dir),
    };
    let exists = |path: &str| documents.contains(path);
    let at = |relative: &str| join(dir, relative);
    // One entry per Cargo target, never deduplicated: two targets on one crate root (Cargo
    // accepts two `[[bin]]` with the same `path`) must stay two, so `finish` sees the root
    // shared. An inferred target is skipped where an explicit one claims its name or path.
    let mut targets = Vec::new();
    let mut push = |kind: &str, root: String| {
        targets.push(CargoTarget {
            kind: kind.to_owned(),
            root,
            package: name.to_owned(),
            version: version.clone(),
        });
    };
    // Library: `[lib]` with its path, else `src/lib.rs` unless `autolib = false`.
    let autolib = bool_field(package, "autolib").ok()?.unwrap_or(true);
    match manifest.get("lib") {
        Some(lib) => {
            let lib = lib.as_table()?;
            let path = match lib.get("path") {
                Some(path) => at(path.as_str()?)?,
                None => at("src/lib.rs")?,
            };
            push("lib", path);
        }
        None if autolib => {
            let path = at("src/lib.rs")?;
            if exists(&path) {
                push("lib", path);
            }
        }
        None => {}
    }
    // Build script: `package.build` as a path or a boolean, else `build.rs`.
    match package.get("build") {
        Some(toml::Value::String(path)) => push("build", at(path)?),
        Some(toml::Value::Boolean(false)) => {}
        Some(toml::Value::Boolean(true)) | None => {
            let path = at("build.rs")?;
            if exists(&path) {
                push("build", path);
            }
        }
        Some(_) => return None,
    }
    // Binaries, examples, tests and benches: explicit arrays plus Cargo's inferred targets.
    for (kind, section, auto, directory) in [
        ("bin", "bin", "autobins", "src/bin"),
        ("example", "example", "autoexamples", "examples"),
        ("test", "test", "autotests", "tests"),
        ("bench", "bench", "autobenches", "benches"),
    ] {
        let mut inferred: BTreeMap<String, String> = BTreeMap::new();
        if kind == "bin" {
            let main = at("src/main.rs")?;
            if exists(&main) {
                inferred.insert(name.to_owned(), main);
            }
        }
        let prefix = format!("{}/", at(directory)?);
        for document in documents.range::<&str, _>(prefix.as_str()..) {
            let Some(rest) = document.strip_prefix(&prefix) else {
                break;
            };
            match rest.split('/').collect::<Vec<_>>()[..] {
                [file] => {
                    if let Some(stem) = file.strip_suffix(".rs") {
                        inferred
                            .entry(stem.to_owned())
                            .or_insert((*document).to_owned());
                    }
                }
                [stem, "main.rs"] => {
                    inferred
                        .entry(stem.to_owned())
                        .or_insert((*document).to_owned());
                }
                _ => {}
            }
        }
        let explicit = match manifest.get(section) {
            None => vec![],
            Some(toml::Value::Array(entries)) => entries.iter().collect(),
            Some(_) => return None,
        };
        let mut explicit_names = BTreeSet::new();
        let mut explicit_paths = BTreeSet::new();
        for entry in &explicit {
            let entry = entry.as_table()?;
            let path = match (entry.get("path"), entry.get("name")) {
                (Some(path), _) => at(path.as_str()?)?,
                (None, Some(target_name)) => {
                    let target_name = target_name.as_str()?;
                    match inferred.get(target_name) {
                        Some(path) => path.clone(),
                        None => at(&format!("{directory}/{target_name}.rs"))?,
                    }
                }
                (None, None) => return None,
            };
            if let Some(target_name) = entry.get("name") {
                explicit_names.insert(target_name.as_str()?.to_owned());
            }
            explicit_paths.insert(path.clone());
            push(kind, path);
        }
        let discover = match bool_field(package, auto).ok()? {
            Some(value) => value,
            // Edition 2015 turns discovery off for a kind with explicit targets.
            None => manifest.get(section).is_none() || !edition_2015?,
        };
        if discover {
            for (target_name, path) in inferred {
                if !explicit_names.contains(&target_name) && !explicit_paths.contains(&path) {
                    push(kind, path);
                }
            }
        }
    }
    Some(targets)
}

/// Reads a module-level `cfg_if!` invocation (#1614): the module references its branches
/// declare, given the inline module path where it stands, or `None` when it isn't followed.
type CfgIfReader = fn(tree_sitter::Node<'_>, &[u8], &[String]) -> Option<Vec<ModRef>>;

/// The module references of one Rust source, or `None` when it cannot be parsed.
fn module_refs(source: &[u8], cfg_if: CfgIfReader) -> Option<FileModules> {
    let mut parser = crate::measured_parse::parser();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(source, None)?;
    let text = |node: tree_sitter::Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
    let mut modules = FileModules::default();
    // (node, inline module path when the node is an item list of the file's module tree)
    let mut pending = vec![(tree.root_node(), Some(Vec::<String>::new()))];
    while let Some((node, inline)) = pending.pop() {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            match child.kind() {
                "mod_item" => {
                    let Some(name) = child.child_by_field_name("name").and_then(text) else {
                        modules.uncertain = true;
                        continue;
                    };
                    let path = match path_attribute(child, &text) {
                        Ok(path) => path,
                        Err(()) => {
                            modules.uncertain = true;
                            continue;
                        }
                    };
                    match (child.child_by_field_name("body"), &inline) {
                        (Some(body), Some(inline)) => {
                            // A `#[path]` on an inline module moves its nested modules.
                            if path.is_some() {
                                modules.uncertain = true;
                            }
                            let mut nested = inline.clone();
                            nested.push(unraw(name).to_owned());
                            pending.push((body, Some(nested)));
                        }
                        (Some(body), None) => pending.push((body, None)),
                        (None, Some(inline)) => modules.refs.push(match path {
                            Some(path) => ModRef::Path {
                                inline: inline.clone(),
                                path,
                            },
                            // rustc looks `mod r#name;` up as `name.rs` (#1610).
                            None => ModRef::Conventional {
                                inline: inline.clone(),
                                name: unraw(name).to_owned(),
                            },
                        }),
                        // A file module declared in a block.
                        (None, None) => modules.uncertain = true,
                    }
                }
                "macro_invocation" => {
                    let is_include = child
                        .child_by_field_name("macro")
                        .and_then(text)
                        .is_some_and(|name| {
                            matches!(name, "include" | "std::include" | "core::include")
                        });
                    if is_include {
                        if let Some(path) = include_path(child, &text) {
                            modules.refs.push(ModRef::Include(path));
                        }
                    } else if let Some(refs) = inline
                        .as_ref()
                        .filter(|_| names_cfg_if(child, &text))
                        .and_then(|inline| cfg_if(child, source, inline))
                    {
                        // A module-level `cfg_if!` declares its branches' modules here (#1614).
                        modules.refs.extend(refs);
                    } else if declares_file_module(child, &text) {
                        // `mod name;` inside another macro is invisible to the tree.
                        modules.uncertain = true;
                    }
                }
                // An item `cfg_if!( ... );` parses as an expression statement (#1614).
                "expression_statement" if inline.is_some() && is_macro_statement(child) => {
                    pending.push((child, inline.clone()))
                }
                _ => pending.push((child, None)),
            }
        }
    }
    Some(modules)
}

/// A module name as rustc looks its file up: a raw identifier without its `r#`.
fn unraw(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// The macro paths read as `cfg_if!` (#1614). The name is trusted, not resolved.
const CFG_IF_PATHS: [&str; 3] = ["cfg_if", "cfg_if::cfg_if", "::cfg_if::cfg_if"];

/// Whether a macro invocation names `cfg_if!` (#1614), whitespace aside.
fn names_cfg_if<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    invocation
        .child_by_field_name("macro")
        .and_then(text)
        .is_some_and(|name| {
            let compact: String = name.chars().filter(|c| !c.is_whitespace()).collect();
            CFG_IF_PATHS.contains(&compact.as_str())
        })
}

/// Whether an expression statement is a macro invocation alone, as an item `cfg_if!( ... );`
/// parses (#1614).
fn is_macro_statement(statement: tree_sitter::Node<'_>) -> bool {
    let mut cursor = statement.walk();
    let mut named = statement
        .named_children(&mut cursor)
        .filter(|node| !node.kind().ends_with("comment"));
    matches!(
        (named.next(), named.next()),
        (Some(node), None) if node.kind() == "macro_invocation"
    )
}

// Test-only count of the nodes the `cfg_if!` reader visits, so tests can bound its work.
#[cfg(test)]
thread_local! {
    static CFG_IF_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cfg_if_work(_units: usize) {
    #[cfg(test)]
    CFG_IF_WORK.with(|work| work.set(work.get() + _units));
}

/// The module references a module-level `cfg_if!` declares in every branch (#1614), with
/// `inline` the inline module path where it stands. `None` when it isn't the `cfg-if` form
/// exactly, or a branch holds a module this reader doesn't follow: the caller then keeps the
/// conservative limit. Each token group is read once, so the work is linear in the parse.
fn cfg_if_refs(
    invocation: tree_sitter::Node<'_>,
    source: &[u8],
    inline: &[String],
) -> Option<Vec<ModRef>> {
    let text = |node: tree_sitter::Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
    if invocation.has_error() {
        return None;
    }
    let mut cursor = invocation.walk();
    let arguments = invocation
        .children(&mut cursor)
        .find(|node| node.kind() == "token_tree")?;
    if inline_bytes(inline) > MAX_CFG_IF_INLINE_BYTES {
        return None;
    }
    let mut refs = Vec::new();
    // (token group, inline module path, a `cfg_if!` body rather than a list of items)
    let mut pending = vec![(arguments, copy_path(inline), true)];
    while let Some((group, inline, conditional)) = pending.pop() {
        let tokens = group_tokens(group);
        if conditional {
            for body in cfg_if_bodies(&tokens, &text)? {
                pending.push((body, copy_path(&inline), false));
            }
        } else {
            branch_items(&tokens, &inline, &text, &mut refs, &mut pending)?;
        }
    }
    Some(refs)
}

/// The most bytes an inline module path may hold where a `cfg_if!` is read (its names, one
/// separator each). A deeper path is not followed, so each pending group and module reference
/// copies a bounded path and the reader's work stays linear in the parse.
const MAX_CFG_IF_INLINE_BYTES: usize = 256;

fn inline_bytes(inline: &[String]) -> usize {
    inline.iter().map(|name| name.len() + 1).sum()
}

/// A copy of an inline module path, charged to the reader's work by its size.
fn copy_path(inline: &[String]) -> Vec<String> {
    cfg_if_work(inline_bytes(inline));
    inline.to_vec()
}

/// A token group's tokens, without its delimiters and comments.
fn group_tokens(group: tree_sitter::Node<'_>) -> Vec<tree_sitter::Node<'_>> {
    let mut cursor = group.walk();
    let children: Vec<_> = group.children(&mut cursor).collect();
    cfg_if_work(children.len());
    let inner = children
        .get(1..children.len().saturating_sub(1))
        .unwrap_or_default();
    inner
        .iter()
        .copied()
        .filter(|node| !node.kind().ends_with("comment"))
        .collect()
}

/// The branch bodies of `if #[cfg(..)] { .. }`, then any `else if #[cfg(..)] { .. }`, then an
/// optional `else { .. }`; `None` for any other form.
fn cfg_if_bodies<'t, 's>(
    tokens: &[tree_sitter::Node<'t>],
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Option<Vec<tree_sitter::Node<'t>>> {
    let braces = |node: tree_sitter::Node<'_>| {
        node.kind() == "token_tree" && node.child(0).and_then(text) == Some("{")
    };
    let mut bodies = Vec::new();
    let mut at = 0;
    loop {
        let [keyword, hash, condition, body] = *tokens.get(at..at + 4)? else {
            return None;
        };
        if text(keyword) != Some("if")
            || text(hash) != Some("#")
            || !is_cfg_condition(condition, text)
            || !braces(body)
        {
            return None;
        }
        bodies.push(body);
        at += 4;
        match tokens.get(at..)? {
            [] => return Some(bodies),
            [keyword, body] if text(*keyword) == Some("else") && braces(*body) => {
                bodies.push(*body);
                return Some(bodies);
            }
            // `else if`: the next round reads the `if`.
            [keyword, _, ..] if text(*keyword) == Some("else") => at += 1,
            _ => return None,
        }
    }
}

/// Whether `[cfg(..)]` is the bracketed group of a `#[cfg(..)]` with a non-empty predicate.
fn is_cfg_condition<'s>(
    group: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    if group.kind() != "token_tree" || group.child(0).and_then(text) != Some("[") {
        return false;
    }
    match group_tokens(group)[..] {
        [name, predicate] => {
            text(name) == Some("cfg")
                && predicate.kind() == "token_tree"
                && predicate.child(0).and_then(text) == Some("(")
                && !group_tokens(predicate).is_empty()
        }
        _ => false,
    }
}

/// Reads one `cfg_if!` branch's items (or an inline module's, inside one), item by item:
/// outer attributes, an optional visibility, then a `mod`, a macro invocation, or another item
/// up to its `;` or braced body. `mod name;` is a module reference; `mod name { .. }` and a
/// nested `cfg_if!` are queued. `None` when a token doesn't start a known item, an item has no
/// end, a `mod` names a `path` attribute, or another token group holds a `mod name;`.
fn branch_items<'t, 's>(
    tokens: &[tree_sitter::Node<'t>],
    inline: &[String],
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
    refs: &mut Vec<ModRef>,
    pending: &mut Vec<(tree_sitter::Node<'t>, Vec<String>, bool)>,
) -> Option<()> {
    let leaf = |at: usize, want: &str| {
        tokens
            .get(at)
            .is_some_and(|node| node.kind() != "token_tree" && text(*node) == Some(want))
    };
    let group = |at: usize, open: &str| {
        tokens.get(at).is_some_and(|node| {
            node.kind() == "token_tree" && node.child(0).and_then(text) == Some(open)
        })
    };
    let mut at = 0;
    while at < tokens.len() {
        cfg_if_work(1);
        // Outer (or, in an inline module, inner) attributes.
        let mut path_attribute = false;
        loop {
            let open = if leaf(at, "#") && leaf(at + 1, "!") {
                at + 2
            } else if leaf(at, "#") || leaf(at, "#!") {
                at + 1
            } else {
                break;
            };
            if !group(open, "[") {
                break;
            }
            path_attribute |= names_path(tokens[open], text);
            at = open + 1;
        }
        if leaf(at, "pub") {
            at += 1;
            if group(at, "(") {
                if declares_file_module(tokens[at], text) {
                    return None;
                }
                at += 1;
            }
        }
        let head = *tokens.get(at)?;
        if leaf(at, "mod") {
            if path_attribute {
                return None;
            }
            let name = tokens
                .get(at + 1)
                .filter(|node| node.kind() == "identifier")
                .and_then(|node| text(*node))?;
            if leaf(at + 2, ";") {
                refs.push(ModRef::Conventional {
                    inline: copy_path(inline),
                    name: unraw(name).to_owned(),
                });
            } else if group(at + 2, "{") {
                let mut nested = copy_path(inline);
                nested.push(unraw(name).to_owned());
                if inline_bytes(&nested) > MAX_CFG_IF_INLINE_BYTES {
                    return None;
                }
                pending.push((tokens[at + 2], nested, false));
            } else {
                return None;
            }
            at += 3;
            continue;
        }
        // A macro invocation: a path, `!`, then its arguments; `macro_rules!` names its macro
        // first. Braced arguments may take a `;`, others need one.
        let run = tokens[at..]
            .iter()
            .take_while(|node| node.kind() == "identifier" || text(**node) == Some("::"))
            .count();
        if run > 0 && leaf(at + run, "!") {
            let path: String = tokens[at..at + run]
                .iter()
                .map(|node| text(*node).unwrap_or_default())
                .collect();
            let mut arguments = at + run + 1;
            if path == "macro_rules" {
                tokens
                    .get(arguments)
                    .filter(|node| node.kind() == "identifier")?;
                arguments += 1;
            }
            let node = *tokens
                .get(arguments)
                .filter(|node| node.kind() == "token_tree")?;
            if CFG_IF_PATHS.contains(&path.as_str()) {
                pending.push((node, copy_path(inline), true));
            } else if declares_file_module(node, text) {
                return None;
            }
            at = arguments + 1;
            if group(arguments, "{") {
                if leaf(at, ";") {
                    at += 1;
                }
            } else if leaf(at, ";") {
                at += 1;
            } else {
                return None;
            }
            continue;
        }
        // Any other item: what ends it, from its keyword after any qualifiers.
        let (semicolon, body) = match text(head) {
            Some("use" | "type" | "static") => (true, false),
            Some("extern") if leaf(at + 1, "crate") => (true, false),
            Some("const")
                if !["fn", "unsafe", "async", "extern"]
                    .iter()
                    .any(|next| leaf(at + 1, next)) =>
            {
                (true, false)
            }
            _ => {
                let mut keyword = at;
                let mut external = false;
                loop {
                    if ["const", "async", "unsafe", "auto"]
                        .iter()
                        .any(|qualifier| leaf(keyword, qualifier))
                    {
                        keyword += 1;
                    } else if leaf(keyword, "extern") {
                        external = true;
                        keyword += 1;
                        if tokens.get(keyword).is_some_and(|node| is_literal(*node)) {
                            keyword += 1;
                        }
                    } else {
                        break;
                    }
                }
                if ["fn", "struct", "union"].iter().any(|kw| leaf(keyword, kw)) {
                    (true, true)
                } else if ["impl", "trait", "enum"].iter().any(|kw| leaf(keyword, kw))
                    || external && group(keyword, "{")
                {
                    (false, true)
                } else {
                    return None;
                }
            }
        };
        at += 1;
        loop {
            cfg_if_work(1);
            let token = *tokens.get(at)?;
            at += 1;
            if token.kind() == "token_tree" {
                if declares_file_module(token, text) {
                    return None;
                }
                if body && group(at - 1, "{") {
                    break;
                }
            } else if semicolon && text(token) == Some(";") {
                break;
            } else if matches!(text(token), Some(";" | "mod")) {
                return None;
            }
        }
    }
    Some(())
}

/// Whether a token is a literal, which no token scan reads into.
fn is_literal(node: tree_sitter::Node<'_>) -> bool {
    matches!(
        node.kind(),
        "string_literal" | "raw_string_literal" | "char_literal"
    )
}

/// Whether an attribute's tokens, string literals aside, hold the identifier `path`: a
/// `#[path]`, or a `cfg_attr` that could set one.
fn names_path<'s>(
    attribute: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let mut pending = vec![attribute];
    while let Some(node) = pending.pop() {
        cfg_if_work(1);
        if node.kind() == "identifier" && text(node) == Some("path") {
            return true;
        }
        if !is_literal(node) {
            let mut cursor = node.walk();
            pending.extend(node.children(&mut cursor));
        }
    }
    false
}

/// Whether a macro invocation's tokens, string literals aside, hold `mod <name>;`.
fn declares_file_module<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let mut leaves = Vec::new();
    let mut pending = vec![invocation];
    while let Some(node) = pending.pop() {
        cfg_if_work(1);
        if matches!(
            node.kind(),
            "string_literal" | "raw_string_literal" | "char_literal"
        ) || node.kind().ends_with("comment")
        {
            continue;
        }
        if node.child_count() == 0 {
            leaves.push(text(node).unwrap_or_default());
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        pending.extend(children.into_iter().rev());
    }
    leaves
        .windows(3)
        .any(|w| w[0] == "mod" && w[2] == ";" && w[1] != ";")
}

/// The literal of a `#[path = "..."]` attribute on `item`; `Err` for a `path` this module
/// cannot read exactly (a non-literal, an escape, or one under `cfg_attr`).
fn path_attribute<'s>(
    item: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Result<Option<String>, ()> {
    let mut found = None;
    let mut sibling = item.prev_named_sibling();
    while let Some(node) = sibling {
        match node.kind() {
            "line_comment" | "block_comment" => {}
            "attribute_item" => {
                let attribute = text(node).ok_or(())?;
                let compact: String = attribute.chars().filter(|c| !c.is_whitespace()).collect();
                if compact.starts_with("#[path=") {
                    let literal = string_literal(node, text).ok_or(())?;
                    if found.replace(literal).is_some() {
                        return Err(());
                    }
                } else if compact.starts_with("#[cfg_attr(") && compact.contains("path") {
                    return Err(());
                }
            }
            _ => break,
        }
        sibling = node.prev_named_sibling();
    }
    Ok(found)
}

/// The single plain string literal under `node`, without escapes.
fn string_literal<'s>(
    node: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Option<String> {
    let mut literals = Vec::new();
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "string_literal" | "raw_string_literal") {
            literals.push(node);
            continue;
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
    }
    let [literal] = literals[..] else {
        return None;
    };
    let mut cursor = literal.walk();
    let content: Vec<_> = literal.named_children(&mut cursor).collect();
    match &content[..] {
        [part] if part.kind() == "string_content" => {
            let value = text(*part)?;
            (!value.contains('\\') || literal.kind() == "raw_string_literal")
                .then(|| value.to_owned())
        }
        _ => None,
    }
}

/// The path of `include!("...")` when its only argument is a plain string literal.
fn include_path<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Option<String> {
    let mut cursor = invocation.walk();
    let tokens = invocation
        .named_children(&mut cursor)
        .find(|n| n.kind() == "token_tree")?;
    let mut cursor = tokens.walk();
    let [argument] = tokens.named_children(&mut cursor).collect::<Vec<_>>()[..] else {
        return None;
    };
    matches!(argument.kind(), "string_literal" | "raw_string_literal")
        .then(|| string_literal(argument, text))
        .flatten()
}

/// An independent `cfg_if!` reader for the equivalence tests (#1614): it copies the
/// invocation into an owned token tree, then reads it by recursive descent over slices.
#[cfg(test)]
mod oracle_cfg_if {
    use super::{CFG_IF_PATHS, ModRef, unraw};

    enum Tok {
        Leaf {
            text: String,
            identifier: bool,
            literal: bool,
        },
        Group {
            open: String,
            close: String,
            inner: Vec<Tok>,
        },
    }

    fn is(token: &Tok, want: &str) -> bool {
        matches!(token, Tok::Leaf { text, .. } if text == want)
    }

    fn group<'t>(token: &'t Tok, want: &str) -> Option<&'t [Tok]> {
        match token {
            Tok::Group { open, inner, .. } if open == want => Some(inner),
            _ => None,
        }
    }

    fn copy(node: tree_sitter::Node<'_>, source: &[u8]) -> Tok {
        let text = |node: tree_sitter::Node<'_>| {
            String::from_utf8_lossy(&source[node.byte_range()]).into_owned()
        };
        if node.kind() != "token_tree" {
            return Tok::Leaf {
                text: text(node),
                identifier: node.kind() == "identifier",
                literal: matches!(
                    node.kind(),
                    "string_literal" | "raw_string_literal" | "char_literal"
                ),
            };
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        let (Some(first), Some(last)) = (children.first(), children.last()) else {
            unreachable!("a token tree has its delimiters");
        };
        Tok::Group {
            open: text(*first),
            close: text(*last),
            inner: children[1..children.len() - 1]
                .iter()
                .filter(|child| !child.kind().ends_with("comment"))
                .map(|child| copy(*child, source))
                .collect(),
        }
    }

    pub(super) fn refs(
        invocation: tree_sitter::Node<'_>,
        source: &[u8],
        inline: &[String],
    ) -> Option<Vec<ModRef>> {
        if invocation.has_error()
            || !inline.is_empty() && inline.join("/").len() + 1 > super::MAX_CFG_IF_INLINE_BYTES
        {
            return None;
        }
        let mut cursor = invocation.walk();
        let arguments = invocation
            .children(&mut cursor)
            .find(|child| child.kind() == "token_tree")?;
        let Tok::Group { inner, .. } = copy(arguments, source) else {
            return None;
        };
        let mut refs = Vec::new();
        conditional(&inner, inline, &mut refs)?;
        Some(refs)
    }

    fn conditional(tokens: &[Tok], inline: &[String], refs: &mut Vec<ModRef>) -> Option<()> {
        let [keyword, hash, condition, body, rest @ ..] = tokens else {
            return None;
        };
        if !is(keyword, "if") || !is(hash, "#") || !cfg(group(condition, "[")?) {
            return None;
        }
        items(group(body, "{")?, inline, refs)?;
        match rest {
            [] => Some(()),
            [keyword, last] if is(keyword, "else") && group(last, "{").is_some() => {
                items(group(last, "{")?, inline, refs)
            }
            [keyword, rest @ ..] if is(keyword, "else") => conditional(rest, inline, refs),
            _ => None,
        }
    }

    fn cfg(condition: &[Tok]) -> bool {
        matches!(condition, [name, predicate] if is(name, "cfg")
            && group(predicate, "(").is_some_and(|inner| !inner.is_empty()))
    }

    fn items(tokens: &[Tok], inline: &[String], refs: &mut Vec<ModRef>) -> Option<()> {
        let mut rest = tokens;
        while !rest.is_empty() {
            rest = item(rest, inline, refs)?;
        }
        Some(())
    }

    fn is_group(token: Option<&Tok>, open: &str) -> bool {
        token.is_some_and(|token| group(token, open).is_some())
    }

    /// One item at the start of `tokens`, and the tokens after it.
    fn item<'t>(tokens: &'t [Tok], inline: &[String], refs: &mut Vec<ModRef>) -> Option<&'t [Tok]> {
        let mut rest = tokens;
        let mut path_attribute = false;
        loop {
            rest = match rest {
                [hash, bang, attribute, tail @ ..]
                    if is(hash, "#") && is(bang, "!") && group(attribute, "[").is_some() =>
                {
                    path_attribute |= names_path(attribute);
                    tail
                }
                [hash, attribute, tail @ ..]
                    if (is(hash, "#") || is(hash, "#!")) && group(attribute, "[").is_some() =>
                {
                    path_attribute |= names_path(attribute);
                    tail
                }
                _ => break,
            };
        }
        rest = match rest {
            [visibility, scope, tail @ ..]
                if is(visibility, "pub") && group(scope, "(").is_some() =>
            {
                if holds_file_module(scope) {
                    return None;
                }
                tail
            }
            [visibility, tail @ ..] if is(visibility, "pub") => tail,
            _ => rest,
        };
        match rest {
            [] => return None,
            [
                keyword,
                Tok::Leaf {
                    text: name,
                    identifier: true,
                    ..
                },
                end,
                tail @ ..,
            ] if is(keyword, "mod") => {
                if path_attribute {
                    return None;
                }
                if is(end, ";") {
                    refs.push(ModRef::Conventional {
                        inline: inline.to_vec(),
                        name: unraw(name).to_owned(),
                    });
                } else {
                    let body = group(end, "{")?;
                    let nested: Vec<String> = inline
                        .iter()
                        .cloned()
                        .chain([unraw(name).to_owned()])
                        .collect();
                    if nested.join("/").len() + 1 > super::MAX_CFG_IF_INLINE_BYTES {
                        return None;
                    }
                    items(body, &nested, refs)?;
                }
                return Some(tail);
            }
            [keyword, ..] if is(keyword, "mod") => return None,
            _ => {}
        }
        let path = rest
            .iter()
            .take_while(|token| {
                matches!(
                    token,
                    Tok::Leaf {
                        identifier: true,
                        ..
                    }
                ) || is(token, "::")
            })
            .count();
        if path > 0 && rest.get(path).is_some_and(|bang| is(bang, "!")) {
            let name: String = rest[..path]
                .iter()
                .map(|token| match token {
                    Tok::Leaf { text, .. } => text.as_str(),
                    Tok::Group { .. } => "",
                })
                .collect();
            let after = &rest[path + 1..];
            let after = match after {
                [
                    Tok::Leaf {
                        identifier: true, ..
                    },
                    tail @ ..,
                ] if name == "macro_rules" => tail,
                _ if name == "macro_rules" => return None,
                _ => after,
            };
            let [arguments @ Tok::Group { open, inner, .. }, tail @ ..] = after else {
                return None;
            };
            if CFG_IF_PATHS.contains(&name.as_str()) {
                conditional(inner, inline, refs)?;
            } else if holds_file_module(arguments) {
                return None;
            }
            return match tail {
                [semicolon, tail @ ..] if is(semicolon, ";") => Some(tail),
                _ if open == "{" => Some(tail),
                _ => None,
            };
        }
        // The item's keyword after its qualifiers decides what ends it.
        let qualifiers = |tokens: &'t [Tok]| -> (&'t [Tok], bool) {
            let mut rest = tokens;
            let mut external = false;
            loop {
                rest = match rest {
                    [extern_, Tok::Leaf { literal: true, .. }, tail @ ..]
                        if is(extern_, "extern") =>
                    {
                        external = true;
                        tail
                    }
                    [extern_, tail @ ..] if is(extern_, "extern") => {
                        external = true;
                        tail
                    }
                    [qualifier, tail @ ..]
                        if ["const", "async", "unsafe", "auto"]
                            .iter()
                            .any(|q| is(qualifier, q)) =>
                    {
                        tail
                    }
                    _ => return (rest, external),
                };
            }
        };
        let ends_at_semicolon_only = match rest {
            [use_, ..] if ["use", "type", "static"].iter().any(|k| is(use_, k)) => true,
            [extern_, crate_, ..] if is(extern_, "extern") && is(crate_, "crate") => true,
            [const_, next, ..] if is(const_, "const") => !["fn", "unsafe", "async", "extern"]
                .iter()
                .any(|k| is(next, k)),
            [const_] if is(const_, "const") => true,
            _ => false,
        };
        let (semicolon, body) = if ends_at_semicolon_only {
            (true, false)
        } else {
            let (after, external) = qualifiers(rest);
            match after.first() {
                Some(keyword) if ["fn", "struct", "union"].iter().any(|k| is(keyword, k)) => {
                    (true, true)
                }
                Some(keyword) if ["impl", "trait", "enum"].iter().any(|k| is(keyword, k)) => {
                    (false, true)
                }
                first if external && is_group(first, "{") => (false, true),
                _ => return None,
            }
        };
        let tail = &rest[1..];
        let end = tail.iter().position(|token| match token {
            Tok::Group { open, .. } => body && open == "{",
            Tok::Leaf { .. } => semicolon && is(token, ";"),
        })?;
        for token in &tail[..=end] {
            match token {
                Tok::Group { .. } if holds_file_module(token) => return None,
                Tok::Leaf { .. } if token_is_stray(token, end, tail) => return None,
                _ => {}
            }
        }
        Some(&tail[end + 1..])
    }

    /// A `;` or `mod` leaf before the item's end: the item has no end this reader proves.
    fn token_is_stray(token: &Tok, end: usize, tail: &[Tok]) -> bool {
        !std::ptr::eq(token, &tail[end]) && (is(token, ";") || is(token, "mod"))
    }

    fn names_path(token: &Tok) -> bool {
        match token {
            Tok::Leaf {
                text, identifier, ..
            } => *identifier && text == "path",
            Tok::Group { inner, .. } => inner.iter().any(names_path),
        }
    }

    /// `mod <name> ;` among a group's leaves, delimiters included and literals aside.
    fn holds_file_module(token: &Tok) -> bool {
        fn leaves<'t>(token: &'t Tok, out: &mut Vec<&'t str>) {
            match token {
                Tok::Leaf { literal: true, .. } => {}
                Tok::Leaf { text, .. } => out.push(text),
                Tok::Group { open, close, inner } => {
                    out.push(open);
                    inner.iter().for_each(|token| leaves(token, out));
                    out.push(close);
                }
            }
        }
        let mut out = Vec::new();
        leaves(token, &mut out);
        out.windows(3)
            .any(|w| w[0] == "mod" && w[2] == ";" && w[1] != ";")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn targets(manifests: &[(&str, &str)], files: &[(&str, &str)]) -> CargoTargets {
        let config: Vec<Value> = manifests
            .iter()
            .map(|(path, text)| {
                json!({"path": path, "type": "present", "bytes": hex::encode(text), "byteLength": text.len()})
            })
            .chain([json!({"path": "package.json", "type": "present", "bytes": "7b7d"})])
            .collect();
        let build = |oracle: bool| {
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for (path, source) in files {
                if oracle {
                    builder.add_document_oracle(path, source.as_bytes());
                } else {
                    builder.add_document(path, source.as_bytes());
                }
            }
            builder
        };
        let expected = build(true).finish_oracle();
        let actual = build(false).finish();
        assert_eq!(
            actual.owners, expected.owners,
            "Cargo continuation matches original finish"
        );
        actual
    }

    fn of(targets: &CargoTargets, path: &str) -> Option<(String, String)> {
        targets
            .target_of(path)
            .map(|t| (t.kind.clone(), t.root.clone()))
    }

    fn owned(kind: &str, root: &str) -> Option<(String, String)> {
        Some((kind.to_owned(), root.to_owned()))
    }

    #[test]
    fn cargo_finish_yields_per_vertex_and_module_edge() {
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let build = || {
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            builder.add_document("src/lib.rs", b"mod a; mod b;");
            builder.add_document("src/a.rs", b"");
            builder.add_document("src/b.rs", b"");
            builder
        };
        let expected = build().finish_oracle();
        let mut cursor = build().into_continuation();
        let mut vertex_units = 0;
        let mut edge_units = 0;
        let mut result = None;
        for _ in 0..200 {
            let before = cursor.seen.len();
            let edge = cursor.edge.is_some();
            if let Some(targets) = cursor.advance() {
                result = Some(targets);
                break;
            }
            if cursor.seen.len() > before {
                assert_eq!(cursor.seen.len() - before, 1);
                vertex_units += 1;
            }
            if edge {
                edge_units += 1;
            }
        }
        assert_eq!(
            result.expect("small graph finishes").owners,
            expected.owners
        );
        assert_eq!(vertex_units, 3);
        assert!(edge_units >= 2);
    }

    const PACKAGE: &str = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";

    /// #1614: the module tree of a file whose modules are declared in a module-level
    /// `cfg_if!`, with a test target beside it so a poisoned package shows.
    fn cfg_if_targets(lib: &str, files: &[&str]) -> CargoTargets {
        let mut all = vec![("src/lib.rs", lib), ("tests/t.rs", "")];
        all.extend(files.iter().map(|path| (*path, "")));
        targets(&[("Cargo.toml", PACKAGE)], &all)
    }

    /// #1614: a module declared in any branch of a module-level `cfg_if!` is a module of the
    /// file, in each accepted spelling and position.
    #[test]
    fn a_module_in_each_cfg_if_branch_gets_the_file_target() {
        let lib = "cfg_if::cfg_if! {
    if #[cfg(unix)] {
        pub mod unix;
    } else if #[cfg(windows)] {
        #[cfg(windows)] pub(crate) mod r#windows;
    } else {
        /// Doc comment.
        #[allow(dead_code)]
        mod fallback;
        mod inline { mod nested; }
        fn f() {}
    }
}
cfg_if!(if #[cfg(all(unix, feature = \"x\"))] { mod paren; });
::cfg_if::cfg_if! { if #[cfg(unix)] { mod rooted; } }
mod sys { cfg_if! { if #[cfg(unix)] { mod imp; } else { mod imp; } } }
";
        let files = [
            "src/unix.rs",
            "src/windows.rs",
            "src/fallback.rs",
            "src/inline/nested.rs",
            "src/paren.rs",
            "src/rooted.rs",
            "src/sys/imp.rs",
        ];
        let found = cfg_if_targets(lib, &files);
        for path in ["src/lib.rs"].iter().chain(&files) {
            assert_eq!(of(&found, path), owned("lib", "src/lib.rs"), "{path}");
        }
        assert_eq!(of(&found, "tests/t.rs"), owned("test", "tests/t.rs"));
        // boa's shape (#1610): `mod.rs` declares its platform modules in `cfg_if!`.
        let found = targets(
            &[("Cargo.toml", PACKAGE)],
            &[
                ("src/lib.rs", "mod sys;"),
                (
                    "src/sys/mod.rs",
                    "cfg_if::cfg_if! {\n    if #[cfg(feature = \"js\")] {\n        mod js;\n        pub(crate) use self::js::*;\n    } else {\n        mod fallback;\n        pub(crate) use self::fallback::*;\n    }\n}\n",
                ),
                ("src/sys/js.rs", ""),
                ("src/sys/fallback.rs", ""),
            ],
        );
        for path in ["src/sys/mod.rs", "src/sys/js.rs", "src/sys/fallback.rs"] {
            assert_eq!(of(&found, path), owned("lib", "src/lib.rs"), "{path}");
        }
        // A `cfg_if!` that declares no module, or none of whose modules exist, changes nothing.
        let found = cfg_if_targets("cfg_if! { if #[cfg(unix)] { fn f() {} } }", &[]);
        assert_eq!(of(&found, "src/lib.rs"), owned("lib", "src/lib.rs"));
        let found = cfg_if_targets("cfg_if! { if #[cfg(unix)] { mod gone; } }", &[]);
        assert_eq!(
            of(&found, "src/lib.rs"),
            None,
            "a declared module not captured"
        );
    }

    /// #1614: any `cfg_if!` this reader doesn't follow exactly stays the conservative limit:
    /// when it declares a module, its package has no target. One that declares none still
    /// changes nothing, as before.
    #[test]
    fn a_malformed_cfg_if_leaves_the_package_untargeted() {
        for lib in [
            "cfg_if! { if #[cfg(unix)] { mod a; } else }",
            "cfg_if! { if #[cfg(unix)] { mod a; } else { mod a; } else { mod a; } }",
            "cfg_if! { if #[cfg(unix)] { mod a; } if #[cfg(windows)] { mod a; } }",
            "cfg_if! { if #[cfg()] { mod a; } }",
            "cfg_if! { if #[cfg_attr(unix)] { mod a; } }",
            "cfg_if! { if #[cfg(unix)] #[cfg(unix)] { mod a; } }",
            "cfg_if! { #[cfg(unix)] { mod a; } }",
            "cfg_if! { if #[cfg(unix)] ( mod a; ) }",
            "cfg_if! { if #[cfg(unix)] { mod self; } }",
            "cfg_if! { if #[cfg(unix)] { #[path = \"a.rs\"] mod a; } }",
            "cfg_if! { if #[cfg(unix)] { #[path = \"x\"] pub mod a { } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { #[cfg_attr(unix, path = \"a.rs\")] pub(crate) mod a; } }",
            "cfg_if! { if #[cfg(unix)] { fn f() { mod a; } } }",
            "cfg_if! { if #[cfg(unix)] { other! { mod a; } } }",
            "cfg_if! { if #[cfg(unix)] { macro_rules! m { () => { mod a; } } } }",
            "cfg_if! { if #[cfg(unix)] { mod a; }",
            "fn f() { cfg_if! { if #[cfg(unix)] { mod a; } } }",
            "foo::cfg_if! { if #[cfg(unix)] { mod a; } }",
            "cfg_if::cfg_if::cfg_if! { if #[cfg(unix)] { mod a; } }",
            "#[path = \"x\"] mod m { cfg_if! { if #[cfg(unix)] { mod a; } } }",
            // A branch must be Rust items: anything else isn't the cfg-if form (#1632 review).
            "cfg_if! { if #[cfg(unix)] { let x = 0; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { x; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { ; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { { } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { impl X; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { use x mod a; } }",
            "cfg_if! { if #[cfg(unix)] { other!(x) mod a; } }",
            "cfg_if! { if #[cfg(unix)] { mod a; #[cfg(x)] } }",
            "cfg_if! { if #[cfg(unix)] { pub mod a; pub } }",
            "cfg_if! { if #[cfg(unix)] { unsafe mod a; } }",
        ] {
            let found = cfg_if_targets(lib, &["src/a.rs", "src/m/a.rs", "src/x/a.rs"]);
            assert_eq!(of(&found, "src/lib.rs"), None, "{lib}");
            assert_eq!(of(&found, "src/a.rs"), None, "{lib}");
            assert_eq!(of(&found, "tests/t.rs"), None, "{lib}");
        }
        for lib in [
            "cfg_if! { if #[cfg(unix)] { fn f() {} } else }",
            "cfg_if! { if #[cfg(unix)] { #[path = \"a.rs\"] fn f() {} } }",
        ] {
            let found = cfg_if_targets(lib, &[]);
            assert_eq!(
                of(&found, "src/lib.rs"),
                owned("lib", "src/lib.rs"),
                "{lib}"
            );
        }
    }

    /// #1614 review: a branch is read item by item, so every kind of item may stand before a
    /// module and the module is still followed.
    #[test]
    fn a_module_after_any_kind_of_item_in_a_branch_is_followed() {
        let lib = "cfg_if::cfg_if! {
    if #[cfg(unix)] {
        extern crate alloc;
        use std::fmt::{self, Debug};
        pub(crate) use self::a::*;
        const N: usize = { 3 };
        const fn f() -> [u8; 2] { [0; 2] }
        static S: &str = \"mod x;\";
        type T = u8;
        struct Unit;
        struct Tuple(u8);
        pub struct Named<T> where T: Debug { field: T }
        union U { a: u8 }
        enum E { A, B = 2 }
        unsafe impl Send for Unit {}
        impl<T> Named<T> { fn g(&self) {} }
        pub trait Tr { fn h(); }
        auto trait Marker {}
        extern \"C\" { fn c(); }
        unsafe extern \"C\" fn d() {}
        async fn e() {}
        macro_rules! m { () => {}; }
        m!();
        thread_local! { static X: u8 = 0; }
        mod a;
        mod inner { #![allow(dead_code)] mod b; }
    }
}
";
        let found = cfg_if_targets(lib, &["src/a.rs", "src/inner/b.rs"]);
        for path in ["src/lib.rs", "src/a.rs", "src/inner/b.rs"] {
            assert_eq!(of(&found, path), owned("lib", "src/lib.rs"), "{path}");
        }
        assert_eq!(of(&found, "tests/t.rs"), owned("test", "tests/t.rs"));
    }

    /// #1614: a `cfg_if!` nested in a branch, or in an inline module of one, is read the same
    /// way; a malformed nested one leaves the package to the limit.
    #[test]
    fn a_nested_cfg_if_is_followed_or_cut_conservatively() {
        let lib = "cfg_if::cfg_if! {
    if #[cfg(unix)] {
        cfg_if::cfg_if! {
            if #[cfg(target_os = \"linux\")] { mod linux; } else { mod other_unix; }
        }
        mod platform {
            cfg_if! { if #[cfg(unix)] { mod inner; } }
        }
    } else {
        cfg_if! { if #[cfg(windows)] { cfg_if! { if #[cfg(test)] { mod deep; } } } }
    }
}
";
        let files = [
            "src/linux.rs",
            "src/other_unix.rs",
            "src/platform/inner.rs",
            "src/deep.rs",
        ];
        let found = cfg_if_targets(lib, &files);
        for path in files {
            assert_eq!(of(&found, path), owned("lib", "src/lib.rs"), "{path}");
        }
        let malformed = "cfg_if! { if #[cfg(unix)] { mod linux; cfg_if! { if { mod deep; } } } }";
        let found = cfg_if_targets(malformed, &files);
        assert_eq!(of(&found, "src/linux.rs"), None);
        assert_eq!(of(&found, "tests/t.rs"), None);
    }

    /// #1614: the `cfg_if!` reader visits each node of the invocation a bounded number of
    /// times, so a document's read stays linear in its parse however deep or wide it nests,
    /// and the Cargo continuation still takes one module per advance.
    #[test]
    fn the_cfg_if_reader_work_is_linear_in_the_parse() {
        let work = |source: &str| {
            CFG_IF_WORK.with(|work| work.set(0));
            let modules = module_refs(source.as_bytes(), cfg_if_refs).expect("parses");
            let used = CFG_IF_WORK.with(|work| work.get());
            let mut parser = crate::measured_parse::parser();
            parser
                .set_language(&tree_sitter_rust::LANGUAGE.into())
                .unwrap();
            let tree = parser.parse(source, None).unwrap();
            let mut nodes = 0;
            let mut pending = vec![tree.root_node()];
            while let Some(node) = pending.pop() {
                nodes += 1;
                let mut cursor = node.walk();
                pending.extend(node.children(&mut cursor));
            }
            (modules, used, nodes)
        };
        for n in [8, 64, 512] {
            let mut deep = String::new();
            for level in 0..n {
                deep.push_str(&format!("cfg_if! {{ if #[cfg(a)] {{ mod m{level}; "));
            }
            deep.push_str(&"} } ".repeat(n));
            let wide = format!(
                "cfg_if! {{ if #[cfg(a)] {{ mod m; }} {} else {{ #[a] #[b] pub(crate) mod z; }} }}",
                (0..n)
                    .map(|i| format!(
                        "else if #[cfg(b{i})] {{ #[cfg(x)] pub mod m{i}; fn f() {{ g(); }} }}"
                    ))
                    .collect::<String>()
            );
            for source in [deep, wide] {
                let (modules, used, nodes) = work(&source);
                assert!(!modules.uncertain);
                assert!(modules.refs.len() >= n, "{n}");
                assert!(used <= 3 * nodes, "{n}: {used} units over {nodes} nodes");
            }
        }
        // Inline modules nested in a branch: each pending group copies a path of at most
        // `MAX_CFG_IF_INLINE_BYTES`, and a deeper path is not followed (#1632 review).
        for (n, name) in [(8, "m"), (64, "m"), (512, "m"), (2, &*"m".repeat(200))] {
            let source = format!(
                "cfg_if! {{ if #[cfg(a)] {{ {}mod leaf; {} }} }}",
                format!("mod {name} {{ ").repeat(n),
                "} ".repeat(n)
            );
            let (modules, used, nodes) = work(&source);
            let followed = n * (name.len() + 1) <= MAX_CFG_IF_INLINE_BYTES;
            assert_eq!(!modules.uncertain, followed, "{n} x {}", name.len());
            assert_eq!(modules.refs.len(), usize::from(followed));
            assert!(
                used <= (3 + MAX_CFG_IF_INLINE_BYTES) * nodes,
                "{n}: {used} units over {nodes} nodes"
            );
        }
        // The continuation reaches each `cfg_if!` module in its own vertex unit.
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        builder.add_document(
            "src/lib.rs",
            b"cfg_if! { if #[cfg(unix)] { mod a; } else { mod b; } }",
        );
        builder.add_document("src/a.rs", b"");
        builder.add_document("src/b.rs", b"");
        let mut cursor = builder.into_continuation();
        let mut vertex_units = 0;
        let targets = loop {
            let before = cursor.seen.len();
            if let Some(targets) = cursor.advance() {
                break targets;
            }
            let added = cursor.seen.len().saturating_sub(before);
            assert!(added <= 1);
            vertex_units += added;
        };
        assert_eq!(vertex_units, 3);
        assert_eq!(of(&targets, "src/b.rs"), owned("lib", "src/lib.rs"));
    }

    /// #576 review: a crate root Trellis didn't read could still own a module, so a module the
    /// readable control shares between two targets never gets the other one as its owner.
    #[test]
    fn an_unread_crate_root_leaves_its_possible_modules_without_a_target() {
        use crate::skipped_source::{Skip, placeholder};
        let files = |lib: &str| {
            targets(
                &[("Cargo.toml", PACKAGE)],
                &[
                    ("src/lib.rs", lib),
                    ("src/main.rs", "mod shared; fn main() {}\n"),
                    ("src/shared.rs", "pub fn f() {}\n"),
                ],
            )
        };
        assert_eq!(of(&files("mod shared;\n"), "src/shared.rs"), None);
        for skip in [Skip::Oversized, Skip::NotUtf8] {
            let unread = files(&placeholder("rust", skip));
            assert_eq!(of(&unread, "src/shared.rs"), None, "{skip:?}");
        }
    }

    /// #576 re-review: `#[path]` reaches past a package, so directory poisoning isn't enough. An
    /// unread module could own any file of the workspace, in this package or another.
    #[test]
    fn an_unread_module_leaves_every_file_of_the_workspace_without_a_target() {
        use crate::skipped_source::{Skip, placeholder};
        let manifests = [
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"pkg\", \"other\"]\n",
            ),
            ("pkg/Cargo.toml", PACKAGE),
            ("other/Cargo.toml", PACKAGE),
        ];
        let common = "#[path = \"../../shared/common.rs\"] mod common;\n";
        let main = format!("{common}fn main() {{}}\n");
        let files = |lib: &str, orphan: &str| {
            targets(
                &manifests,
                &[
                    ("pkg/src/lib.rs", lib),
                    ("pkg/src/main.rs", &main),
                    ("pkg/src/orphan.rs", orphan),
                    ("shared/common.rs", "pub fn f() {}\n"),
                    ("other/src/lib.rs", "mod own;\n"),
                    ("other/src/own.rs", ""),
                ],
            )
        };
        let control = files(common, "");
        assert_eq!(of(&control, "shared/common.rs"), None);
        assert_eq!(
            of(&control, "other/src/own.rs"),
            owned("lib", "other/src/lib.rs")
        );
        for skip in [Skip::Oversized, Skip::NotUtf8] {
            let unread = placeholder("rust", skip);
            let skipped = files(&unread, "");
            assert_eq!(of(&skipped, "shared/common.rs"), None, "{skip:?}");
            assert_eq!(of(&skipped, "other/src/own.rs"), None, "{skip:?}");
            // A file no target reaches is compiled by nothing, so it owns nothing.
            let orphaned = files(common, &unread);
            assert_eq!(of(&orphaned, "shared/common.rs"), None, "{skip:?}");
            assert_eq!(
                of(&orphaned, "other/src/own.rs"),
                owned("lib", "other/src/lib.rs"),
                "{skip:?}"
            );
        }
    }

    #[test]
    fn an_unread_manifest_leaves_outside_targets_unknown() {
        let shared = "[package]\nname='a'\n[[bin]]\nname='shared'\npath='../b/src/lib.rs'\n";
        let files = [
            ("a/src/lib.rs", "pub fn a() {}\n"),
            ("b/src/lib.rs", "pub fn shared() {}\nfn main() {}\n"),
        ];
        let build = |a: &str| {
            targets(
                &[
                    ("Cargo.toml", "[workspace]\nmembers=['a','b']\n"),
                    ("a/Cargo.toml", a),
                    ("b/Cargo.toml", "[package]\nname='b'\n"),
                ],
                &files,
            )
        };
        assert_eq!(of(&build(shared), "b/src/lib.rs"), None);
        assert_eq!(
            of(&build("[package]\nname='a'\n"), "b/src/lib.rs"),
            owned("lib", "b/src/lib.rs")
        );
        let skipped = build(std::str::from_utf8(crate::skipped_config::PLACEHOLDER).unwrap());
        assert_eq!(of(&skipped, "a/src/lib.rs"), None);
        assert_eq!(of(&skipped, "b/src/lib.rs"), None);
    }

    #[test]
    fn a_captured_unread_manifest_leaves_outside_targets_unknown() {
        use std::sync::{Arc, atomic::AtomicBool};
        let root = tempfile::tempdir().unwrap();
        for package in ["a", "b"] {
            std::fs::create_dir_all(root.path().join(package).join("src")).unwrap();
            std::fs::write(
                root.path().join(package).join("src/lib.rs"),
                "pub fn f() {}\n",
            )
            .unwrap();
        }
        std::fs::write(
            root.path().join("Cargo.toml"),
            "[workspace]\nmembers=['a','b']\n",
        )
        .unwrap();
        std::fs::write(root.path().join("b/Cargo.toml"), "[package]\nname='b'\n").unwrap();
        let manifest = format!(
            "[package]\nname='a'\n[[bin]]\nname='shared'\npath='../b/src/lib.rs'\n# {}\n",
            "x".repeat(400)
        );
        std::fs::write(root.path().join("a/Cargo.toml"), manifest).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        for cap in [4096, 256] {
            let mut options = crate::model::IndexOptions::new(root.path().to_owned());
            options.max_config_bytes = cap;
            let capture = crate::capture::Capture::admit(&options, &cancel, &|_| {}).unwrap();
            let config = crate::native_evidence::captured_components(&capture, "")
                .unwrap()
                .1;
            let a = config
                .iter()
                .find(|entry| entry["path"] == "a/Cargo.toml")
                .unwrap();
            assert_eq!(
                a["bytes"] == hex::encode(crate::skipped_config::PLACEHOLDER),
                cap == 256
            );
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for file in &capture.files {
                if file.language == "rust" {
                    builder.add_document(&file.path, file.text.as_bytes());
                }
            }
            assert_eq!(of(&builder.finish(), "b/src/lib.rs"), None, "cap={cap}");
        }
    }

    #[test]
    fn conventional_layout_assigns_each_target_its_module_tree() {
        let targets = targets(
            &[("Cargo.toml", PACKAGE)],
            &[
                ("src/lib.rs", "pub mod util;\nmod inner { mod deep; }"),
                ("src/util.rs", "mod helper;"),
                ("src/util/helper.rs", ""),
                ("src/inner/deep.rs", ""),
                ("src/main.rs", "mod cli;\nfn main() {}"),
                ("src/cli/mod.rs", "mod args;"),
                ("src/cli/args.rs", ""),
                ("src/bin/tool.rs", "fn main() {}"),
                ("src/bin/multi/main.rs", "mod part;"),
                ("src/bin/multi/part.rs", ""),
                ("build.rs", "fn main() {}"),
                ("examples/demo.rs", "fn main() {}"),
                ("tests/it.rs", "mod common;\nfn main() {}"),
                ("tests/other.rs", "mod common;"),
                ("tests/common/mod.rs", ""),
                ("benches/b.rs", ""),
                ("src/orphan.rs", ""),
            ],
        );
        assert_eq!(of(&targets, "src/lib.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "src/util.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(
            of(&targets, "src/util/helper.rs"),
            owned("lib", "src/lib.rs")
        );
        assert_eq!(
            of(&targets, "src/inner/deep.rs"),
            owned("lib", "src/lib.rs")
        );
        assert_eq!(of(&targets, "src/main.rs"), owned("bin", "src/main.rs"));
        assert_eq!(of(&targets, "src/cli/mod.rs"), owned("bin", "src/main.rs"));
        assert_eq!(of(&targets, "src/cli/args.rs"), owned("bin", "src/main.rs"));
        assert_eq!(
            of(&targets, "src/bin/tool.rs"),
            owned("bin", "src/bin/tool.rs")
        );
        assert_eq!(
            of(&targets, "src/bin/multi/part.rs"),
            owned("bin", "src/bin/multi/main.rs")
        );
        assert_eq!(of(&targets, "build.rs"), owned("build", "build.rs"));
        assert_eq!(
            of(&targets, "examples/demo.rs"),
            owned("example", "examples/demo.rs")
        );
        assert_eq!(of(&targets, "tests/it.rs"), owned("test", "tests/it.rs"));
        assert_eq!(of(&targets, "benches/b.rs"), owned("bench", "benches/b.rs"));
        // Shared by two test crates, or reached by none: no target.
        assert_eq!(of(&targets, "tests/common/mod.rs"), None);
        assert_eq!(of(&targets, "src/orphan.rs"), None);
    }

    #[test]
    fn path_attributes_includes_and_explicit_targets_follow_cargo_and_rustc() {
        let manifest = format!(
            "{PACKAGE}build = \"tools/gen.rs\"\nautoexamples = false\n[lib]\npath = \"lib/root.rs\"\n\
             [[bin]]\nname = \"named\"\npath = \"cli/entry.rs\"\n[[test]]\nname = \"suite\"\n"
        );
        let targets = targets(
            &[("Cargo.toml", &manifest)],
            &[
                (
                    "lib/root.rs",
                    "#[path = \"../shared/x.rs\"]\nmod x;\nmod plain;\ninclude!(\"uncaptured.rs\");",
                ),
                ("lib/plain.rs", ""),
                ("shared/x.rs", "mod y;"),
                ("shared/y.rs", ""),
                ("cli/entry.rs", "include!(\"generated.rs\");"),
                ("cli/generated.rs", ""),
                ("tools/gen.rs", ""),
                ("build.rs", ""),
                ("examples/skipped.rs", ""),
                ("tests/suite.rs", "#[path = \"../shared/x.rs\"] mod x;"),
                ("tests/auto.rs", ""),
            ],
        );
        assert_eq!(of(&targets, "lib/plain.rs"), owned("lib", "lib/root.rs"));
        // `#[path]` files own their directory; shared with the test crate, so no target.
        assert_eq!(of(&targets, "shared/x.rs"), None);
        assert_eq!(of(&targets, "shared/y.rs"), None);
        assert_eq!(
            of(&targets, "cli/generated.rs"),
            owned("bin", "cli/entry.rs")
        );
        assert_eq!(of(&targets, "tools/gen.rs"), owned("build", "tools/gen.rs"));
        assert_eq!(of(&targets, "build.rs"), None);
        assert_eq!(of(&targets, "examples/skipped.rs"), None);
        assert_eq!(
            of(&targets, "tests/suite.rs"),
            owned("test", "tests/suite.rs")
        );
        assert_eq!(
            of(&targets, "tests/auto.rs"),
            owned("test", "tests/auto.rs")
        );
    }

    #[test]
    fn constructs_that_cannot_be_followed_exactly_leave_the_package_untargeted() {
        for lib in [
            "#[cfg_attr(unix, path = \"a.rs\")] mod a;",
            "#[path = \"a\\x2ers\"] mod a;",
            "#[path = \"x\"] mod a { mod b; }",
            "fn f() { #[path = \"a.rs\"] mod a; }",
            "mod both;",
            "mod missing;",
            // Other macros stay the limit (#1614 follows only `cfg_if!`).
            "other! { mod a; }",
            "cfg_if::other! { if #[cfg(unix)] { mod a; } }",
        ] {
            let found = targets(
                &[("Cargo.toml", PACKAGE)],
                &[
                    ("src/lib.rs", lib),
                    ("src/a.rs", ""),
                    ("src/both.rs", ""),
                    ("src/both/mod.rs", ""),
                    ("tests/t.rs", ""),
                ],
            );
            assert_eq!(of(&found, "src/lib.rs"), None, "{lib}");
            assert_eq!(of(&found, "tests/t.rs"), None, "{lib}");
        }
        // An unreadable manifest, or a target kind given as a non-array, owns nothing.
        for manifest in ["[package", &format!("bin = 1\n{PACKAGE}")] {
            let unread = targets(
                &[("Cargo.toml", manifest)],
                &[("src/lib.rs", ""), ("tests/t.rs", "")],
            );
            assert_eq!(of(&unread, "src/lib.rs"), None);
        }
        // Two targets sharing a root are no single namespace.
        let manifest = format!("{PACKAGE}[[bin]]\nname = \"x\"\npath = \"src/lib.rs\"\n");
        let shared = targets(&[("Cargo.toml", &manifest)], &[("src/lib.rs", "")]);
        assert_eq!(of(&shared, "src/lib.rs"), None);
        // So are two targets of one kind: two `[[bin]]` on src/main.rs, and their modules.
        let manifest = format!(
            "{PACKAGE}[[bin]]\nname = \"a\"\npath = \"src/main.rs\"\n\
             [[bin]]\nname = \"b\"\npath = \"src/main.rs\"\n"
        );
        let shared = targets(
            &[("Cargo.toml", &manifest)],
            &[
                ("src/main.rs", "mod cli;"),
                ("src/cli.rs", ""),
                ("src/lib.rs", ""),
            ],
        );
        assert_eq!(of(&shared, "src/main.rs"), None);
        assert_eq!(of(&shared, "src/cli.rs"), None);
        assert_eq!(of(&shared, "src/lib.rs"), owned("lib", "src/lib.rs"));
        // Edition 2015 (the default) turns discovery off beside explicit targets, unless asked.
        let manifest = "[package]\nname = \"old\"\n[[test]]\nname = \"a\"\n";
        let old = targets(
            &[("Cargo.toml", manifest)],
            &[("tests/a.rs", ""), ("tests/b.rs", "")],
        );
        assert_eq!(of(&old, "tests/a.rs"), owned("test", "tests/a.rs"));
        assert_eq!(of(&old, "tests/b.rs"), None);
        // `autolib = false`: src/lib.rs is no target; an empty explicit list still counts.
        let manifest = "[package]\nname = \"x\"\nautolib = false\n";
        let no_lib = targets(
            &[("Cargo.toml", manifest)],
            &[("src/lib.rs", ""), ("tests/a.rs", "")],
        );
        assert_eq!(of(&no_lib, "src/lib.rs"), None);
        assert_eq!(of(&no_lib, "tests/a.rs"), owned("test", "tests/a.rs"));
        let manifest = "test = []\n[package]\nname = \"x\"\n";
        let none = targets(&[("Cargo.toml", manifest)], &[("tests/a.rs", "")]);
        assert_eq!(of(&none, "tests/a.rs"), None);
    }

    #[test]
    fn nested_packages_have_their_own_targets_and_virtual_manifests_none() {
        let targets = targets(
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n"),
                ("crates/a/Cargo.toml", PACKAGE),
            ],
            &[
                ("crates/a/src/lib.rs", "mod m;"),
                ("crates/a/src/m.rs", ""),
                ("crates/a/tests/t.rs", ""),
                ("src/lib.rs", ""),
            ],
        );
        assert_eq!(
            of(&targets, "crates/a/src/m.rs"),
            owned("lib", "crates/a/src/lib.rs")
        );
        assert_eq!(
            of(&targets, "crates/a/tests/t.rs"),
            owned("test", "crates/a/tests/t.rs")
        );
        assert_eq!(of(&targets, "src/lib.rs"), None);
    }

    /// #1610: rustc looks `mod r#name;` up as `name.rs`, so a raw identifier keeps the target.
    #[test]
    fn a_raw_identifier_module_is_found_without_its_prefix() {
        let targets = targets(
            &[("Cargo.toml", PACKAGE)],
            &[
                ("src/lib.rs", "mod r#await;\nmod r#if { mod r#try; }\n"),
                ("src/await.rs", ""),
                ("src/if/try.rs", ""),
                ("tests/t.rs", ""),
            ],
        );
        assert_eq!(of(&targets, "src/lib.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "src/await.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "src/if/try.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "tests/t.rs"), owned("test", "tests/t.rs"));
    }

    /// #1610: `edition.workspace = true` takes the workspace's edition, so an explicit
    /// `[[bench]]` keeps auto-discovered benches from edition 2018 on and stops them on 2015.
    /// A package naming its workspace by path, or a workspace without an edition, stays
    /// unknown, so the package has no targets.
    #[test]
    fn an_inherited_edition_is_read_from_the_workspace() {
        let member = "[package]\nname = \"a\"\nedition.workspace = true\n\
                      [[bench]]\nname = \"full\"\nharness = false\n";
        let files = [
            ("crates/a/src/lib.rs", ""),
            ("crates/a/benches/full.rs", ""),
            ("crates/a/benches/auto.rs", ""),
            ("crates/a/tests/t.rs", ""),
        ];
        for (edition, auto) in [
            ("2024", owned("bench", "crates/a/benches/auto.rs")),
            ("2015", None),
        ] {
            let root = format!(
                "[workspace]\nmembers = [\"crates/a\"]\n[workspace.package]\nedition = \"{edition}\"\n"
            );
            let targets = targets(
                &[("Cargo.toml", &root), ("crates/a/Cargo.toml", member)],
                &files,
            );
            assert_eq!(
                of(&targets, "crates/a/src/lib.rs"),
                owned("lib", "crates/a/src/lib.rs")
            );
            assert_eq!(
                of(&targets, "crates/a/benches/full.rs"),
                owned("bench", "crates/a/benches/full.rs")
            );
            assert_eq!(of(&targets, "crates/a/benches/auto.rs"), auto);
            assert_eq!(
                of(&targets, "crates/a/tests/t.rs"),
                owned("test", "crates/a/tests/t.rs")
            );
        }
        let by_path = member.replace(
            "edition.workspace",
            "workspace = \"../..\"\nedition.workspace",
        );
        for (root, member) in [
            ("[workspace]\nmembers = [\"crates/a\"]\n", member.to_owned()),
            (
                "[workspace]\nmembers = [\"crates/a\"]\n[workspace.package]\nedition = \"2024\"\n",
                by_path,
            ),
        ] {
            let targets = targets(
                &[("Cargo.toml", root), ("crates/a/Cargo.toml", &member)],
                &files,
            );
            assert_eq!(of(&targets, "crates/a/src/lib.rs"), None);
        }
    }

    /// #1610, the shape that left boa's `crate/` keys shared: a workspace member inheriting
    /// its edition, with an explicit `[[bench]]` and a raw-identifier module, gets a target
    /// for its library, module, integration test and bench, each with its own crate root.
    #[test]
    fn a_bench_package_with_an_inherited_edition_and_a_raw_module_gets_its_targets() {
        let root = "[workspace]\nmembers = [\"core/engine\"]\n\
                    [workspace.package]\nedition = \"2024\"\nversion = \"1.0.0-dev\"\n";
        let engine = "[package]\nname = \"engine\"\nversion.workspace = true\n\
                      edition.workspace = true\n[[bench]]\nname = \"full\"\nharness = false\n";
        let targets = targets(
            &[("Cargo.toml", root), ("core/engine/Cargo.toml", engine)],
            &[
                ("core/engine/src/lib.rs", "pub mod r#await;\n"),
                ("core/engine/src/await.rs", "pub fn f() {}\n"),
                ("core/engine/tests/module.rs", "#[test]\nfn t() {}\n"),
                ("core/engine/benches/full.rs", "fn main() {}\n"),
            ],
        );
        let lib = owned("lib", "core/engine/src/lib.rs");
        assert_eq!(of(&targets, "core/engine/src/lib.rs"), lib);
        assert_eq!(of(&targets, "core/engine/src/await.rs"), lib);
        assert_eq!(
            of(&targets, "core/engine/tests/module.rs"),
            owned("test", "core/engine/tests/module.rs")
        );
        assert_eq!(
            of(&targets, "core/engine/benches/full.rs"),
            owned("bench", "core/engine/benches/full.rs")
        );
        let target = targets.target_of("core/engine/src/lib.rs").unwrap();
        assert_eq!(
            (target.package.as_str(), target.version.as_deref()),
            ("engine", None)
        );
    }

    /// #1610 review: Cargo's workspace root is the nearest `[workspace]` that doesn't exclude
    /// the package, not the nearest `[workspace]`. A nearer workspace excluding the member
    /// leaves the outer 2015 workspace as its root, so `[[bench]] full` stops bench discovery
    /// and `benches/auto.rs` is no bench. A nearer workspace listing it (even while excluding
    /// it, as an explicit member wins) is the root, with 2024. A root that doesn't list the
    /// member proves nothing.
    #[test]
    fn an_inherited_edition_comes_from_the_workspace_cargo_selects() {
        let member = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition.workspace = true\n\
                      [[bench]]\nname = \"full\"\n";
        let files = [
            ("nested/a/src/lib.rs", ""),
            ("nested/a/benches/full.rs", ""),
            ("nested/a/benches/auto.rs", ""),
        ];
        let outer =
            "[workspace]\nmembers = [\"nested/a\"]\n[workspace.package]\nedition = \"2015\"\n";
        for (root, nested, lib, auto) in [
            (
                outer,
                "[workspace]\nexclude = [\"a\"]\n[workspace.package]\nedition = \"2024\"\n",
                owned("lib", "nested/a/src/lib.rs"),
                None,
            ),
            (
                "[workspace]\nexclude = [\"nested/a\"]\n",
                "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nedition = \"2024\"\n",
                owned("lib", "nested/a/src/lib.rs"),
                owned("bench", "nested/a/benches/auto.rs"),
            ),
            (
                outer,
                "[workspace]\nmembers = [\"a\"]\nexclude = [\"a\"]\n\
                 [workspace.package]\nedition = \"2024\"\n",
                owned("lib", "nested/a/src/lib.rs"),
                owned("bench", "nested/a/benches/auto.rs"),
            ),
            (
                outer,
                "[workspace]\nmembers = [\"b\"]\n[workspace.package]\nedition = \"2024\"\n",
                None,
                None,
            ),
            (
                "[workspace]\nmembers = [\"nested/*\"]\n[workspace.package]\nedition = \"2015\"\n",
                "[workspace]\nexclude = [\"a\"]\n[workspace.package]\nedition = \"2024\"\n",
                owned("lib", "nested/a/src/lib.rs"),
                None,
            ),
        ] {
            let targets = targets(
                &[
                    ("Cargo.toml", root),
                    ("nested/Cargo.toml", nested),
                    ("nested/a/Cargo.toml", member),
                ],
                &files,
            );
            assert_eq!(of(&targets, "nested/a/src/lib.rs"), lib, "{root}{nested}");
            assert_eq!(
                of(&targets, "nested/a/benches/auto.rs"),
                auto,
                "{root}{nested}"
            );
        }
    }

    /// #1610 review: an edition Cargo doesn't accept, stated or inherited, is unknown, so a
    /// package whose discovery depends on it has no targets.
    #[test]
    fn an_unsupported_edition_stays_unknown() {
        let files = [
            ("crates/a/src/lib.rs", ""),
            ("crates/a/benches/full.rs", ""),
        ];
        let bench = "[[bench]]\nname = \"full\"\n";
        for (root, edition) in [
            (
                "[workspace]\nmembers = [\"crates/a\"]\n[workspace.package]\nedition = \"not-an-edition\"\n",
                "edition.workspace = true",
            ),
            (
                "[workspace]\nmembers = [\"crates/a\"]\n",
                "edition = \"not-an-edition\"",
            ),
        ] {
            let member = format!("[package]\nname = \"a\"\n{edition}\n{bench}");
            let targets = targets(
                &[("Cargo.toml", root), ("crates/a/Cargo.toml", &member)],
                &files,
            );
            assert_eq!(of(&targets, "crates/a/src/lib.rs"), None, "{edition}");
        }
    }

    /// #1610 review: only an inherited edition searches for its workspace. A literal edition
    /// takes no search unit, however deep the package; an inherited one takes one unit per
    /// directory up to its root.
    #[test]
    fn only_an_inherited_edition_searches_for_its_workspace() {
        let steps = |edition: &str| {
            let root =
                "[workspace]\nmembers = [\"a/b/c/d\"]\n[workspace.package]\nedition = \"2024\"\n";
            let member =
                format!("[package]\nname = \"d\"\n{edition}\n[[bench]]\nname = \"full\"\n");
            let config: Vec<Value> = [("Cargo.toml", root), ("a/b/c/d/Cargo.toml", &member)]
                .iter()
                .map(|(path, text)| json!({"path": path, "type": "present", "bytes": hex::encode(text)}))
                .collect();
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for path in [
                "a/b/c/d/src/lib.rs",
                "a/b/c/d/benches/full.rs",
                "a/b/c/d/benches/auto.rs",
            ] {
                builder.add_document(path, b"");
            }
            let mut continuation = builder.into_continuation();
            let targets = loop {
                if let Some(targets) = continuation.advance() {
                    break targets;
                }
            };
            (
                continuation.workspace_steps,
                of(&targets, "a/b/c/d/benches/auto.rs"),
            )
        };
        let auto = owned("bench", "a/b/c/d/benches/auto.rs");
        assert_eq!(steps("edition = \"2024\""), (0, auto.clone()));
        // a/b/c/d, a/b/c, a/b, a, then the root.
        assert_eq!(steps("edition.workspace = true"), (5, auto));
    }

    /// #1610 re-review: a selected root that states no edition ends the search. Cargo picks the
    /// nearer workspace, which lists `a`, and rejects the missing edition; the outer 2024
    /// workspace never applies, so the member has no targets (the oracle agrees).
    #[test]
    fn a_selected_root_without_an_edition_proves_none() {
        let member = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition.workspace = true\n\
                      [[bench]]\nname = \"full\"\n";
        let targets = targets(
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers = [\"nested/a\"]\n[workspace.package]\nedition = \"2024\"\n",
                ),
                ("nested/Cargo.toml", "[workspace]\nmembers = [\"a\"]\n"),
                ("nested/a/Cargo.toml", member),
            ],
            &[
                ("nested/a/src/lib.rs", ""),
                ("nested/a/benches/full.rs", ""),
                ("nested/a/benches/auto.rs", ""),
            ],
        );
        assert_eq!(of(&targets, "nested/a/src/lib.rs"), None);
        assert_eq!(of(&targets, "nested/a/benches/full.rs"), None);
        assert_eq!(of(&targets, "nested/a/benches/auto.rs"), None);
    }

    /// #1610 re-review: a root's `members` and `exclude` are read once for all its members, and
    /// a member tries only the globs filed under its directories, so membership work grows
    /// linearly with the number of inheriting members.
    #[test]
    fn workspace_membership_work_grows_linearly() {
        let work = |members: usize, glob: bool| {
            let listed: Vec<String> = (0..members).map(|i| format!("\"crates/m{i}\"")).collect();
            let root = format!(
                "[workspace]\nmembers = [{}]\nexclude = [\"other\"]\n\
                 [workspace.package]\nedition = \"2024\"\n",
                if glob {
                    "\"crates/*\"".to_owned()
                } else {
                    listed.join(", ")
                }
            );
            let packages: Vec<(String, String)> = (0..members)
                .map(|i| {
                    (
                        format!("crates/m{i}/Cargo.toml"),
                        format!(
                            "[package]\nname = \"m{i}\"\nedition.workspace = true\n\
                             [[bench]]\nname = \"full\"\n"
                        ),
                    )
                })
                .collect();
            let config: Vec<Value> = std::iter::once(("Cargo.toml".to_owned(), root))
                .chain(packages)
                .map(|(path, text)| {
                    json!({"path": path, "type": "present", "bytes": hex::encode(text)})
                })
                .collect();
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for i in 0..members {
                builder.add_document(&format!("crates/m{i}/src/lib.rs"), b"");
                builder.add_document(&format!("crates/m{i}/benches/auto.rs"), b"");
            }
            let mut continuation = builder.into_continuation();
            let targets = loop {
                if let Some(targets) = continuation.advance() {
                    break targets;
                }
            };
            for i in 0..members {
                assert_eq!(
                    of(&targets, &format!("crates/m{i}/benches/auto.rs")),
                    owned("bench", &format!("crates/m{i}/benches/auto.rs"))
                );
            }
            continuation.membership_work
        };
        // Literal members: each entry read once (members plus one exclude), no glob tried.
        assert_eq!(work(16, false), 17);
        assert_eq!(work(32, false), 33);
        // One `crates/*`: read once, then a set lookup per member.
        assert_eq!(work(16, true), 2);
        assert_eq!(work(32, true), 2);
    }

    /// #1610 re-review: many `dir/*` roots, each read once, so the work is one entry per root.
    #[test]
    fn many_child_glob_roots_are_each_read_once() {
        let work = |roots: usize| {
            let mut config = vec![];
            let mut builder_files = vec![];
            for r in 0..roots {
                config.push((
                    format!("w{r}/Cargo.toml"),
                    "[workspace]\nmembers = [\"crates/*\"]\n[workspace.package]\nedition = \"2024\"\n"
                        .to_owned(),
                ));
                for m in 0..2 {
                    config.push((
                        format!("w{r}/crates/m{m}/Cargo.toml"),
                        format!(
                            "[package]\nname = \"m{m}\"\nedition.workspace = true\n\
                             [[bench]]\nname = \"full\"\n"
                        ),
                    ));
                    builder_files.push(format!("w{r}/crates/m{m}/benches/auto.rs"));
                }
            }
            let config: Vec<Value> = config
                .into_iter()
                .map(|(path, text)| {
                    json!({"path": path, "type": "present", "bytes": hex::encode(text)})
                })
                .collect();
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for path in &builder_files {
                builder.add_document(path, b"");
            }
            let mut continuation = builder.into_continuation();
            let targets = loop {
                if let Some(targets) = continuation.advance() {
                    break targets;
                }
            };
            for path in &builder_files {
                assert_eq!(of(&targets, path), owned("bench", path));
            }
            continuation.membership_work
        };
        assert_eq!(work(16), 16);
        assert_eq!(work(32), 32);
    }

    /// #1610 re-review: `members` and `exclude` are proved only for literal paths and a whole
    /// final `dir/*`. Any other glob (`?`, a partial `*`, `[`, `{`, `**`), or one Cargo rejects,
    /// makes the root's membership unprovable even beside a literal hit: no targets.
    #[test]
    fn only_literal_and_child_glob_members_are_proved() {
        let member =
            "[package]\nname = \"a\"\nedition.workspace = true\n[[bench]]\nname = \"full\"\n";
        let files = [
            ("crates/a/src/lib.rs", ""),
            ("crates/a/benches/auto.rs", ""),
        ];
        let auto = |members: &str, exclude: &str| {
            let root = format!(
                "[workspace]\nmembers = [{members}]\nexclude = [{exclude}]\n\
                 [workspace.package]\nedition = \"2024\"\n"
            );
            let targets = targets(
                &[("Cargo.toml", &root), ("crates/a/Cargo.toml", member)],
                &files,
            );
            of(&targets, "crates/a/benches/auto.rs")
        };
        let bench = owned("bench", "crates/a/benches/auto.rs");
        assert_eq!(auto("\"crates/a\"", ""), bench);
        assert_eq!(auto("\"crates/*\"", ""), bench);
        assert_eq!(auto("\"crates/*/\"", ""), bench);
        for unproved in [
            "\"crates/[bad\", \"crates/a\"",
            "\"crates/?\"",
            "\"crates/a*\"",
            "\"crates/*a\"",
            "\"*/a\"",
            "\"crates/**\"",
            "\"crates/{a,b}\"",
            "\"crates/[ab]\", \"crates/a\"",
        ] {
            assert_eq!(auto(unproved, ""), None, "{unproved}");
        }
        // An unsupported `exclude` entry also leaves the root unproved.
        assert_eq!(auto("\"crates/a\"", "\"other/*\""), None);
    }

    /// #1610 re-review: a root over `MAX_WORKSPACE_ENTRIES` entries proves no membership and
    /// isn't normalized; at the cap it is, in one unit of at most the cap's work.
    #[test]
    fn a_root_over_the_entry_cap_proves_no_membership() {
        let run = |literals: usize| {
            let mut members: Vec<String> = (1..literals).map(|i| format!("\"x/m{i}\"")).collect();
            members.push("\"crates/a\"".to_owned());
            let root = format!(
                "[workspace]\nmembers = [{}]\n[workspace.package]\nedition = \"2024\"\n",
                members.join(", ")
            );
            let member =
                "[package]\nname = \"a\"\nedition.workspace = true\n[[bench]]\nname = \"full\"\n";
            let config: Vec<Value> = [
                ("Cargo.toml", root.as_str()),
                ("crates/a/Cargo.toml", member),
            ]
            .iter()
            .map(
                |(path, text)| json!({"path": path, "type": "present", "bytes": hex::encode(text)}),
            )
            .collect();
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            builder.add_document("crates/a/src/lib.rs", b"");
            builder.add_document("crates/a/benches/auto.rs", b"");
            let mut continuation = builder.into_continuation();
            let mut most = 0;
            let targets = loop {
                let before = continuation.membership_work;
                let done = continuation.advance();
                most = most.max(continuation.membership_work - before);
                if let Some(targets) = done {
                    break targets;
                }
            };
            (of(&targets, "crates/a/benches/auto.rs"), most)
        };
        let bench = owned("bench", "crates/a/benches/auto.rs");
        assert_eq!(run(MAX_WORKSPACE_ENTRIES), (bench, MAX_WORKSPACE_ENTRIES));
        assert_eq!(run(MAX_WORKSPACE_ENTRIES + 1), (None, 0));
        // The oracle agrees on both sides of the cap.
        for literals in [MAX_WORKSPACE_ENTRIES, MAX_WORKSPACE_ENTRIES + 1] {
            let members: Vec<String> = (1..literals)
                .map(|i| format!("\"x/m{i}\""))
                .chain(["\"crates/a\"".to_owned()])
                .collect();
            let root = format!(
                "[workspace]\nmembers = [{}]\n[workspace.package]\nedition = \"2024\"\n",
                members.join(", ")
            );
            targets(
                &[
                    ("Cargo.toml", &root),
                    (
                        "crates/a/Cargo.toml",
                        "[package]\nname = \"a\"\nedition.workspace = true\n[[bench]]\nname = \"full\"\n",
                    ),
                ],
                &[
                    ("crates/a/src/lib.rs", ""),
                    ("crates/a/benches/auto.rs", ""),
                ],
            );
        }
    }

    /// #1610 re-review: an absolute entry (`/*`, `/*/`, `/a`) is no relative member, even for
    /// an immediate child package of the root, so it proves nothing.
    #[test]
    fn an_absolute_workspace_entry_proves_nothing() {
        let member =
            "[package]\nname = \"a\"\nedition.workspace = true\n[[bench]]\nname = \"full\"\n";
        let auto = |members: &str| {
            let root = format!(
                "[workspace]\nmembers = [{members}]\n[workspace.package]\nedition = \"2024\"\n"
            );
            let targets = targets(
                &[("Cargo.toml", &root), ("a/Cargo.toml", member)],
                &[("a/src/lib.rs", ""), ("a/benches/auto.rs", "")],
            );
            of(&targets, "a/benches/auto.rs")
        };
        assert_eq!(auto("\"*\""), owned("bench", "a/benches/auto.rs"));
        assert_eq!(auto("\"a\""), owned("bench", "a/benches/auto.rs"));
        for absolute in [
            "\"/*\"",
            "\"/*/\"",
            "\"/a\"",
            "\"C:/a\"",
            "\"a\\\\b\", \"a\"",
        ] {
            assert_eq!(auto(absolute), None, "{absolute}");
        }
    }

    /// #1610 re-review: a root whose entries total more than `MAX_WORKSPACE_ENTRY_BYTES`
    /// proves no membership and reads nothing; at the cap, the one unit that reads the root
    /// reads only its two entries.
    #[test]
    fn a_root_over_the_entry_byte_cap_proves_no_membership() {
        let run = |exclude_bytes: usize| {
            // `crates/a` (8 bytes) plus an exclude of `x/x/...` making up the rest.
            let exclude = "x/".repeat(exclude_bytes / 2);
            let root = format!(
                "[workspace]\nmembers = [\"crates/a\"]\nexclude = [\"{exclude}\"]\n\
                 [workspace.package]\nedition = \"2024\"\n"
            );
            let member =
                "[package]\nname = \"a\"\nedition.workspace = true\n[[bench]]\nname = \"full\"\n";
            let manifests = [
                ("Cargo.toml", root.as_str()),
                ("crates/a/Cargo.toml", member),
            ];
            let files = [
                ("crates/a/src/lib.rs", ""),
                ("crates/a/benches/auto.rs", ""),
            ];
            let config: Vec<Value> = manifests
                .iter()
                .map(|(path, text)| json!({"path": path, "type": "present", "bytes": hex::encode(text)}))
                .collect();
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for (path, source) in files {
                builder.add_document(path, source.as_bytes());
            }
            let mut continuation = builder.into_continuation();
            let mut most = 0;
            let found = loop {
                let before = continuation.membership_work;
                let done = continuation.advance();
                most = most.max(continuation.membership_work - before);
                if let Some(found) = done {
                    break found;
                }
            };
            // The oracle shares the cap.
            let oracle = targets(&manifests, &files);
            assert_eq!(found.owners, oracle.owners);
            (of(&found, "crates/a/benches/auto.rs"), most)
        };
        let under = MAX_WORKSPACE_ENTRY_BYTES - 8;
        assert_eq!(run(under), (owned("bench", "crates/a/benches/auto.rs"), 2));
        assert_eq!(run(under + 2), (None, 0));
    }
}
