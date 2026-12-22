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
    /// Module-level `cfg_if!` invocations whose branches are still to be read (#1614).
    jobs: Vec<CfgIfJob>,
    /// The heap the queued jobs hold, as [`queue_cost`] charges it (#1614).
    queued: usize,
    /// The most bytes the queue may hold: [`MAX_CFG_IF_QUEUED_BYTES`], lowered by tests.
    queue_cap: usize,
}

/// Reads again the bytes of a document whose `cfg_if!` branches
/// [`CargoTargetsBuilder::add_document`] queued, by its path, through the caller's bounded and
/// hash-checked source read (#1614).
pub type CargoSource<'a> = dyn FnMut(&str) -> anyhow::Result<Vec<u8>> + 'a;

/// The Cargo target of every Rust document whose target is determined.
#[derive(Debug, Default, Clone)]
pub struct CargoTargets {
    owners: BTreeMap<String, CargoTarget>,
    packages: BTreeSet<String>,
}

impl CargoTargets {
    /// The target of a Rust document, or `None` when it is not determined.
    pub fn target_of(&self, path: &str) -> Option<&CargoTarget> {
        self.owners.get(path)
    }

    /// The names of the workspace's packages whose manifests could be read, whether or not
    /// their targets are determined (#1690).
    pub(crate) fn packages(&self) -> &BTreeSet<String> {
        &self.packages
    }
}

/// The `[package]` names the readable manifests state.
fn package_names(manifests: &[Manifest]) -> BTreeSet<String> {
    manifests
        .iter()
        .filter_map(|manifest| {
            let package = manifest.table.as_ref()?.get("package")?;
            Some(package.get("name")?.as_str()?.to_owned())
        })
        .collect()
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
            jobs: Vec::new(),
            queued: 0,
            queue_cap: MAX_CFG_IF_QUEUED_BYTES,
        }
    }

    /// Whether any manifest was retained; without one no document has a target.
    pub fn is_empty(&self) -> bool {
        self.manifests.is_empty()
    }

    /// Records the module references of one captured Rust document. A module-level `cfg_if!`
    /// is only queued here, by its branches' byte ranges: the continuation reads them later,
    /// one reparse an advance, from the document's bytes read again through the caller's
    /// `source` read (#1614, Decision 0009). The builder keeps no source bytes. Returns
    /// whether this document was queued, so the caller can read it again.
    pub fn add_document(&mut self, path: &str, source: &[u8]) -> bool {
        if self.is_empty() {
            return false;
        }
        let unread = unread_source(source);
        let mut deferred = Vec::new();
        let modules = (!unread)
            .then(|| module_refs(source, &mut CfgIf::Defer(&mut deferred)))
            .flatten();
        let mut modules = modules;
        let mut queued = false;
        if let Some(modules) = modules.as_mut()
            && !deferred.is_empty()
        {
            let jobs = cfg_if_jobs(path, deferred);
            let cost = queue_cost(&jobs);
            if self.queued + cost <= self.queue_cap {
                self.queued += cost;
                self.jobs.extend(jobs);
                queued = true;
            } else if jobs.iter().any(|job| job.fallback) {
                // The queue is full: this document's invocations keep the limit.
                modules.uncertain = true;
            }
        }
        self.insert(path, modules, unread);
        queued
    }

    fn insert(&mut self, path: &str, modules: Option<FileModules>, unread: bool) {
        self.files.insert(
            path.to_owned(),
            modules.unwrap_or(FileModules {
                refs: vec![],
                uncertain: true,
                unread,
            }),
        );
    }

    /// Resolves every document's target through the same resumable graph cursor. `source`
    /// reads a queued document's bytes again (see [`CargoTargetsBuilder::add_document`]).
    pub fn finish(self, source: &mut CargoSource<'_>) -> anyhow::Result<CargoTargets> {
        let mut continuation = self.into_continuation();
        loop {
            if let Some(targets) = continuation.advance(source)? {
                return Ok(targets);
            }
        }
    }

    pub(crate) fn into_continuation(self) -> CargoTargetsContinuation {
        CargoTargetsContinuation::new(self)
    }
}

/// Whether a source is a placeholder Trellis didn't read (#576): it names no modules, but it
/// could declare any.
fn unread_source(source: &[u8]) -> bool {
    std::str::from_utf8(source)
        .is_ok_and(|text| crate::skipped_source::skipped("rust", text).is_some())
}

#[cfg(test)]
impl CargoTargetsBuilder {
    /// Records one document with the oracle's own `cfg_if!` reader, read at once, for
    /// equivalence tests.
    fn add_document_oracle(&mut self, path: &str, source: &[u8]) {
        if self.is_empty() {
            return;
        }
        let unread = unread_source(source);
        let modules = (!unread)
            .then(|| module_refs(source, &mut CfgIf::Read(oracle_cfg_if::read)))
            .flatten();
        self.insert(path, modules, unread);
    }

    /// The bytes the `cfg_if!` queue owns (#1614): paths, inline module names and module
    /// references, never the documents' bytes.
    fn queued_bytes(&self) -> usize {
        self.queued
    }

