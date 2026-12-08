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
        if self.is_empty() {
            return;
        }
        // A source Trellis didn't read (#576) names no modules, but it could declare any.
        let unread = std::str::from_utf8(source)
            .is_ok_and(|text| crate::skipped_source::skipped("rust", text).is_some());
        let modules = (!unread).then(|| module_refs(source)).flatten();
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
            let workspace = workspace_edition(&self.manifests, &manifest.dir);
            match package_targets(&manifest.dir, table, &documents, workspace) {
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
    fn new(
        manifest: &Manifest,
        files: &BTreeMap<String, FileModules>,
        workspace_edition: Option<&str>,
    ) -> Option<Self> {
        let table = manifest.table.as_ref()?;
        let package = table.get("package")?.as_table()?;
        let name = package.get("name")?.as_str()?.to_owned();
        let version = package
            .get("version")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let edition_2015 = edition_2015(package, workspace_edition);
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
        Self {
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
            let workspace = workspace_edition(&self.manifests, &manifest.dir);
            self.discovery = TargetDiscovery::new(manifest, &self.files, workspace);
            if self.discovery.is_none() {
                probe(|| format!("poison {:?}: manifest header", manifest.dir));
                self.poisoned.insert(self.package);
                self.package += 1;
            }
            return None;
        }
        let discovery = self.discovery.as_mut().expect("discovery");
        match discovery.advance(manifest, &self.files) {
            Some(false) => {}
            Some(true) => {
                self.phase = CargoPhase::Start;
                // Drain one target per subsequent unit, before the next manifest.
            }
            None => {
                probe(|| {
                    format!(
                        "poison {:?}: target discovery (kind index {})",
                        manifest.dir, discovery.kind
                    )
                });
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
                probe(|| {
                    format!(
                        "poison target {}: included {file} declares modules",
                        self.targets[self.target].1.root
                    )
                });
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
                probe(|| {
                    format!(
                        "poison target {}: {file} module {module:?} found {found:?}",
                        self.targets[self.target].1.root
                    )
                });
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
                probe(|| {
                    format!(
                        "poison target {}: uncertain {file}",
                        self.targets[self.target].1.root
                    )
                });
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

/// Whether a package is edition 2015, `None` when that can't be read exactly. An
/// `edition.workspace = true` takes the workspace's `[workspace.package] edition` (#1610).
fn edition_2015(package: &toml::Table, workspace_edition: Option<&str>) -> Option<bool> {
    match package.get("edition") {
        None => Some(true),
        Some(toml::Value::String(edition)) => Some(edition == "2015"),
        Some(toml::Value::Table(inherit))
            if inherit.len() == 1
                && inherit.get("workspace") == Some(&toml::Value::Boolean(true)) =>
        {
            workspace_edition.map(|edition| edition == "2015")
        }
        Some(_) => None,
    }
}

/// The `[workspace.package] edition` of the workspace a package at `dir` inherits from: the
/// nearest manifest at or above `dir` with a `[workspace]` table, as Cargo finds it. `None`
/// when the package names its workspace with `package.workspace`, when that manifest isn't
/// readable, or when it states no edition.
fn workspace_edition<'m>(manifests: &'m [Manifest], dir: &str) -> Option<&'m str> {
    let own = manifests.iter().find(|manifest| manifest.dir == dir)?;
    let package = own.table.as_ref()?.get("package")?.as_table()?;
    if package.contains_key("workspace") {
        return None;
    }
    let mut at = Some(dir);
    while let Some(current) = at {
        if let Some(manifest) = manifests.iter().find(|manifest| manifest.dir == current) {
            let table = manifest.table.as_ref()?;
            if let Some(workspace) = table.get("workspace") {
                return workspace.get("package")?.get("edition")?.as_str();
            }
        }
        at = (!current.is_empty()).then(|| parent(current));
    }
    None
}

/// #1610 probe: why a package lost its targets.
fn probe(message: impl FnOnce() -> String) {
    if std::env::var_os("TRELLIS_1610_PROBE").is_some() {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            format!("{}\n", message()).as_bytes(),
        );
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
    workspace_edition: Option<&str>,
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
    let edition_2015 = edition_2015(package, workspace_edition);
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

/// The module references of one Rust source, or `None` when it cannot be parsed.
fn module_refs(source: &[u8]) -> Option<FileModules> {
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
                            nested.push(name.strip_prefix("r#").unwrap_or(name).to_owned());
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
                                name: name.strip_prefix("r#").unwrap_or(name).to_owned(),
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
                    } else if let (Some(inline), Some(names)) = (
                        inline.as_ref().filter(|_| {
                            std::env::var_os("TRELLIS_1610_CFG_IF").is_some()
                                && child
                                    .child_by_field_name("macro")
                                    .and_then(text)
                                    .is_some_and(|name| matches!(name, "cfg_if" | "cfg_if::cfg_if"))
                        }),
                        cfg_if_modules(child, &text),
                    ) {
                        // #1610 prototype: `cfg_if!` expands to its items under `#[cfg]`, so
                        // each `mod name;` in any branch is a module of this file.
                        modules
                            .refs
                            .extend(names.into_iter().map(|name| ModRef::Conventional {
                                inline: inline.clone(),
                                name,
                            }));
                    } else if declares_file_module(child, &text) {
                        // `mod name;` inside a macro (`cfg_if!`) is invisible to the tree.
                        modules.uncertain = true;
                    }
                }
                // #1610 prototype: an item-level `cfg_if!( ... );` parses as an expression
                // statement; it stays at module level.
                "expression_statement" if std::env::var_os("TRELLIS_1610_CFG_IF").is_some() => {
                    pending.push((child, inline.clone()))
                }
                _ => pending.push((child, None)),
            }
        }
    }
    Some(modules)
}