    /// The queue's heap measured independently of [`queue_cost`]: the job slots, each job's
    /// branch and reference lists, and every distinct shared allocation once.
    fn measured_queue_heap(&self) -> usize {
        let arc = 2 * std::mem::size_of::<usize>();
        let mut shared = BTreeSet::new();
        let mut heap = self.jobs.capacity() * std::mem::size_of::<CfgIfJob>();
        for job in &self.jobs {
            heap += job.pending.capacity() * std::mem::size_of::<CfgIfBranch>()
                + job.refs.capacity() * std::mem::size_of::<ModRef>();
            if shared.insert(job.path.as_ptr() as usize) {
                heap += arc + job.path.len();
            }
            for branch in &job.pending {
                if shared.insert(branch.inline.as_ptr() as usize) {
                    heap += arc + branch.inline.len();
                }
            }
        }
        heap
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
        CargoTargets {
            owners: result,
            packages: package_names(&self.manifests),
        }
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
    /// `cfg_if!` branches still to read, one an advance, before target discovery (#1614).
    expansion: CfgIfExpansion,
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
    Expand,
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
            phase: if builder.jobs.is_empty() {
                CargoPhase::Discover
            } else {
                CargoPhase::Expand
            },
            expansion: CfgIfExpansion {
                jobs: builder.jobs,
                document: None,
            },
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
        }
    }

    /// One unit a call: the step of the current phase. `None` is a yield; `Some` is the result.
    /// `source` reads a queued document again for its `cfg_if!` branches (#1614).
    pub(crate) fn advance(
        &mut self,
        source: &mut CargoSource<'_>,
    ) -> anyhow::Result<Option<CargoTargets>> {
        if let CargoPhase::Expand = self.phase {
            if !expand_step(&mut self.expansion, &mut self.files, source)? {
                self.phase = CargoPhase::Discover;
            }
            return Ok(None);
        }
        Ok(self.advance_graph())
    }

    fn advance_graph(&mut self) -> Option<CargoTargets> {
        match self.phase {
            CargoPhase::Expand => None,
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
                packages: package_names(&self.manifests),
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

/// Reads a module-level `cfg_if!` invocation at once (#1614): the module references its
/// branches declare, given the inline module path where it stands and how many `cfg_if!`
/// branches enclose it, or `None` when it isn't followed. Only the test oracle reads at once.
#[cfg(test)]
type CfgIfReader = fn(tree_sitter::Node<'_>, &[u8], &[String], usize) -> Option<Vec<ModRef>>;

/// How the module walk takes a module-level `cfg_if!` it may follow (#1614).
enum CfgIf<'q> {
    /// Queue its branches, each read later in its own continuation advance.
    Defer(&'q mut Vec<DeferredCfgIf>),
    /// Read it at once (the test oracle).
    #[cfg(test)]
    Read(CfgIfReader),
}

/// One module-level `cfg_if!` the walk queued: its branches, and whether its tokens hold a
/// `mod name;`, which leaves the file uncertain when the invocation isn't followed.
struct DeferredCfgIf {
    branches: Vec<CfgIfBranch>,
    fallback: bool,
}

/// One `cfg_if!` branch body still to read: its bytes in the document, the inline module path
/// where its invocation stands, and how many `cfg_if!` levels it is deep.
#[derive(Debug, Clone)]
struct CfgIfBranch {
    start: usize,
    end: usize,
    /// The inline module names joined by `/`, one allocation an invocation shared by its
    /// branches; at most [`MAX_CFG_IF_INLINE_BYTES`].
    inline: std::sync::Arc<str>,
    depth: usize,
}

/// A document's module-level `cfg_if!` whose branches the continuation reads (#1614): all
/// its branches, nested ones included, are followed, or none is. It holds byte ranges, not
/// the document's bytes, which are read again for each branch.
struct CfgIfJob {
    /// The document's path, one allocation a document shared by its jobs.
    path: std::sync::Arc<str>,
    pending: Vec<CfgIfBranch>,
    /// Branches queued so far, nested ones included: at most [`MAX_CFG_IF_BRANCHES`].
    branches: usize,
    refs: Vec<ModRef>,
    fallback: bool,
}

/// The most heap the `cfg_if!` queue may hold across a revision's documents (#1614): 16 MiB,
/// well inside #394's live budget. A document with at most [`MAX_CFG_IF_INVOCATIONS`] of at
/// most [`MAX_CFG_IF_BRANCHES`] branches under a path of at most [`MAX_CFG_IF_INLINE_BYTES`]
/// queues about 17 KiB; once the queue is full, later documents' invocations keep the limit,
/// in the canonical document order every admission path shares.
const MAX_CFG_IF_QUEUED_BYTES: usize = 16 << 20;

/// The heap a document's jobs hold, charged generously: each job's slot four times (the
/// queue's growth and its minimum capacity), its branch list, its shared inline path once, and
/// the document's path once.
fn queue_cost(jobs: &[CfgIfJob]) -> usize {
    let arc = 2 * std::mem::size_of::<usize>();
    jobs.first().map_or(0, |job| arc + job.path.len())
        + jobs
            .iter()
            .map(|job| {
                4 * std::mem::size_of::<CfgIfJob>()
                    + job.pending.capacity() * std::mem::size_of::<CfgIfBranch>()
                    + job
                        .pending
                        .first()
                        .map_or(0, |branch| arc + branch.inline.len())
            })
            .sum::<usize>()
}

/// The jobs of a document's queued `cfg_if!` invocations.
fn cfg_if_jobs(path: &str, deferred: Vec<DeferredCfgIf>) -> Vec<CfgIfJob> {
    let path: std::sync::Arc<str> = path.into();
    deferred
        .into_iter()
        .map(|mut invocation| CfgIfJob {
            path: path.clone(),
            branches: invocation.branches.len(),
            pending: {
                invocation.branches.shrink_to_fit();
                invocation.branches
            },
            refs: Vec::new(),
            fallback: invocation.fallback,
        })
        .collect()
}

/// The queued `cfg_if!` jobs and the one document buffer their branches are read from
/// (#1614). A document's jobs are queued together, so its bytes are read once, through the
/// caller's authenticated `source` read, when its first branch is read, and dropped when its
/// last job ends: at most one document's bytes are held at a time.
#[derive(Default)]
struct CfgIfExpansion {
    jobs: Vec<CfgIfJob>,
    document: Option<(std::sync::Arc<str>, Vec<u8>)>,
}

/// One expansion advance (Decision 0009): either loading the current job's document through
/// the caller's authenticated `source` read (one document of at most the per-source cap, the
/// unit a Sources step pays), or one reparse of at most [`MAX_CFG_IF_BRANCH_BYTES`] sliced
/// from that buffer, never both. A finished job's modules join its document; a declined one
/// leaves the conservative limit. `false` once no job is left.
fn expand_step(
    expansion: &mut CfgIfExpansion,
    files: &mut BTreeMap<String, FileModules>,
    source: &mut CargoSource<'_>,
) -> anyhow::Result<bool> {
    let jobs = &mut expansion.jobs;
    let Some(job) = jobs.last_mut() else {
        expansion.document = None;
        return Ok(false);
    };
    let mut ended = None;
    let loaded = expansion
        .document
        .as_ref()
        .is_some_and(|(path, _)| *path == job.path);
    if !loaded && !job.pending.is_empty() {
        #[cfg(test)]
        CFG_IF_LOADS.with(|count| count.set(count.get() + 1));
        expansion.document = Some((job.path.clone(), source(&job.path)?));
        return Ok(true);
    }
    match job.pending.pop() {
        Some(branch) => {
            let (_, bytes) = expansion.document.as_ref().expect("the job's document");
            match read_branch(bytes, &branch) {
                Some((refs, nested)) if job.branches + nested.len() <= MAX_CFG_IF_BRANCHES => {
                    job.branches += nested.len();
                    job.refs.extend(refs);
                    job.pending.extend(nested);
                }
                // Not followed, or past the invocation's branch cap: the limit stands.
                _ => ended = Some(false),
            }
        }
        None => ended = Some(true),
    }
    if let Some(followed) = ended {
        let job = jobs.pop().expect("a current job");
        if let Some(file) = files.get_mut(&*job.path) {
            if followed {
                file.refs.extend(job.refs);
            } else if job.fallback {
                file.uncertain = true;
            }
        }
        if jobs.last().is_none_or(|next| next.path != job.path) {
            expansion.document = None;
        }
    }
    Ok(!jobs.is_empty())
}

/// The module references of one Rust source, or `None` when it cannot be parsed.
fn module_refs(source: &[u8], cfg_if: &mut CfgIf<'_>) -> Option<FileModules> {
    let mut parser = crate::measured_parse::parser();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(source, None)?;
    Some(item_refs(tree.root_node(), source, None, cfg_if))
}

/// The item kinds a `cfg_if!` branch's item list may hold (#1614), comments aside. A macro
/// statement `name!( .. );` is an item too.
const BRANCH_ITEMS: [&str; 17] = [
    "attribute_item",
    "inner_attribute_item",
    "mod_item",
    "foreign_mod_item",
    "struct_item",
    "union_item",
    "enum_item",
    "type_item",
    "function_item",
    "impl_item",
    "trait_item",
    "use_declaration",
    "extern_crate_declaration",
    "static_item",
    "const_item",
    "macro_invocation",
    "macro_definition",
];

/// Whether a `cfg_if!` branch's item list (its root, or an inline module's body in it) holds
/// Rust items only (#1614): every child an item kind (an `impl` with its body), a macro item
/// braced or ended by `;`, and no attribute left without its item.
fn is_item_list(list: tree_sitter::Node<'_>, source: &[u8], root: bool) -> bool {
    let mut cursor = list.walk();
    let children: Vec<_> = list.named_children(&mut cursor).collect();
    cfg_if_work(children.len());
    // Attribute placement, doc comments included: inner attributes open an inline module's
    // body and never stand in a branch, and an outer attribute needs its item.
    let mut opened = false;
    let mut pending_outer = false;
    for node in &children {
        let inner = match attribute_role(*node, source) {
            Some(inner) => inner,
            None => {
                if !node.kind().ends_with("comment") {
                    opened = true;
                    pending_outer = false;
                }
                continue;
            }
        };
        if inner {
            if root || opened {
                return false;
            }
        } else {
            opened = true;
            pending_outer = true;
        }
    }
    if pending_outer {
        return false;
    }
    let items: Vec<_> = children
        .into_iter()
        .filter(|node| !node.kind().ends_with("comment"))
        .collect();
    let braced = |invocation: tree_sitter::Node<'_>| {
        let mut cursor = invocation.walk();
        let arguments = invocation
            .children(&mut cursor)
            .find(|node| node.kind() == "token_tree");
        arguments
            .and_then(|node| node.child(0))
            .is_some_and(|open| &source[open.byte_range()] == b"{")
    };
    items.iter().all(|item| match item.kind() {
        "macro_invocation" => {
            braced(*item) || item.next_sibling().is_some_and(|next| next.kind() == ";")
        }
        "expression_statement" => is_macro_statement(*item),
        // The grammar takes `impl X;`, `const X: T;`, `static X: T;` and `type X;`, which rustc
        // doesn't at module level.
        "impl_item" => item.child_by_field_name("body").is_some(),
        "const_item" | "static_item" => item.child_by_field_name("value").is_some(),
        "type_item" => item.child_by_field_name("type").is_some(),
        kind => BRANCH_ITEMS.contains(&kind),
    })
}

/// How a node of an item list acts as an attribute (#1614): `Some(true)` for an inner one
/// (`#![..]`, `//!` or `/*! .. */`), `Some(false)` for an outer one (`#[..]`, `///` or
/// `/** .. */`), and `None` for a plain comment or an item.
fn attribute_role(node: tree_sitter::Node<'_>, source: &[u8]) -> Option<bool> {
    match node.kind() {
        "inner_attribute_item" => Some(true),
        "attribute_item" => Some(false),
        "line_comment" | "block_comment" => doc_comment(&source[node.byte_range()]),
        _ => None,
    }
}

/// Whether a comment's text is a doc comment, which rustc turns into an attribute:
/// `Some(true)` for an inner one (`//!`, `/*!`), `Some(false)` for an outer one (`///`,
/// `/**`), `None` for a plain comment.
fn doc_comment(text: &[u8]) -> Option<bool> {
    if text.starts_with(b"//!") || text.starts_with(b"/*!") {
        Some(true)
    } else if (text.starts_with(b"///") && !text.starts_with(b"////"))
        || (text.starts_with(b"/**") && !text.starts_with(b"/***") && !text.starts_with(b"/**/"))
    {
        Some(false)
    } else {
        None
    }
}

/// Whether an inline module's body holds an inner attribute with the identifier `path` in its
/// tokens, comments and string literals aside (#1614): `#![path]`, or a `#![cfg_attr]` that
/// could set one, moves the module's nested modules.
fn inner_attributes_name_path<'s>(
    body: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let mut cursor = body.walk();
    body.named_children(&mut cursor)
        .filter(|node| node.kind() == "inner_attribute_item")
        .any(|node| {
            leaf_texts(node, text)
                .iter()
                .any(|leaf| unraw(leaf) == "path")
        })
}

/// The module references of one parsed item list: a file's, or (with `branch` its `cfg_if!`
/// depth and inline module path) a `cfg_if!` branch reparsed on its own (#1614). A branch is
/// stricter, and any of these leaves it uncertain: an item list that isn't items only, a
/// `mod` whose attributes name `path`, an inline module path over [`MAX_CFG_IF_INLINE_BYTES`],
/// or a nested `cfg_if!` that isn't followed. ([`read_branch`] declines a branch with an
/// `include!` before reading it.)
fn item_refs(
    root: tree_sitter::Node<'_>,
    source: &[u8],
    branch: Option<(usize, &[String])>,
    cfg_if: &mut CfgIf<'_>,
) -> FileModules {
    let text = |node: tree_sitter::Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
    let depth = branch.map(|(depth, _)| depth);
    let mut modules = FileModules::default();
    let start = branch.map_or_else(Vec::new, |(_, inline)| inline.to_vec());
    let start_bytes = inline_bytes(&start);
    // A file's module-level `cfg_if!` invocations it may follow, taken after the walk (#1614).
    let mut file_cfg_ifs = Vec::new();
    // (node, inline module path when the node is an item list of the file's module tree,
    // whether no enclosing inline module's attributes name `path` and the path's
    // `inline_bytes`, which decide whether a `cfg_if!` there may be followed (#1614))
    let mut pending = vec![(root, Some(start), true, start_bytes)];
    while let Some((node, inline, proved, bytes)) = pending.pop() {
        if depth.is_some() && inline.is_some() && !is_item_list(node, source, node == root) {
            modules.uncertain = true;
            return modules;
        }
        let mut cursor = node.walk();
        let mut children = Vec::new();
        for child in node.named_children(&mut cursor) {
            if inline.is_some()
                && child.kind() == "expression_statement"
                && is_macro_statement(child)
            {
                // An item `cfg_if!( ... );` parses as an expression statement: its invocation
                // stands in this item list (#1614).
                let mut cursor = child.walk();
                children.extend(child.named_children(&mut cursor));
            } else {
                children.push(child);
            }
        }
        for child in children {
            match child.kind() {
                "mod_item" => {
                    let Some(name) = child.child_by_field_name("name").and_then(text) else {
                        modules.uncertain = true;
                        continue;
                    };
                    // A `cfg_if!` branch follows only `path`-free modules (#1614).
                    if depth.is_some() && attributes_name_path(child, &text) {
                        modules.uncertain = true;
                        continue;
                    }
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
                            let bytes = bytes + unraw(name).len() + 1;
                            // Its own inner attributes can move its path too (#1614).
                            let overridden = attributes_name_path(child, &text)
                                || inner_attributes_name_path(body, &text);
                            if depth.is_some() {
                                if bytes > MAX_CFG_IF_INLINE_BYTES || overridden {
                                    modules.uncertain = true;
                                    continue;
                                }
                                cfg_if_work(bytes);
                            }
                            let mut nested = inline.clone();
                            nested.push(unraw(name).to_owned());
                            let proved = proved && !overridden;
                            pending.push((body, Some(nested), proved, bytes));
                        }
                        (Some(body), None) => pending.push((body, None, false, 0)),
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
                    let module_level_cfg_if = inline.is_some() && names_cfg_if(child, &text);
                    // Under an inline module whose `path` may be overridden, the conservative
                    // limit stands (#1614).
                    let followed_cfg_if =
                        module_level_cfg_if && proved && bytes <= MAX_CFG_IF_INLINE_BYTES;
                    let followed = match (&inline, followed_cfg_if) {
                        // At a file's level, the document's invocations are taken together
                        // after the walk, so their count can be capped (#1614).
                        (Some(inline), true) if depth.is_none() => {
                            file_cfg_ifs.push((child, inline.clone()));
                            true
                        }
                        (Some(inline), true) => {
                            // A module-level `cfg_if!` declares its branches' modules here
                            // (#1614).
                            match take_cfg_if(child, source, inline, depth, cfg_if) {
                                Some(found) => {
                                    modules.refs.extend(found);
                                    true
                                }
                                None => false,
                            }
                        }
                        _ => false,
                    };
                    if is_include {
                        if let Some(path) = include_path(child, &text) {
                            modules.refs.push(ModRef::Include(path));
                        }
                    } else if followed {
                        // Its branches are read later, or were read at once.
                    } else if module_level_cfg_if && depth.is_some() {
                        // A nested `cfg_if!` not followed leaves its branch to the limit, for
                        // whatever reason it wasn't followed (#1614).
                        modules.uncertain = true;
                    } else if declares_file_module(child, &text) {
                        // `mod name;` inside another macro is invisible to the tree.
                        modules.uncertain = true;
                    }
                }
                // A macro defined in a branch can declare a module wherever it's invoked, so
                // its `mod name;` stays the limit (#1614).
                "macro_definition" if depth.is_some() => {
                    if declares_file_module(child, &text) {
                        modules.uncertain = true;
                    }
                }
                _ => pending.push((child, None, false, 0)),
            }
        }
    }
    // More invocations than a document may have read keep the limit, each as an invocation
    // not followed: uncertain when it holds a `mod name;`.
    let capped = file_cfg_ifs.len() > MAX_CFG_IF_INVOCATIONS;
    for (invocation, inline) in file_cfg_ifs {
        let found = if capped {
            None
        } else {
            take_cfg_if(invocation, source, &inline, None, cfg_if)
        };
        match found {
            Some(found) => modules.refs.extend(found),
            None if declares_file_module(invocation, &text) => modules.uncertain = true,
            None => {}
        }
    }
    modules
}

/// Takes one module-level `cfg_if!` the walk may follow (#1614): queues its branches, or
/// (the test oracle) reads it at once. The module references read at once (none when
/// queued), or `None` when it isn't followed.
fn take_cfg_if(
    invocation: tree_sitter::Node<'_>,
    source: &[u8],
    inline: &[String],
    depth: Option<usize>,
    cfg_if: &mut CfgIf<'_>,
) -> Option<Vec<ModRef>> {
    let text = |node: tree_sitter::Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
    let level = depth.map_or(0, |depth| depth + 1);
    match cfg_if {
        CfgIf::Defer(queue) => {
            let branches = cfg_if_branches(invocation, source, inline, level)?;
            let fallback = depth.is_none() && declares_file_module(invocation, &text);
            queue.push(DeferredCfgIf { branches, fallback });
            Some(Vec::new())
        }
        #[cfg(test)]
        CfgIf::Read(read) => read(invocation, source, inline, level),
    }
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

/// The allocator calls a branch reparse may make before it is stopped and its invocation keeps
/// the limit (#1614): [`BRANCH_PARSE_CALLS_PER_BYTE`] per byte plus
/// [`BRANCH_PARSE_BASE_CALLS`]. `measured_parse` counts tree-sitter's allocator calls, which
/// track its work on clean input and in error recovery alike; clean Rust makes at most about 3
/// calls per byte (a dense array at the 8 KiB cap uses under half this budget), so this admits
/// every clean branch with a 2x margin while bounding recovery to a small, deterministic
/// multiple of a clean parse (Decision 0009). The general per-source budget is
/// far looser (16 per byte plus a million), so it can't bound one advance.
fn branch_parse_limit(bytes: usize) -> u64 {
    BRANCH_PARSE_CALLS_PER_BYTE * bytes as u64 + BRANCH_PARSE_BASE_CALLS
}
const BRANCH_PARSE_CALLS_PER_BYTE: u64 = 6;
const BRANCH_PARSE_BASE_CALLS: u64 = 4096;

/// The most bytes one `cfg_if!` branch may hold to be read (#1614). Its reparse and walk take
/// one Cargo continuation advance, so this bounds that advance's new work (Decision 0009's
/// 50 ms slice). Parse time depends on density: a dense `const` array branch measured in a
/// release build at about 0.5 ms per KiB here (8 KiB in 3.6-3.8 ms), and up to about 3.7 ms
/// per KiB in Prime's runs, so 8 KiB stays near 30 ms at worst. Real branches are a few `mod`
/// and `use` lines. A larger branch, or an invocation holding one, keeps the conservative
/// limit. Nested branches lie within their parent's bytes.
const MAX_CFG_IF_BRANCH_BYTES: usize = 8 * 1024;

/// The most branches one module-level `cfg_if!` may have, nested invocations' branches
/// included, to be read (#1614); each takes one advance. Real invocations have a handful.
const MAX_CFG_IF_BRANCHES: usize = 16;

/// The most module-level `cfg_if!` invocations a document may have to be read (#1614). With
/// [`MAX_CFG_IF_BRANCHES`], a document takes at most 256 branch advances. A document with
/// more keeps the conservative limit for all of them.
const MAX_CFG_IF_INVOCATIONS: usize = 16;

/// How deep `cfg_if!` invocations nested in branches are read. Each level reparses the bytes
/// of its branches once, so a document's bytes are parsed at most this many more times.
const MAX_CFG_IF_DEPTH: usize = 8;

/// The branches of a module-level `cfg_if!` (#1614), with `inline` the inline module path
/// where it stands and `depth` how many `cfg_if!` branches enclose it, or `None` when the
/// invocation isn't the `cfg-if` form exactly or is past a bound: the caller then keeps the
/// conservative limit. Reading the form takes no reparse; [`read_branch`] reparses each
/// branch later, in its own continuation advance.
fn cfg_if_branches(
    invocation: tree_sitter::Node<'_>,
    source: &[u8],
    inline: &[String],
    depth: usize,
) -> Option<Vec<CfgIfBranch>> {
    let text = |node: tree_sitter::Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
    // The caller admits only paths within the cap, so this check is bounded by it too.
    if depth >= MAX_CFG_IF_DEPTH
        || invocation.has_error()
        || inline_bytes(inline) > MAX_CFG_IF_INLINE_BYTES
    {
        return None;
    }
    let mut cursor = invocation.walk();
    let arguments = invocation
        .children(&mut cursor)
        .find(|node| node.kind() == "token_tree")?;
    let bodies = cfg_if_bodies(&group_tokens(arguments, &text), &text)?;
    if bodies.len() > MAX_CFG_IF_BRANCHES {
        return None;
    }
    let shared: std::sync::Arc<str> = inline.join("/").into();
    cfg_if_work(shared.len());
    let mut branches = Vec::new();
    for body in bodies {
        let (open, close) = (body.child(0)?, body.child(body.child_count() - 1)?);
        // A branch too large to reparse within one advance's slice keeps the limit.
        if close.start_byte() - open.end_byte() > MAX_CFG_IF_BRANCH_BYTES {
            return None;
        }
        branches.push(CfgIfBranch {
            start: open.end_byte(),
            end: close.start_byte(),
            inline: shared.clone(),
            depth,
        });
    }
    Some(branches)
}

// Test-only counts of branch reparses and their bytes, so tests can bound each continuation
// advance.
#[cfg(test)]
thread_local! {
    static CFG_IF_REPARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CFG_IF_REPARSED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CFG_IF_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reparses one `cfg_if!` branch of `source` on its own, within the parse-work bound, and
/// reads it as a list of Rust items (#1614): its module references and the branches of the
/// `cfg_if!` it holds, at the document's offsets, or `None` when it isn't followed.
fn read_branch(source: &[u8], branch: &CfgIfBranch) -> Option<(Vec<ModRef>, Vec<CfgIfBranch>)> {
    let text = std::str::from_utf8(source.get(branch.start..branch.end)?).ok()?;
    cfg_if_work(text.len());
    #[cfg(test)]
    CFG_IF_REPARSES.with(|count| count.set(count.get() + 1));
    #[cfg(test)]
    CFG_IF_REPARSED_BYTES.with(|count| count.set(count.get() + text.len()));
    let crate::measured_parse::Parse::Tree(tree) =
        crate::measured_parse::parse_within(text, branch_parse_limit(text.len()), None).ok()?
    else {
        // Past the branch's parse budget: tree-sitter's error recovery, never clean Rust.
        return None;
    };
    let branch_text =
        |node: tree_sitter::Node<'_>| std::str::from_utf8(&text.as_bytes()[node.byte_range()]).ok();
    // `include!` anywhere in a branch stays a limit.
    if tree.root_node().has_error() || mentions_include(tree.root_node(), &branch_text) {
        return None;
    }
    let inline: Vec<String> = branch
        .inline
        .split('/')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    let mut nested = Vec::new();
    let modules = item_refs(
        tree.root_node(),
        text.as_bytes(),
        Some((branch.depth, &inline)),
        &mut CfgIf::Defer(&mut nested),
    );
    if modules.uncertain {
        return None;
    }
    let nested = nested
        .into_iter()
        .flat_map(|invocation| invocation.branches)
        .map(|mut inner| {
            inner.start += branch.start;
            inner.end += branch.start;
            inner
        })
        .collect();
    Some((modules.refs, nested))
}

/// The most bytes an inline module path may hold where a `cfg_if!` is read (its names, one
/// separator each). A deeper path is not followed, so each module reference and inline module
/// in a branch copies a bounded path and the reader's work stays linear in the parse.
const MAX_CFG_IF_INLINE_BYTES: usize = 256;

fn inline_bytes(inline: &[String]) -> usize {
    inline.iter().map(|name| name.len() + 1).sum()
}

/// A token group's tokens, without its delimiters and plain comments.
fn group_tokens<'t, 's>(
    group: tree_sitter::Node<'t>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Vec<tree_sitter::Node<'t>> {
    let mut cursor = group.walk();
    let children: Vec<_> = group.children(&mut cursor).collect();
    cfg_if_work(children.len());
    let inner = children
        .get(1..children.len().saturating_sub(1))
        .unwrap_or_default();
    // A doc comment is an attribute token to rustc, so it stays and fails any form it's in.
    inner
        .iter()
        .copied()
        .filter(|node| {
            !node.kind().ends_with("comment")
                || text(*node).is_some_and(|comment| doc_comment(comment.as_bytes()).is_some())
        })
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
    match group_tokens(group, text)[..] {
        [name, predicate] => {
            text(name) == Some("cfg")
                && predicate.kind() == "token_tree"
                && predicate.child(0).and_then(text) == Some("(")
                && is_cfg_predicate(predicate, text)
        }
        _ => false,
    }
}

/// Whether a literal's text is a valid Rust `str` literal, as rustc reads it (#1614): a
/// quoted string whose escapes are `\n`, `\r`, `\t`, `\\`, `\0`, `\'`, `\"`, `\x` up to
/// `7F`, `\u{..}` of one to six hex digits naming a scalar value, or a line continuation, and
/// with no bare carriage return; or a raw `r"..."` / `r#"..."#`. Byte and C strings aren't
/// `str`.
fn valid_str_literal(literal: &str) -> bool {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|byte| *byte == b'#').count();
        let quoted = &raw[hashes..];
        let close = format!("\"{}", "#".repeat(hashes));
        return quoted.len() > close.len()
            && quoted.starts_with('"')
            && quoted.ends_with(&close)
            && !quoted.contains('\r');
    }
    let Some(inner) = literal
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return false;
    };
    let bytes = inner.as_bytes();
    let hex = |byte: u8| (byte as char).to_digit(16);
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\r' => return false,
            b'\\' => match bytes.get(at + 1) {
                Some(b'n' | b'r' | b't' | b'\\' | b'0' | b'\'' | b'"') => at += 2,
                Some(b'x') => match (bytes.get(at + 2), bytes.get(at + 3)) {
                    (Some(high), Some(low)) => match (hex(*high), hex(*low)) {
                        (Some(high), Some(low)) if high * 16 + low <= 0x7f => at += 4,
                        _ => return false,
                    },
                    _ => return false,
                },
                Some(b'u') => {
                    if bytes.get(at + 2) != Some(&b'{') {
                        return false;
                    }
                    let Some(close) = bytes[at + 3..].iter().position(|byte| *byte == b'}') else {
                        return false;
                    };
                    let digits = &bytes[at + 3..at + 3 + close];
                    let hex_digits: Vec<u32> = digits
                        .iter()
                        .filter(|byte| **byte != b'_')
                        .filter_map(|byte| hex(*byte))
                        .collect();
                    let underscores = digits.iter().filter(|byte| **byte == b'_').count();
                    if digits.first() == Some(&b'_')
                        || hex_digits.is_empty()
                        || hex_digits.len() > 6
                        || hex_digits.len() + underscores != digits.len()
                        || char::from_u32(
                            hex_digits.iter().fold(0, |value, digit| value * 16 + digit),
                        )
                        .is_none()
                    {
                        return false;
                    }
                    at += 3 + close + 1;
                }
                Some(b'\n') => {
                    at += 2;
                    while matches!(bytes.get(at), Some(b' ' | b'\t' | b'\n')) {
                        at += 1;
                    }
                }
                _ => return false,
            },
            _ => at += 1,
        }
    }
    true
}