/// #1610 prototype: the `mod <name>;` names in a `cfg_if!`, or `None` when it holds a
/// `#[path]` or an inline module, which this prototype doesn't follow.
fn cfg_if_modules<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Option<Vec<String>> {
    let mut leaves = Vec::new();
    let mut pending = vec![invocation];
    while let Some(node) = pending.pop() {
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
    let mut names = vec![];
    for (index, leaf) in leaves.iter().enumerate() {
        if *leaf == "path" {
            return None;
        }
        if *leaf == "mod" {
            match (leaves.get(index + 1), leaves.get(index + 2)) {
                (Some(name), Some(&";")) => {
                    names.push(name.strip_prefix("r#").unwrap_or(name).to_owned())
                }
                _ => return None,
            }
        }
    }
    Some(names)
}

/// Whether a macro invocation's tokens, string literals aside, hold `mod <name>;`.
fn declares_file_module<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let mut leaves = Vec::new();
    let mut pending = vec![invocation];
    while let Some(node) = pending.pop() {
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
        let build = || {
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            for (path, source) in files {
                builder.add_document(path, source.as_bytes());
            }
            builder
        };
        let expected = build().finish_oracle();
        let actual = build().finish();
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
            "cfg_if::cfg_if! { if #[cfg(unix)] { mod a; } }",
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
                (
                    "src/lib.rs",
                    "mod r#await;
mod r#if { mod r#try; }
",
                ),
                ("src/await.rs", ""),
                ("src/if/try.rs", ""),
                ("tests/t.rs", ""),
            ],
        );
        assert_eq!(of(&targets, "src/await.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "src/if/try.rs"), owned("lib", "src/lib.rs"));
        assert_eq!(of(&targets, "tests/t.rs"), owned("test", "tests/t.rs"));
    }

    /// #1610: `edition.workspace = true` takes the workspace's edition, so an explicit
    /// `[[bench]]` keeps auto-discovered tests and benches from edition 2018 on, and stops
    /// them on 2015. A package naming its workspace by path, or a workspace without an
    /// edition, stays unknown.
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
}