/// Whether a `cfg( .. )` group holds exactly one configuration predicate (#1614): an option
/// `name` or `name = "value"`, `all( .. )` or `any( .. )` of a comma list, or `not( .. )` of
/// one. Anything else isn't proved to be the `meta` the cfg-if macro matches, so the
/// invocation is declined.
fn is_cfg_predicate<'s>(
    group: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let paren = |node: tree_sitter::Node<'_>| {
        node.kind() == "token_tree" && node.child(0).and_then(text) == Some("(")
    };
    // (group, whether it holds a comma list rather than exactly one predicate)
    let mut pending = vec![(group, false)];
    while let Some((group, list)) = pending.pop() {
        let tokens = group_tokens(group, text);
        let (mut at, mut count) = (0, 0);
        while at < tokens.len() {
            if count > 0 {
                if text(tokens[at]) != Some(",") {
                    return false;
                }
                at += 1;
                if at == tokens.len() {
                    if list {
                        break;
                    }
                    return false;
                }
            }
            let name = tokens[at];
            if name.kind() != "identifier" {
                return false;
            }
            let next = tokens.get(at + 1).copied();
            match (text(name), next) {
                (_, Some(eq)) if text(eq) == Some("=") => {
                    if !tokens.get(at + 2).is_some_and(|value| {
                        matches!(value.kind(), "string_literal" | "raw_string_literal")
                            && text(*value).is_some_and(valid_str_literal)
                    }) {
                        return false;
                    }
                    at += 3;
                }
                (Some("all" | "any"), Some(inner)) if paren(inner) => {
                    pending.push((inner, true));
                    at += 2;
                }
                (Some("not"), Some(inner)) if paren(inner) => {
                    pending.push((inner, false));
                    at += 2;
                }
                _ => at += 1,
            }
            count += 1;
        }
        if !list && count != 1 {
            return false;
        }
    }
    true
}

/// The leaf tokens under `node` in source order, string and char literals and comments
/// aside.
fn leaf_texts<'s>(
    node: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> Vec<&'s str> {
    let mut leaves = Vec::new();
    let mut pending = vec![node];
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
}

/// Whether a macro invocation's tokens, string literals aside, hold `mod <name>;`.
fn declares_file_module<'s>(
    invocation: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    leaf_texts(invocation, text)
        .windows(3)
        .any(|w| w[0] == "mod" && w[2] == ";" && w[1] != ";")
}

/// Whether the tokens under `node` invoke `include!` anywhere, in a macro's arguments or a
/// `macro_rules!` body included (#1614).
fn mentions_include<'s>(
    node: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    leaf_texts(node, text)
        .windows(2)
        .any(|w| unraw(w[0]) == "include" && w[1] == "!")
}

/// Whether an item's attributes hold the identifier `path` in their tokens, comments and
/// string literals aside (#1614): a `#[path]` or a `cfg_attr` that could set one, however
/// it is spelled.
fn attributes_name_path<'s>(
    item: tree_sitter::Node<'_>,
    text: &impl Fn(tree_sitter::Node<'_>) -> Option<&'s str>,
) -> bool {
    let mut sibling = item.prev_named_sibling();
    while let Some(node) = sibling {
        match node.kind() {
            "line_comment" | "block_comment" => {}
            "attribute_item" => {
                if leaf_texts(node, text)
                    .iter()
                    .any(|leaf| unraw(leaf) == "path")
                {
                    return true;
                }
            }
            _ => break,
        }
        sibling = node.prev_named_sibling();
    }
    false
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

/// An independent `cfg_if!` reader for the equivalence tests (#1614). It copies the invocation
/// into an owned token tree and reads the `cfg-if` form by recursive descent over slices, then
/// parses each branch with a plain parser and reads its item lists recursively.
#[cfg(test)]
mod oracle_cfg_if {
    use super::{
        CFG_IF_PATHS, MAX_CFG_IF_BRANCH_BYTES, MAX_CFG_IF_BRANCHES, MAX_CFG_IF_DEPTH,
        MAX_CFG_IF_INLINE_BYTES, ModRef, path_attribute, unraw,
    };
    use tree_sitter::Node;

    enum Tok {
        Leaf {
            text: String,
            literal: bool,
            identifier: bool,
            string: bool,
        },
        Group {
            open: String,
            close: String,
            inner: Vec<Tok>,
            /// The bytes between its delimiters.
            span: (usize, usize),
        },
    }

    fn is(token: &Tok, want: &str) -> bool {
        matches!(token, Tok::Leaf { text, .. } if text == want)
    }

    fn group<'t>(token: &'t Tok, want: &str) -> Option<(&'t [Tok], (usize, usize))> {
        match token {
            Tok::Group {
                open, inner, span, ..
            } if open == want => Some((inner, *span)),
            _ => None,
        }
    }

    fn text<'s>(node: Node<'_>, source: &'s [u8]) -> &'s str {
        std::str::from_utf8(&source[node.byte_range()]).unwrap_or_default()
    }

    fn copy(node: Node<'_>, source: &[u8]) -> Tok {
        if node.kind() != "token_tree" {
            return Tok::Leaf {
                text: text(node, source).to_owned(),
                literal: matches!(
                    node.kind(),
                    "string_literal" | "raw_string_literal" | "char_literal"
                ),
                identifier: node.kind() == "identifier",
                string: matches!(node.kind(), "string_literal" | "raw_string_literal"),
            };
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        let (Some(first), Some(last)) = (children.first(), children.last()) else {
            unreachable!("a token tree has its delimiters");
        };
        Tok::Group {
            open: text(*first, source).to_owned(),
            close: text(*last, source).to_owned(),
            inner: children[1..children.len() - 1]
                .iter()
                .filter(|child| {
                    !child.kind().ends_with("comment") || role(**child, source) != Role::Plain
                })
                .map(|child| copy(*child, source))
                .collect(),
            span: (first.end_byte(), last.start_byte()),
        }
    }

    fn too_long(inline: &[String]) -> bool {
        !inline.is_empty() && inline.join("/").len() + 1 > MAX_CFG_IF_INLINE_BYTES
    }

    fn arguments(invocation: Node<'_>) -> Option<Node<'_>> {
        (0..invocation.child_count())
            .filter_map(|index| invocation.child(index))
            .find(|child| child.kind() == "token_tree")
    }

    pub(super) fn read(
        invocation: Node<'_>,
        source: &[u8],
        inline: &[String],
        depth: usize,
    ) -> Option<Vec<ModRef>> {
        let mut seen = 0;
        counted(invocation, source, inline, depth, &mut seen)
    }

    /// Reads an invocation, counting its branches and its nested invocations' in `seen`.
    fn counted(
        invocation: Node<'_>,
        source: &[u8],
        inline: &[String],
        depth: usize,
        seen: &mut usize,
    ) -> Option<Vec<ModRef>> {
        if depth >= MAX_CFG_IF_DEPTH || invocation.has_error() || too_long(inline) {
            return None;
        }
        let Tok::Group { inner, .. } = copy(arguments(invocation)?, source) else {
            return None;
        };
        let mut spans = Vec::new();
        conditional(&inner, &mut spans)?;
        *seen += spans.len();
        if *seen > MAX_CFG_IF_BRANCHES {
            return None;
        }
        if spans
            .iter()
            .any(|(start, end)| end - start > MAX_CFG_IF_BRANCH_BYTES)
        {
            return None;
        }
        let mut refs = Vec::new();
        for (start, end) in spans {
            let branch = &source[start..end];
            let mut parser = crate::measured_parse::parser();
            parser
                .set_language(&tree_sitter_rust::LANGUAGE.into())
                .unwrap();
            let tree = parser.parse(branch, None)?;
            let leaves = leaves(tree.root_node(), branch);
            if tree.root_node().has_error()
                || leaves
                    .windows(2)
                    .any(|w| unraw(&w[0]) == "include" && w[1] == "!")
            {
                return None;
            }
            list(
                tree.root_node(),
                branch,
                inline,
                depth,
                true,
                &mut refs,
                seen,
            )?;
        }
        Some(refs)
    }

    fn conditional(tokens: &[Tok], spans: &mut Vec<(usize, usize)>) -> Option<()> {
        let [keyword, hash, condition, body, rest @ ..] = tokens else {
            return None;
        };
        if !is(keyword, "if") || !is(hash, "#") || !cfg(group(condition, "[")?.0) {
            return None;
        }
        spans.push(group(body, "{")?.1);
        match rest {
            [] => Some(()),
            [keyword, last] if is(keyword, "else") && group(last, "{").is_some() => {
                spans.push(group(last, "{")?.1);
                Some(())
            }
            [keyword, rest @ ..] if is(keyword, "else") => conditional(rest, spans),
            _ => None,
        }
    }

    fn cfg(condition: &[Tok]) -> bool {
        matches!(condition, [name, predicate] if is(name, "cfg")
            && group(predicate, "(").is_some_and(|(inner, _)| predicates(inner, false)))
    }

    /// Whether a literal is a `str` literal rustc accepts, read char by char.
    pub(super) fn str_literal(text: &str) -> bool {
        if let Some(rest) = text.strip_prefix('r') {
            let Some(open) = rest.find('"') else {
                return false;
            };
            let (hashes, body) = rest.split_at(open);
            return hashes.chars().all(|c| c == '#')
                && body.len() >= 2 + hashes.len()
                && body.ends_with(&format!("\"{hashes}"))
                && !body.contains('\r');
        }
        let Some(body) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) else {
            return false;
        };
        let mut chars = body.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\r' => return false,
                '\\' => match chars.next() {
                    Some('n' | 'r' | 't' | '\\' | '0' | '\'' | '"') => {}
                    Some('x') => {
                        let high = chars.next().and_then(|c| c.to_digit(16));
                        let low = chars.next().and_then(|c| c.to_digit(16));
                        match (high, low) {
                            (Some(high), Some(_)) if high < 8 => {}
                            _ => return false,
                        }
                    }
                    Some('u') => {
                        if chars.next() != Some('{') {
                            return false;
                        }
                        let mut digits = String::new();
                        loop {
                            match chars.next() {
                                Some('}') => break,
                                Some(c) => digits.push(c),
                                None => return false,
                            }
                        }
                        let hex: String = digits.chars().filter(|c| *c != '_').collect();
                        if digits.starts_with('_')
                            || hex.is_empty()
                            || hex.len() > 6
                            || !hex.chars().all(|c| c.is_ascii_hexdigit())
                            || u32::from_str_radix(&hex, 16)
                                .ok()
                                .and_then(char::from_u32)
                                .is_none()
                        {
                            return false;
                        }
                    }
                    Some('\n') => {
                        while matches!(chars.peek(), Some(' ' | '\t' | '\n')) {
                            chars.next();
                        }
                    }
                    _ => return false,
                },
                _ => {}
            }
        }
        true
    }

    fn identifier(token: &Tok) -> bool {
        matches!(
            token,
            Tok::Leaf {
                identifier: true,
                ..
            }
        )
    }

    /// A comma list of configuration predicates (`list`), or exactly one.
    fn predicates(tokens: &[Tok], list: bool) -> bool {
        let mut rest = tokens;
        let mut count = 0;
        while !rest.is_empty() {
            if count > 0 {
                let [comma, tail @ ..] = rest else {
                    return false;
                };
                if !is(comma, ",") {
                    return false;
                }
                rest = tail;
                if rest.is_empty() {
                    return list;
                }
            }
            rest = match rest {
                [
                    name,
                    eq,
                    Tok::Leaf {
                        text, string: true, ..
                    },
                    tail @ ..,
                ] if identifier(name) && is(eq, "=") && str_literal(text) => tail,
                [name, eq, ..] if identifier(name) && is(eq, "=") => return false,
                [name, inner, tail @ ..]
                    if (is(name, "all") || is(name, "any")) && group(inner, "(").is_some() =>
                {
                    if !predicates(group(inner, "(").unwrap().0, true) {
                        return false;
                    }
                    tail
                }
                [name, inner, tail @ ..] if is(name, "not") && group(inner, "(").is_some() => {
                    if !predicates(group(inner, "(").unwrap().0, false) {
                        return false;
                    }
                    tail
                }
                [name, tail @ ..] if identifier(name) => tail,
                _ => return false,
            };
            count += 1;
        }
        list || count == 1
    }

    /// What a node is to attribute placement.
    #[derive(PartialEq)]
    enum Role {
        Inner,
        Outer,
        Plain,
        Item,
    }

    fn role(node: Node<'_>, source: &[u8]) -> Role {
        let body = text(node, source);
        match node.kind() {
            "inner_attribute_item" => Role::Inner,
            "attribute_item" => Role::Outer,
            "line_comment" | "block_comment" => {
                if body.starts_with("//!") || body.starts_with("/*!") {
                    Role::Inner
                } else if body.starts_with("///") && !body.starts_with("////")
                    || body.starts_with("/**")
                        && !body.starts_with("/***")
                        && !body.starts_with("/**/")
                {
                    Role::Outer
                } else {
                    Role::Plain
                }
            }
            _ => Role::Item,
        }
    }

    /// Inner attributes only before anything else, and never at a branch's root; no outer
    /// attribute without the item after it.
    fn placed(node: Node<'_>, source: &[u8], root: bool) -> bool {
        let roles: Vec<Role> = (0..node.named_child_count())
            .filter_map(|index| node.named_child(index as u32))
            .map(|child| role(child, source))
            .filter(|role| *role != Role::Plain)
            .collect();
        let inner = roles
            .iter()
            .take_while(|role| **role == Role::Inner)
            .count();
        (!root || inner == 0)
            && !roles[inner..].contains(&Role::Inner)
            && roles.last() != Some(&Role::Outer)
    }

    /// Items other than modules and macro invocations.
    const OTHER_ITEMS: [&str; 15] = [
        "attribute_item",
        "inner_attribute_item",
        "foreign_mod_item",
        "struct_item",
        "union_item",
        "enum_item",
        "type_item",
        "function_item",
        "impl_item",
        "trait_item",
        "use_declaration",
        "extern_crate_declaration",
        "static_item",
        "const_item",
        "macro_definition",
    ];

    fn named(node: Node<'_>) -> Vec<Node<'_>> {
        (0..node.named_child_count())
            .filter_map(|index| node.named_child(index as u32))
            .filter(|child| !child.kind().ends_with("comment"))
            .collect()
    }

    /// One item list of a branch: the branch itself, or an inline module's body in it.
    fn list(
        node: Node<'_>,
        source: &[u8],
        inline: &[String],
        depth: usize,
        root: bool,
        refs: &mut Vec<ModRef>,
        seen: &mut usize,
    ) -> Option<()> {
        if !placed(node, source, root) {
            return None;
        }
        let items = named(node);
        for item in items {
            match item.kind() {
                "mod_item" => {
                    let name = text(item.child_by_field_name("name")?, source);
                    let read =
                        |node: Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
                    if names_path(item, source) || path_attribute(item, &read) != Ok(None) {
                        return None;
                    }
                    match item.child_by_field_name("body") {
                        None => refs.push(ModRef::Conventional {
                            inline: inline.to_vec(),
                            name: unraw(name).to_owned(),
                        }),
                        Some(body) => {
                            let nested: Vec<String> = inline
                                .iter()
                                .cloned()
                                .chain([unraw(name).to_owned()])
                                .collect();
                            let inner_path = named(body).into_iter().any(|node| {
                                node.kind() == "inner_attribute_item"
                                    && leaves(node, source)
                                        .iter()
                                        .any(|leaf| unraw(leaf) == "path")
                            });
                            if too_long(&nested) || inner_path {
                                return None;
                            }
                            list(body, source, &nested, depth, false, refs, seen)?;
                        }
                    }
                }
                "macro_invocation" => {
                    let open = arguments(item)?.child(0)?;
                    if text(open, source) != "{"
                        && !item.next_sibling().is_some_and(|next| next.kind() == ";")
                    {
                        return None;
                    }
                    invoke(item, source, inline, depth, refs, seen)?;
                }
                "expression_statement" => {
                    let [invocation] = named(item)[..] else {
                        return None;
                    };
                    if invocation.kind() != "macro_invocation" {
                        return None;
                    }
                    invoke(invocation, source, inline, depth, refs, seen)?;
                }
                "impl_item" if item.child_by_field_name("body").is_none() => return None,
                // A free `const`, `static` or `type` needs its `=`.
                "const_item" | "static_item" | "type_item"
                    if !(0..item.child_count())
                        .filter_map(|index| item.child(index))
                        .any(|child| child.kind() == "=") =>
                {
                    return None;
                }
                "macro_definition" if declares(&leaves(item, source)) => return None,
                kind if OTHER_ITEMS.contains(&kind) => {
                    if hides_module(item, source) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn include(invocation: Node<'_>, source: &[u8]) -> bool {
        invocation.child_by_field_name("macro").is_some_and(|name| {
            matches!(
                text(name, source),
                "include" | "std::include" | "core::include"
            )
        })
    }

    /// A macro item of a branch: a nested `cfg_if!` is read; any other is followed only when
    /// it names no module.
    fn invoke(
        invocation: Node<'_>,
        source: &[u8],
        inline: &[String],
        depth: usize,
        refs: &mut Vec<ModRef>,
        seen: &mut usize,
    ) -> Option<()> {
        if include(invocation, source) {
            return None;
        }
        let name: String = invocation
            .child_by_field_name("macro")
            .map(|name| text(name, source))
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if CFG_IF_PATHS.contains(&name.as_str()) {
            // A nested `cfg_if!` that isn't followed leaves the branch to the limit.
            refs.extend(counted(invocation, source, inline, depth + 1, seen)?);
            return Some(());
        }
        (!holds_file_module(invocation, source)).then_some(())
    }

    /// Whether an item that isn't a module declares a file module somewhere inside it: in a
    /// block, under a `path` it can't read, or in a macro (or names an `include!`).
    fn hides_module(node: Node<'_>, source: &[u8]) -> bool {
        named(node).into_iter().any(|child| match child.kind() {
            "mod_item" => {
                let read = |node: Node<'_>| std::str::from_utf8(&source[node.byte_range()]).ok();
                child.child_by_field_name("name").is_none()
                    || names_path(child, source)
                    || path_attribute(child, &read).is_err()
                    || child
                        .child_by_field_name("body")
                        .is_none_or(|body| hides_module(body, source))
            }
            "macro_invocation" => include(child, source) || holds_file_module(child, source),
            "macro_definition" => declares(&leaves(child, source)),
            _ => hides_module(child, source),
        })
    }

    /// The leaf token texts under `node`, in order, literals and comments aside.
    fn leaves(node: Node<'_>, source: &[u8]) -> Vec<String> {
        if matches!(
            node.kind(),
            "string_literal" | "raw_string_literal" | "char_literal"
        ) || node.kind().ends_with("comment")
        {
            return Vec::new();
        }
        if node.child_count() == 0 {
            return vec![text(node, source).to_owned()];
        }
        (0..node.child_count())
            .filter_map(|index| node.child(index))
            .flat_map(|child| leaves(child, source))
            .collect()
    }

    /// `mod <name> ;` among leaf tokens.
    fn declares(leaves: &[String]) -> bool {
        leaves
            .windows(3)
            .any(|w| w[0] == "mod" && w[2] == ";" && w[1] != ";")
    }

    /// Whether the attributes before an item name `path` anywhere in their tokens.
    fn names_path(item: Node<'_>, source: &[u8]) -> bool {
        let mut before = item.prev_named_sibling();
        while let Some(node) = before {
            if node.kind() == "attribute_item"
                && leaves(node, source)
                    .iter()
                    .any(|leaf| unraw(leaf) == "path")
            {
                return true;
            }
            if !matches!(
                node.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            ) {
                return false;
            }
            before = node.prev_named_sibling();
        }
        false
    }

    /// `mod <name> ;` among a macro's argument tokens, delimiters included and literals aside.
    fn holds_file_module(invocation: Node<'_>, source: &[u8]) -> bool {
        fn leaves<'t>(token: &'t Tok, out: &mut Vec<&'t str>) {
            match token {
                Tok::Leaf { literal: true, .. } => {}
                Tok::Leaf { text, .. } => out.push(text),
                Tok::Group {
                    open, close, inner, ..
                } => {
                    out.push(open);
                    inner.iter().for_each(|token| leaves(token, out));
                    out.push(close);
                }
            }
        }
        let Some(arguments) = arguments(invocation) else {
            return false;
        };
        let tokens = copy(arguments, source);
        let mut out = Vec::new();
        leaves(&tokens, &mut out);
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
        let actual = build(false)
            .finish(&mut |path: &str| {
                files
                    .iter()
                    .find(|(file, _)| *file == path)
                    .map(|(_, source)| source.as_bytes().to_vec())
                    .ok_or_else(|| anyhow::anyhow!("{path} not captured"))
            })
            .expect("the queued sources read again");
        assert_eq!(
            actual.owners, expected.owners,
            "Cargo continuation matches original finish"
        );
        actual
    }

    /// A document's module references with every `cfg_if!` branch read, as the continuation
    /// reads them.
    fn read_document(source: &[u8]) -> FileModules {
        let mut deferred = Vec::new();
        let modules = module_refs(source, &mut CfgIf::Defer(&mut deferred)).expect("parses");
        let mut files = BTreeMap::from([("f".to_owned(), modules)]);
        let mut expansion = CfgIfExpansion {
            jobs: cfg_if_jobs("f", deferred),
            document: None,
        };
        while expand_step(&mut expansion, &mut files, &mut |_: &str| {
            Ok(source.to_vec())
        })
        .unwrap()
        {}
        files.remove("f").expect("the document")
    }

    /// The source read for a continuation with no queued document.
    fn no_source(path: &str) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("{path} was not queued")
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
            if let Some(targets) = cursor.advance(&mut no_source).unwrap() {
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
cfg_if!(if #[cfg(all(unix, feature = \"x\", not(any(test, doc)), any(), all(),))] { mod paren; });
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
            "cfg_if! { if #[cfg(unix)] { mod a; }",
            "fn f() { cfg_if! { if #[cfg(unix)] { mod a; } } }",
            "foo::cfg_if! { if #[cfg(unix)] { mod a; } }",
            "cfg_if::cfg_if::cfg_if! { if #[cfg(unix)] { mod a; } }",
            "#[path = \"x\"] mod m { cfg_if! { if #[cfg(unix)] { mod a; } } }",
            // A branch must be Rust items: anything else isn't the cfg-if form (#1632 review).
            "cfg_if! { if #[cfg(unix)] { let x = 0; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { use ; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { fn f(); mod a; } }",
            "cfg_if! { if #[cfg(unix)] { include!(\"x.rs\"); mod a; } }",
            // #1632 review: a comment can't hide a `path`, and an `include!` anywhere in a
            // branch, nested `cfg_if!` or macro body included, stays the limit.
            "cfg_if! { if #[cfg(unix)] { #[path /* note */ = \"x/a.rs\"] mod a; } }",
            "cfg_if! { if #[cfg(unix)] { #[cfg_attr(unix, /* x */ path = \"x/a.rs\")] mod a; } }",
            "cfg_if! { if #[cfg(unix)] { cfg_if! { if #[cfg(unix)] { include!(\"extra.rs\"); } } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { macro_rules! m { () => { include!(\"x.rs\"); } } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { fn f() { std::include!(\"x.rs\"); } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { cfg_if! { if #[cfg(unix)] { fn f() {} } else } mod a; } }",
            // #1632 review: the predicate must be one cfg predicate, and a module a branch's
            // `macro_rules!` declares stays the limit.
            "cfg_if! { if #[cfg(unix windows)] { mod a; } }",
            // A cfg value must be a `str` literal rustc accepts (#1632 hold).
            "cfg_if! { if #[cfg(feature = \"\\q\")] { mod a; } }",
            "cfg_if! { if #[cfg(feature = \"\\x80\")] { mod a; } }",
            "cfg_if! { if #[cfg(feature = \"\\u{D800}\")] { mod a; } }",
            "cfg_if! { if #[cfg(feature = b\"x\")] { mod a; } }",
            // A free `const`, `static` or `type` without its `=` is no item rustc takes.
            "cfg_if! { if #[cfg(unix)] { const N: u8; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { static N: u8; mod a; } }",
            // `$( $item )*` takes no inner attribute at a branch's root (#1632 review).
            "cfg_if! { if #[cfg(unix)] { #![allow(dead_code)] mod a; } }",
            // Inner doc comments are inner attributes, and inner attributes open a body only.
            "cfg_if! { if #[cfg(unix)] { /*! inner docs */ mod a; } }",
            "cfg_if! { if #[cfg(unix)] { //! inner docs\n mod a; } }",
            "cfg_if! { if #[cfg(unix)] { mod m { fn f() {} #![allow(dead_code)] mod a; } } }",
            "cfg_if! { if #[cfg(unix)] { mod m { mod a; //! late\n } } }",
            "cfg_if! { if #[cfg(unix)] { mod a; /// dangling\n } }",
            // A doc comment in the header is an attribute token, not a comment (#1632 review).
            "cfg_if! { if /*! docs */ #[cfg(unix)] { mod a; } }",
            "cfg_if! { if #[cfg(//! docs\n unix)] { mod a; } }",
            "cfg_if! { if #[cfg(unix)] /// docs\n { mod a; } }",
            "cfg_if! { if #[cfg(all(/** d */ unix))] { mod a; } }",
            "cfg_if! { if #[/** d */ cfg(unix)] { mod a; } }",
            "cfg_if! { if #[cfg(unix,)] { mod a; } }",
            "cfg_if! { if #[cfg(not())] { mod a; } }",
            "cfg_if! { if #[cfg(not(unix, windows))] { mod a; } }",
            "cfg_if! { if #[cfg(feature = x)] { mod a; } }",
            "cfg_if! { if #[cfg(foo(bar))] { mod a; } }",
            "cfg_if! { if #[cfg(all(unix windows))] { mod a; } }",
            "cfg_if! { if #[cfg(unix)] { macro_rules! declare { () => { mod a; } } declare!(); } }",
            "cfg_if! { if #[cfg(unix)] { fn f() { macro_rules! m { () => { mod a; } } } } }",
            "cfg_if! { if #[cfg(unix)] { x; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { ; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { { } mod a; } }",
            "cfg_if! { if #[cfg(unix)] { impl X; mod a; } }",
            "cfg_if! { if #[cfg(unix)] { use x mod a; } }",
            "cfg_if! { if #[cfg(unix)] { other!(x) mod a; } }",
            "cfg_if! { if #[cfg(unix)] { mod a; #[cfg(x)] } }",
            "cfg_if! { if #[cfg(unix)] { pub mod a; pub } }",
        ] {
            let found = cfg_if_targets(lib, &["src/a.rs", "src/m/a.rs", "src/x/a.rs"]);
            assert_eq!(of(&found, "src/lib.rs"), None, "{lib}");
            assert_eq!(of(&found, "src/a.rs"), None, "{lib}");
            assert_eq!(of(&found, "tests/t.rs"), None, "{lib}");
        }
        // Valid escapes in a cfg value are followed.
        let found = cfg_if_targets(
            "cfg_if! { if #[cfg(feature = \"a\\\"b\\u{1F600}\\x7f\\n\\\n   c\")] { mod a; } \
             else if #[cfg(feature = r#\"x\"y\"#)] { mod a; } }",
            &["src/a.rs"],
        );
        assert_eq!(of(&found, "src/a.rs"), owned("lib", "src/lib.rs"));
        // Plain comments anywhere in the header are only comments.
        let found = cfg_if_targets(
            "cfg_if! { /* a */ if /* b */ #[/* c */ cfg(all(/* d */ unix, // e\n windows))] \
             // f\n { mod a; } /**/ else /*** g */ { mod a; } }",
            &["src/a.rs"],
        );
        assert_eq!(of(&found, "src/a.rs"), owned("lib", "src/lib.rs"));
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
        fn array() -> Array<{ 1 }> { loop {} }
        extern \"C\" { fn c(); }
        unsafe extern \"C\" fn d() {}
        async fn e() {}
        macro_rules! m { () => {}; }
        m!();
        thread_local! { static X: u8 = 0; }
        mod a;
        mod inner { #![allow(dead_code)] mod b; }
        mod documented {
            //! Module docs open the body.
            /*! And a block one. */
            // A plain comment.
            #![allow(unused)]
            /// An item's docs.
            mod c;
        }
    }
}
";
        let found = cfg_if_targets(lib, &["src/a.rs", "src/inner/b.rs", "src/documented/c.rs"]);
        for path in [
            "src/lib.rs",
            "src/a.rs",
            "src/inner/b.rs",
            "src/documented/c.rs",
        ] {
            assert_eq!(of(&found, path), owned("lib", "src/lib.rs"), "{path}");
        }
        assert_eq!(of(&found, "tests/t.rs"), owned("test", "tests/t.rs"));
    }

    /// #1632 hold: a branch larger than `MAX_CFG_IF_BRANCH_BYTES` would not fit one advance,
    /// so its invocation keeps the limit; one at the cap is followed. A queued document is read
    /// again through the caller, and a failed read fails the continuation, never a guess.
    #[test]
    fn a_branch_over_the_byte_cap_keeps_the_limit_and_sources_are_read_again() {
        // The dense shape Prime timed: one `const` array of `0,` elements, the branch exactly
        // `size` bytes.
        let branch = |size: usize| {
            let elements = (size - 48) / 2;
            let body = format!(
                " mod a; const A: [u8; {elements}] = [{}];",
                "0,".repeat(elements)
            );
            let pad = size - body.len();
            format!(
                "cfg_if! {{ if #[cfg(unix)] {{{body}{}}} }}",
                " ".repeat(pad)
            )
        };
        for (size, followed) in [
            (MAX_CFG_IF_BRANCH_BYTES, true),
            (MAX_CFG_IF_BRANCH_BYTES + 1, false),
        ] {
            let lib = branch(size);
            let found = cfg_if_targets(&lib, &["src/a.rs"]);
            let expected = followed.then(|| ("lib".to_owned(), "src/lib.rs".to_owned()));
            assert_eq!(of(&found, "src/a.rs"), expected, "{size}");
            assert_eq!(
                of(&found, "tests/t.rs"),
                followed.then(|| ("test".to_owned(), "tests/t.rs".to_owned())),
                "{size}"
            );
        }
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        assert!(builder.add_document("src/lib.rs", b"cfg_if! { if #[cfg(unix)] { mod a; } }"));
        builder.add_document("src/a.rs", b"");
        let failed = builder.finish(&mut |path: &str| anyhow::bail!("{path} changed"));
        assert!(failed.is_err(), "a failed read fails the continuation");
    }

    /// #1632 review: across many documents, the queue's peak bytes grow with the number of
    /// queued branches, never with the documents' sizes, so the Sources phase retains no source.
    #[test]
    fn the_cfg_if_queue_holds_no_source_bytes_across_documents() {
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut peaks = Vec::new();
        for filler in [0, 64 * 1024] {
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            let mut peak = 0;
            for document in 0..64 {
                let source = format!(
                    "cfg_if! {{ if #[cfg(unix)] {{ mod a{document}; }} }}\n// {}\n",
                    "x".repeat(filler)
                );
                assert!(builder.add_document(&format!("src/m{document}.rs"), source.as_bytes()));
                peak = peak.max(builder.queued_bytes());
                assert!(builder.queued_bytes() >= builder.measured_queue_heap());
            }
            peaks.push(peak);
        }
        assert_eq!(
            peaks[0], peaks[1],
            "queued bytes don't depend on document size"
        );
        assert!(
            peaks[1] < 64 * 512,
            "{} bytes queued for 64 documents",
            peaks[1]
        );
    }

    /// #1632 hold: a document's bytes are read and authenticated once for all its branches,
    /// not once a branch: 64 tiny branches in a 1 MiB file read it once.
    #[test]
    fn a_document_is_read_once_for_all_its_cfg_if_branches() {
        let invocations = 4;
        let per_invocation = MAX_CFG_IF_BRANCHES;
        let mut lib = String::new();
        let mut files = Vec::new();
        for invocation in 0..invocations {
            lib.push_str(&format!(
                "cfg_if! {{ if #[cfg(i{invocation}b0)] {{ mod m{invocation}_0; }}"
            ));
            for branch in 1..per_invocation {
                lib.push_str(&format!(
                    " else if #[cfg(i{invocation}b{branch})] {{ mod m{invocation}_{branch}; }}"
                ));
            }
            lib.push_str(" }\n");
            files
                .extend((0..per_invocation).map(|branch| format!("src/m{invocation}_{branch}.rs")));
        }
        lib.push_str(&format!("// {}\n", "x".repeat((1 << 20) - lib.len() - 4)));
        assert_eq!(lib.len(), 1 << 20);
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        assert!(builder.add_document("src/lib.rs", lib.as_bytes()));
        for file in &files {
            builder.add_document(file, b"");
        }
        let (mut reads, mut read_bytes) = (0, 0);
        let targets = builder
            .finish(&mut |path: &str| {
                assert_eq!(path, "src/lib.rs");
                reads += 1;
                read_bytes += lib.len();
                Ok(lib.as_bytes().to_vec())
            })
            .unwrap();
        assert_eq!((reads, read_bytes), (1, 1 << 20));
        assert_eq!(files.len(), 64);
        for file in &files {
            assert_eq!(of(&targets, file), owned("lib", "src/lib.rs"), "{file}");
        }
    }

    /// #1632 hold: an invocation with more than `MAX_CFG_IF_BRANCHES` branches, nested ones
    /// included, or a document with more than `MAX_CFG_IF_INVOCATIONS` invocations, keeps the
    /// limit, so a document's branch advances stay bounded.
    #[test]
    fn the_branch_and_invocation_caps_keep_the_limit() {
        let chain = |count: usize| {
            let mut text = "cfg_if! { if #[cfg(b0)] { mod a; }".to_owned();
            for branch in 1..count {
                text.push_str(&format!(" else if #[cfg(b{branch})] {{ mod a; }}"));
            }
            text + " }\n"
        };
        let nested = |inner: usize| {
            format!(
                "cfg_if! {{ if #[cfg(outer)] {{ {} }} }}\n",
                chain(inner).trim_end()
            )
        };
        for (lib, followed) in [
            (chain(MAX_CFG_IF_BRANCHES), true),
            (chain(MAX_CFG_IF_BRANCHES + 1), false),
            (nested(MAX_CFG_IF_BRANCHES - 1), true),
            (nested(MAX_CFG_IF_BRANCHES), false),
            (chain(1).repeat(MAX_CFG_IF_INVOCATIONS), true),
            (chain(1).repeat(MAX_CFG_IF_INVOCATIONS + 1), false),
        ] {
            let found = cfg_if_targets(&lib, &["src/a.rs"]);
            let expected = followed.then(|| ("lib".to_owned(), "src/lib.rs".to_owned()));
            assert_eq!(of(&found, "src/a.rs"), expected, "{lib}");
            assert_eq!(of(&found, "src/lib.rs"), expected, "{lib}");
        }
    }

    /// #1632 hold: Prime's shape, 16 invocations of 16 branches under 120 one-byte inline
    /// module names, shares each inline path and the document path instead of cloning them per
    /// branch; the charged queue bytes cover the measured heap and stay near 20 KiB a document,
    /// and once the queue's cap is reached later documents keep the limit.
    #[test]
    fn the_cfg_if_queue_charges_its_heap_and_declines_past_its_cap() {
        let document = |index: usize| {
            let mut text = "mod m { ".repeat(120);
            for invocation in 0..MAX_CFG_IF_INVOCATIONS {
                text.push_str(&format!(
                    "cfg_if! {{ if #[cfg(d{index}i{invocation}b0)] {{ mod a; }}"
                ));
                for branch in 1..MAX_CFG_IF_BRANCHES {
                    text.push_str(&format!(" else if #[cfg(b{branch})] {{ mod a; }}"));
                }
                text.push_str(" }\n");
            }
            text + &"} ".repeat(120)
        };
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        assert!(builder.add_document("src/m0.rs", document(0).as_bytes()));
        let one = builder.queued_bytes();
        assert!(
            one >= builder.measured_queue_heap(),
            "{one} charged under the heap"
        );
        assert!(one < 32 * 1024, "{one} bytes queued for one document");
        // A cap of three documents: the fourth and later keep the limit, never queued.
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        builder.queue_cap = 3 * one;
        for index in 0..6 {
            let path = format!("src/m{index}.rs");
            let queued = builder.add_document(&path, document(index).as_bytes());
            assert_eq!(queued, index < 3, "{path}");
            assert_eq!(builder.files[&path].uncertain, index >= 3, "{path}");
            assert!(builder.queued_bytes() <= builder.queue_cap);
            assert!(builder.queued_bytes() >= builder.measured_queue_heap());
        }
        // Ownership at the cap, end to end (the oracle reads at once, so equivalence covers
        // uncapped fixtures only): a document declined by a full queue is uncertain and leaves
        // its package untargeted; with room, both documents' modules are followed.
        let module = "cfg_if! { if #[cfg(unix)] { mod a; } }";
        let files = [
            ("src/lib.rs", "mod m0; mod m1;"),
            ("src/m0.rs", module),
            ("src/m1.rs", module),
            ("src/m0/a.rs", ""),
            ("src/m1/a.rs", ""),
        ];
        let mut sizes = CargoTargetsBuilder::from_native_config(&config);
        sizes.add_document("src/m0.rs", module.as_bytes());
        let per_document = sizes.queued_bytes();
        for (cap, followed) in [(per_document, false), (2 * per_document, true)] {
            let mut builder = CargoTargetsBuilder::from_native_config(&config);
            builder.queue_cap = cap;
            for (path, text) in files {
                builder.add_document(path, text.as_bytes());
            }
            let targets = builder
                .finish(&mut |path: &str| {
                    Ok(files
                        .iter()
                        .find(|(file, _)| *file == path)
                        .expect("a queued document")
                        .1
                        .as_bytes()
                        .to_vec())
                })
                .unwrap();
            let expected = followed.then(|| ("lib".to_owned(), "src/lib.rs".to_owned()));
            for path in ["src/lib.rs", "src/m0/a.rs", "src/m1/a.rs"] {
                assert_eq!(of(&targets, path), expected, "cap {cap}: {path}");
            }
        }
    }

    /// #1632 hold: Prime's malformed branches, which pass the outer macro parser, are reparsed
    /// within the branch's deterministic allocator budget and keep the limit; the operator run
    /// is stopped by that budget rather than recovered to its end, and a clean dense branch at
    /// the byte cap stays well inside it.
    #[test]
    fn branch_reparses_stop_at_their_deterministic_budget() {
        let fill = |pattern: &str| {
            let mut body = "mod a;\n".to_owned();
            body.push_str(&pattern.repeat((MAX_CFG_IF_BRANCH_BYTES - body.len()) / pattern.len()));
            body
        };
        for (name, pattern) in [
            ("balanced recovery A", "[ ( { } = ) + ] * "),
            ("balanced recovery B", "{ } = ( ) + [ ] * "),
            ("operators", "= + * & / => -> @ % "),
            ("incomplete fn", "fn f ( ) { let = + * } "),
            ("incomplete const", "const X: T = + * ; "),
            ("expression chain", "a = b + c * "),
            ("incomplete path", "a::<T> + * b::<T> "),
            ("incomplete array", "[ 0 0 0 - + * ] "),
            ("dense attributes", "#[a]"),
            ("angle runs", "< T > = + * "),
        ] {
            let lib = format!("cfg_if! {{ if #[cfg(unix)] {{{}}} }}", fill(pattern));
            let found = cfg_if_targets(&lib, &["src/a.rs"]);
            assert_eq!(of(&found, "src/a.rs"), None, "{name}");
            assert_eq!(of(&found, "tests/t.rs"), None, "{name}");
        }
        let operators = fill("= + * & / => -> @ % ");
        assert!(matches!(
            crate::measured_parse::parse_within(
                &operators,
                branch_parse_limit(operators.len()),
                None
            )
            .unwrap(),
            crate::measured_parse::Parse::Beyond
        ));
        let elements = (MAX_CFG_IF_BRANCH_BYTES - 48) / 2;
        let dense = format!(
            " mod a; const A: [u8; {elements}] = [{}];",
            "0,".repeat(elements)
        );
        // A clean branch at the cap parses with half the budget to spare.
        let crate::measured_parse::Parse::Tree(tree) =
            crate::measured_parse::parse_within(&dense, branch_parse_limit(dense.len()) / 2, None)
                .unwrap()
        else {
            panic!("a clean branch at the cap is within half the branch budget");
        };
        assert!(!tree.root_node().has_error());
    }

    /// #1632 hold: a cfg value is checked as rustc reads a `str` literal. The two readers
    /// agree with each other and with this fixed table.
    #[test]
    fn cfg_values_are_checked_as_rustc_reads_str_literals() {
        for (literal, valid) in [
            (r#""unix""#, true),
            (r#""a\"b\\c\n\r\t\0\'""#, true),
            (r#""\x7f""#, true),
            (r#""\x80""#, false),
            (r#""\x4""#, false),
            (r#""\q""#, false),
            (r#""\u{1F600}""#, true),
            (r#""\u{1_F600}""#, true),
            (r#""\u{_1}""#, false),
            (r#""\u{}""#, false),
            (r#""\u{1234567}""#, false),
            (r#""\u{D800}""#, false),
            (r#""\u{110000}""#, false),
            (r#""\u1234""#, false),
            ("\"a\\\n   b\"", true),
            ("\"a\rb\"", false),
            (r#""a\"#, false),
            (r#"r"x\q""#, true),
            (r##"r#"x"y"#"##, true),
            (r##"r#"x""##, false),
            (r#"b"x""#, false),
            (r#"c"x""#, false),
        ] {
            assert_eq!(valid_str_literal(literal), valid, "{literal}");
            assert_eq!(
                oracle_cfg_if::str_literal(literal),
                valid,
                "oracle: {literal}"
            );
        }
    }

    /// #1632 hold (Decision 0009): adding a document reparses no `cfg_if!` branch, and the
    /// Cargo continuation reparses at most one an advance, so an ~88 KB document with eight
    /// nested levels yields between branches instead of reading them in one step.
    #[test]
    fn each_cfg_if_branch_reparse_takes_its_own_advance() {
        // Eight levels whose outermost branch, holding them all, fits the byte cap.
        let per_level = MAX_CFG_IF_BRANCH_BYTES / MAX_CFG_IF_DEPTH - 120;
        let filler: String = (0..per_level / 60)
            .map(|i| format!("pub fn f{i}(x: u32) -> u32 {{ x.wrapping_mul({i}) + 1 }}\n"))
            .collect();
        let mut source = String::new();
        for level in 0..MAX_CFG_IF_DEPTH {
            source.push_str(&format!(
                "cfg_if::cfg_if! {{ if #[cfg(feature = \"l{level}\")] {{ mod m{level};\n{filler}"
            ));
        }
        source.push_str(&"} }\n".repeat(MAX_CFG_IF_DEPTH));
        assert!(
            source.len() > MAX_CFG_IF_BRANCH_BYTES * 3 / 4
                && source.len() < MAX_CFG_IF_BRANCH_BYTES,
            "{}",
            source.len()
        );
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        let reparses = || CFG_IF_REPARSES.with(|count| count.get());
        let reparsed_bytes = || CFG_IF_REPARSED_BYTES.with(|count| count.get());
        let before = reparses();
        assert!(builder.add_document("src/lib.rs", source.as_bytes()));
        assert_eq!(reparses(), before, "adding a document reparses no branch");
        // The queue keeps the branch's location, not the document's bytes.
        assert!(builder.queued_bytes() >= builder.measured_queue_heap());
        assert!(
            builder.queued_bytes() < 512,
            "{} bytes queued",
            builder.queued_bytes()
        );
        for level in 0..MAX_CFG_IF_DEPTH {
            builder.add_document(&format!("src/m{level}.rs"), b"");
        }
        let mut cursor = builder.into_continuation();
        let mut advances_with_reparse = 0;
        let mut reads = 0;
        let targets = loop {
            let before = reparses();
            let bytes_before = reparsed_bytes();
            let reads_before = reads;
            let done = cursor
                .advance(&mut |path: &str| {
                    // The queue holds no source: the document is read again, once.
                    assert_eq!(path, "src/lib.rs");
                    reads += 1;
                    Ok(source.as_bytes().to_vec())
                })
                .unwrap();
            let taken = reparses() - before;
            assert!(taken <= 1, "{taken} reparses in one advance");
            // Loading the document is an advance of its own, never with a reparse.
            assert!(
                reads - reads_before + taken <= 1,
                "a document load and a reparse share an advance"
            );
            let bytes = reparsed_bytes() - bytes_before;
            assert!(
                bytes <= MAX_CFG_IF_BRANCH_BYTES,
                "{bytes} bytes reparsed in one advance"
            );
            advances_with_reparse += taken;
            if let Some(targets) = done {
                break targets;
            }
        };
        assert_eq!(advances_with_reparse, MAX_CFG_IF_DEPTH);
        assert_eq!(reads, 1, "one read of the document for all its branches");
        for level in 0..MAX_CFG_IF_DEPTH {
            assert_eq!(
                of(&targets, &format!("src/m{level}.rs")),
                owned("lib", "src/lib.rs")
            );
        }
    }

    /// #1632 review: a `cfg_if!` inside an inline module whose attributes name `path`, however
    /// spelled, isn't followed, so neither candidate file of its modules gets a target.
    #[test]
    fn a_cfg_if_under_a_path_overridden_inline_module_stays_the_limit() {
        for (outer, inner) in [
            ("#[path /* note */ = \"alternate\"]", ""),
            ("#[path = \"alternate\"]", ""),
            ("#[cfg_attr(unix, path = \"alternate\")]", ""),
            // An inner attribute moves the module from inside its body (#1632 review).
            ("", "#![path = \"alternate\"]"),
            ("", "#![path /* note */ = \"alternate\"]"),
            ("", "#![cfg_attr(unix, path = \"alternate\")]"),
        ] {
            let lib = format!(
                "{outer} mod outer {{ {inner} cfg_if! {{ if #[cfg(unix)] {{ mod a; }} }} }}"
            );
            let found = cfg_if_targets(&lib, &["src/outer/a.rs", "src/alternate/a.rs"]);
            for path in [
                "src/lib.rs",
                "src/outer/a.rs",
                "src/alternate/a.rs",
                "tests/t.rs",
            ] {
                assert_eq!(of(&found, path), None, "{lib}: {path}");
            }
        }
        // The same inside a branch: an inline module there moved by an inner attribute.
        for inner in [
            "#![path = \"alternate\"]",
            "#![cfg_attr(unix, /* x */ path = \"alternate\")]",
        ] {
            let lib = format!("cfg_if! {{ if #[cfg(unix)] {{ mod outer {{ {inner} mod a; }} }} }}");
            let found = cfg_if_targets(&lib, &["src/outer/a.rs", "src/alternate/a.rs"]);
            for path in [
                "src/lib.rs",
                "src/outer/a.rs",
                "src/alternate/a.rs",
                "tests/t.rs",
            ] {
                assert_eq!(of(&found, path), None, "{lib}: {path}");
            }
        }
        // Without the attribute, the conditional's module is followed.
        let found = cfg_if_targets(
            "mod outer { cfg_if! { if #[cfg(unix)] { mod a; } } }",
            &["src/outer/a.rs"],
        );
        assert_eq!(of(&found, "src/outer/a.rs"), owned("lib", "src/lib.rs"));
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

    /// #1614: the `cfg_if!` reader reparses each branch once per enclosing `cfg_if!` level,
    /// up to `MAX_CFG_IF_DEPTH`, and copies inline paths of at most `MAX_CFG_IF_INLINE_BYTES`,
    /// so a document's read stays linear in its bytes however deep or wide it nests; the Cargo
    /// continuation still takes one module per advance.
    #[test]
    fn the_cfg_if_reader_work_is_linear_in_the_document() {
        let bound = MAX_CFG_IF_DEPTH + MAX_CFG_IF_INLINE_BYTES;
        let work = |source: &str| {
            CFG_IF_WORK.with(|work| work.set(0));
            let modules = read_document(source.as_bytes());
            let used = CFG_IF_WORK.with(|work| work.get());
            assert!(
                used <= bound * source.len(),
                "{used} units over {} bytes",
                source.len()
            );
            modules
        };
        for n in [4, 8, 9, 64, 512] {
            let mut deep = String::new();
            for level in 0..n {
                deep.push_str(&format!("cfg_if! {{ if #[cfg(a)] {{ mod m{level}; "));
            }
            deep.push_str(&"} } ".repeat(n));
            let modules = work(&deep);
            let followed = n <= MAX_CFG_IF_DEPTH;
            assert_eq!(!modules.uncertain, followed, "{n} deep");
            assert_eq!(modules.refs.len(), if followed { n } else { 0 }, "{n} deep");
        }
        for n in [4, 8, MAX_CFG_IF_BRANCHES - 2] {
            let wide = format!(
                "cfg_if! {{ if #[cfg(a)] {{ mod m; }} {} else {{ #[a] #[b] pub(crate) mod z; }} }}",
                (0..n)
                    .map(|i| format!(
                        "else if #[cfg(b{i})] {{ #[cfg(x)] pub mod m{i}; fn f() {{ g(); }} }}"
                    ))
                    .collect::<String>()
            );
            let modules = work(&wide);
            assert!(!modules.uncertain);
            assert_eq!(modules.refs.len(), n + 2);
        }
        // Many invocations, statement-form and braced, below an enclosing path over the cap:
        // each is declined in constant time, never by copying or measuring the path, and the
        // conservative `mod name;` fallback still applies (#1632 review).
        for n in [8, 64, 512] {
            let depth = 200;
            let invocations: String = (0..n)
                .map(|i| {
                    format!(
                        "cfg_if!(if #[cfg(a)] {{ fn f{i}() {{}} }}); \
                         cfg_if! {{ if #[cfg(a)] {{ fn g{i}() {{}} }} }} m{i}!(); "
                    )
                })
                .collect();
            let source = format!(
                "{}{invocations}{}",
                "mod m { ".repeat(depth),
                "} ".repeat(depth)
            );
            let modules = work(&source);
            assert!(!modules.uncertain, "{n}: no module is declared");
            let with_module = source.replacen("fn f0() {}", "mod late;", 1);
            assert!(
                work(&with_module).uncertain,
                "{n}: a declined `mod late;` stays the limit"
            );
        }
        // Inline modules nested in a branch: a path over the cap is not followed.
        for (n, name) in [(8, "m"), (64, "m"), (512, "m"), (2, &*"m".repeat(200))] {
            let source = format!(
                "cfg_if! {{ if #[cfg(a)] {{ {}mod leaf; {} }} }}",
                format!("mod {name} {{ ").repeat(n),
                "} ".repeat(n)
            );
            let modules = work(&source);
            let followed = n * (name.len() + 1) <= MAX_CFG_IF_INLINE_BYTES;
            assert_eq!(!modules.uncertain, followed, "{n} x {}", name.len());
            assert_eq!(modules.refs.len(), usize::from(followed));
        }
        // The continuation reaches each `cfg_if!` module in its own vertex unit.
        let config =
            vec![json!({"path":"Cargo.toml","type":"present","bytes":hex::encode(PACKAGE)})];
        let mut builder = CargoTargetsBuilder::from_native_config(&config);
        let lib = b"cfg_if! { if #[cfg(unix)] { mod a; } else { mod b; } }";
        assert!(builder.add_document("src/lib.rs", lib));
        assert!(!builder.add_document("src/a.rs", b""));
        builder.add_document("src/b.rs", b"");
        let mut cursor = builder.into_continuation();
        let mut vertex_units = 0;
        let targets = loop {
            let before = cursor.seen.len();
            if let Some(targets) = cursor.advance(&mut |_: &str| Ok(lib.to_vec())).unwrap() {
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
            assert_eq!(
                of(&builder.finish(&mut no_source).unwrap(), "b/src/lib.rs"),
                None,
                "cap={cap}"
            );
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
                if let Some(targets) = continuation.advance(&mut no_source).unwrap() {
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
                if let Some(targets) = continuation.advance(&mut no_source).unwrap() {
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
                if let Some(targets) = continuation.advance(&mut no_source).unwrap() {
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
                let done = continuation.advance(&mut no_source).unwrap();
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
                let done = continuation.advance(&mut no_source).unwrap();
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
