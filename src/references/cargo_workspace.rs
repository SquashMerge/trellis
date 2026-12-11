//! Cargo workspace member crates for Rust structural resolution (#772, owner-ratified
//! 2026-11-10). Read from the captured root `Cargo.toml` and the retained member manifests
//! only, bounded, executing nothing: no `cargo metadata`, build script or network fetch.
//!
//! - The members are the directories of the retained nested `Cargo.toml` files that the root
//!   `[workspace] members` literal paths and simple globs match and `exclude` does not, plus
//!   the root package when the root manifest has `[package]`.
//! - A member's library crate root is `[lib] path`, else `src/lib.rs`, relative to the member
//!   (none when `autolib = false` without `[lib]`); its crate name is `[lib] name`, else the
//!   package name with `-` replaced by `_`. Its binary crate root is `src/main.rs` when Cargo
//!   builds it as a binary target, which [`main_root`] decides by Cargo's target
//!   auto-discovery (#1190).
//! - A member binds another member's library by a dependency in `[dependencies]` or
//!   `[dev-dependencies]` (or `[dev_dependencies]`; also under `[target.*]`) whose `path`, or
//!   the root `[workspace.dependencies]` entry it inherits with `workspace = true`, is that
//!   member's directory. A renamed dependency (`package = "..."`) binds its key; otherwise it binds
//!   the target's crate name. A binary crate binds its own package's library by crate name.
//! - Two members with one package name, two library roots claiming one file, or one name bound
//!   to two crates prove nothing, so those paths stay unknown.
//! - Each member's manifest also supplies the external packages its crate roots bind
//!   (#1265), which [`super::external::RustPackages`] reads through
//!   [`Workspace::crate_manifests`].
//! - A retained nested `Cargo.toml` with a readable `[workspace]` table and no
//!   `package.workspace` is a nested workspace root (#1569). It is proved only when it is
//!   disjoint from every other root ([`nested_roots`]); its members then have this same
//!   model, read from its own directory and its own `[workspace]` tables. The checkout
//!   root's model is built first and never revised, and no name binds across two workspaces.
use super::external::ManifestInput;
use super::work::Work;
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

/// The most workspace members one source set proves.
const MAX_MEMBERS: usize = 4096;
const ROOT: &str = "Cargo.toml";

/// One crate root of a proved member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CrateRoot {
    /// The member's index in its source set.
    pub member: usize,
    /// Whether this is the library crate (else a binary crate).
    pub library: bool,
}

#[derive(Debug)]
struct Member {
    dir: String,
    package: String,
    crate_name: String,
    library: Option<String>,
    binary: Option<String>,
    /// Every crate root of the package is proved to be of edition 2018 or later.
    uniform_paths: bool,
    /// Dependency bindings: extern crate name to the member it names, or `None` when the
    /// name is bound to more than one crate or to an unproved one.
    bindings: BTreeMap<String, Option<usize>>,
    /// Newly admitted candidates, grouped before per-crate selection.
    cross_bindings: BTreeMap<String, BTreeSet<usize>>,
    /// Exact Cargo entries, keyed by section and key, that name cross-workspace targets.
    cross_declarations: BTreeMap<String, BTreeMap<String, usize>>,
    /// The member's parsed manifest, which also supplies its external packages (#1265).
    table: toml::Table,
    /// Its workspace root, an index into its source set's `workspaces`.
    workspace: usize,
}

/// One proved workspace root of a source set: the checkout's, or a disjoint nested one.
#[derive(Debug)]
struct WorkspaceRoot {
    /// Its directory, `""` for the checkout's root.
    dir: String,
    /// Its `[workspace.dependencies]`, which `workspace = true` inherits.
    inherited: Option<toml::Table>,
}

impl WorkspaceRoot {
    fn new(dir: &str, table: &toml::Table) -> Self {
        Self {
            dir: dir.to_owned(),
            inherited: table
                .get("workspace")
                .and_then(toml::Value::as_table)
                .and_then(|workspace| workspace.get("dependencies"))
                .and_then(toml::Value::as_table)
                .cloned(),
        }
    }
}

#[derive(Default, Debug)]
struct SourceSet {
    members: Vec<Member>,
    roots: BTreeMap<String, CrateRoot>,
    /// The files more than one retained package manifest, member or not, names as a target
    /// root: each of those packages can compile the file under its own edition.
    shared: BTreeSet<String>,
    /// Each retained package manifest's directory with a directory Cargo discovers targets
    /// in (`src/bin/`, `examples/`, `tests/`, `benches/`): a file under one can be a target
    /// of that package without being named.
    discovered: Vec<(String, String)>,
    /// A retained package manifest names a target root by an absolute path. Nothing relates
    /// that path to a file of the checkout, so no crate root of the checkout is proved.
    absolute: bool,
    /// The proved workspace roots: the checkout's first, when it has a model, then each
    /// proved nested root (#1569).
    workspaces: Vec<WorkspaceRoot>,
    /// The directories of the nested workspace roots that are not disjoint (#1569).
    refused: BTreeSet<String>,
}

impl SourceSet {
    fn library(&self, target: usize) -> Option<&str> {
        let path = self.members[target].library.as_deref()?;
        self.roots
            .get(path)
            .is_some_and(|root| root.member == target && root.library)
            .then_some(path)
    }

    fn proved_library(&self, target: usize) -> Option<&str> {
        self.library(target)
            .filter(|path| !self.shared.contains(*path))
    }
}

/// A proved member that owns crate roots alone, as [`Workspace::crate_manifests`] lists it.
pub(super) struct CrateManifest<'a> {
    pub source_set: &'a str,
    /// The member's package name.
    pub package: &'a str,
    /// The member's directory, `""` for the root package.
    pub dir: &'a str,
    pub table: &'a toml::Table,
    /// The directory of the member's own workspace root, `""` for the checkout's (#1569):
    /// an inherited `path` is read from it.
    pub root: &'a str,
    /// That root manifest's `[workspace.dependencies]`.
    pub inherited: Option<&'a toml::Table>,
    /// The crate root files the member owns alone.
    pub roots: Vec<&'a str>,
    /// Its library crate root, when it owns that alone.
    pub library: Option<&'a str>,
    set: &'a SourceSet,
    cross_declarations: &'a BTreeMap<String, BTreeMap<String, usize>>,
}

impl CrateManifest<'_> {
    /// Only newly admitted paths are withheld from the independent #1265 fold.
    /// A path whose target library is not proved still follows #1265.
    pub(super) fn admitted_cross_path(&self, section: &str, key: &str) -> bool {
        self.cross_declarations
            .get(section)
            .and_then(|entries| entries.get(key))
            .is_some_and(|&target| self.set.proved_library(target).is_some())
    }
}

/// The proved Cargo workspace members of each source set.
#[derive(Default, Debug)]
pub(super) struct Workspace {
    sets: BTreeMap<String, SourceSet>,
    /// Each captured manifest a package or member needs that proves nothing (#1269), by source
    /// set and path: a root manifest that is unreadable, does not parse, has an unreadable
    /// `[workspace]` or a `[package]` that is not a proved package, and a member manifest
    /// that the root's `members` match and that is unreadable, does not parse or is not a
    /// proved package. A proved nested root lists the same of its own package and members
    /// (#1569); one that is not proved adds nothing. In source-set and path order.
    unproved: Vec<(String, String)>,
    /// The nested workspace roots, for the comparisons of #1269 (#1569).
    nested: NestedRoots,
}

/// What the comparisons of #1269 need to know of a snapshot's nested workspace roots (#1569),
/// by source set and manifest path, each list in source-set and path order.
#[derive(Clone, Default, Debug)]
pub(crate) struct NestedRoots {
    /// Each proved nested root's manifest, with the manifests of its proved members, its
    /// own included when it is a package.
    pub proved: Vec<(String, String, Vec<String>)>,
    /// The retained nested manifests that cannot be read, do not parse, or have a
    /// `workspace` key and are not a proved root. A fact about each file: none is named a
    /// root.
    pub unproved: Vec<(String, String)>,
    /// The nested workspace roots that parse and are not disjoint from every other root, so
    /// are refused (#1569): a subset of `unproved`, which the semantic producer reports by
    /// this reason (#1636).
    pub refused: Vec<(String, String)>,
}

/// The path of the manifest in `dir`.
fn manifest_path(dir: &str) -> String {
    if dir.is_empty() {
        ROOT.to_owned()
    } else {
        format!("{dir}/{ROOT}")
    }
}

fn parse(manifest: &ManifestInput, work: &mut Work) -> Result<Option<toml::Table>> {
    let Some(bytes) = &manifest.bytes else {
        return Ok(None);
    };
    ensure!(
        work.charge(bytes.len()),
        "bounded_work: reference manifest parsing"
    );
    Ok(std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(text).ok()))
}

/// `path` joined to `dir` and normalized, or `None` when it leaves the checkout or is
/// absolute.
pub(super) fn join(dir: &str, path: &str) -> Option<String> {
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
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn strings(value: Option<&toml::Value>) -> Option<Vec<&str>> {
    match value {
        None => Some(Vec::new()),
        Some(toml::Value::Array(items)) => items.iter().map(toml::Value::as_str).collect(),
        Some(_) => None,
    }
}

/// The member directories the root `[workspace]` names among `dirs`, or `None` when the
/// root's `[workspace]` cannot be read.
fn member_dirs<'a>(root: &toml::Table, dirs: &[&'a str]) -> Option<Vec<&'a str>> {
    let (dirs, contained) = workspace_dirs(root, "", dirs)?;
    contained.then_some(dirs)
}

/// The directories among `dirs` that the `[workspace]` table of the manifest in `base`
/// names: each, relative to `base`, matches a `members` literal path or simple glob and no
/// `exclude` entry. With them, whether every entry stays in `base`'s directory: an entry
/// that leaves it, or is absolute, names nothing. `None` when the table cannot be read.
fn workspace_dirs<'a>(
    root: &toml::Table,
    base: &str,
    dirs: &[&'a str],
) -> Option<(Vec<&'a str>, bool)> {
    let workspace = match root.get("workspace") {
        None => return Some((Vec::new(), true)),
        Some(toml::Value::Table(workspace)) => workspace,
        Some(_) => return None,
    };
    let patterns = strings(workspace.get("members"))?;
    let exclude = strings(workspace.get("exclude"))?;
    let mut contained = true;
    let mut set = globset::GlobSetBuilder::new();
    for pattern in patterns {
        let Some(pattern) = join("", pattern) else {
            contained = false;
            continue;
        };
        set.add(
            globset::GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()
                .ok()?,
        );
    }
    let set = set.build().ok()?;
    let mut excluded = Vec::new();
    for path in exclude {
        match join("", path) {
            Some(path) => excluded.push(path),
            None => contained = false,
        }
    }
    let prefix = if base.is_empty() {
        String::new()
    } else {
        format!("{base}/")
    };
    let dirs = dirs
        .iter()
        .copied()
        .filter(|dir| {
            dir.strip_prefix(prefix.as_str()).is_some_and(|dir| {
                set.is_match(dir)
                    && !excluded
                        .iter()
                        .any(|out| dir == out || dir.starts_with(&format!("{out}/")))
            })
        })
        .collect();
    Some((dirs, contained))
}

/// A nested workspace root of a source set (#1569), with what its own table claims.
struct NestedRoot<'a> {
    dir: &'a str,
    table: &'a toml::Table,
    /// The retained manifests below it that its `[workspace]` names, in path order: those
    /// that parse, and those that are unreadable or do not.
    claims: Vec<&'a str>,
    /// Whether it is disjoint from every other root, and so proved.
    proved: bool,
}

/// Whether the parsed nested manifest `table` is a workspace root: it has a `[workspace]`
/// table and no `package.workspace` key. Cargo treats such a manifest as a workspace root
/// wherever it is.
fn nested_root(table: &toml::Table) -> bool {
    matches!(table.get("workspace"), Some(toml::Value::Table(_)))
        && package_workspace(table).is_none()
}

/// The `package.workspace` key of a manifest.
fn package_workspace(table: &toml::Table) -> Option<&toml::Value> {
    table.get("package")?.as_table()?.get("workspace")
}

/// The `[lib] path` of a manifest, when it is a string.
fn library_path(table: &toml::Table) -> Option<&str> {
    table.get("lib")?.as_table()?.get("path")?.as_str()
}

/// The directories above `path`, nearest first, ending with the checkout's, `""`.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |path| {
        (!path.is_empty()).then(|| path.rsplit_once('/').map_or("", |(dir, _)| dir))
    })
    .skip(1)
}

/// Whether a manifest path is drive-qualified (`C:/outside`, `C:outside`): outside the
/// portable relative path model of a nested root's proof (#1569).
fn drive_qualified(path: &str) -> bool {
    path.chars().nth(1) == Some(':')
}

/// The directories where the crates of the package manifest `table` in `dir` have their
/// modules: those of the library and `src/main.rs` candidates the member model admits for
/// it, read in the workspace whose root manifest is `root`. A package the model does not
/// prove owns no crate root, and has none.
fn root_dirs(dir: &str, table: &toml::Table, root: &toml::Table) -> Vec<String> {
    let Some(member) = member(dir, table, root) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = member
        .library
        .iter()
        .chain(&member.binary)
        .filter_map(|file| ancestors(file).next().map(str::to_owned))
        .collect();
    dirs.dedup();
    dirs
}

/// The workspace roots that have a crate root directory at one place.
#[derive(Default)]
struct Owners {
    first: Option<usize>,
    many: bool,
}

impl Owners {
    fn add(&mut self, root: usize) {
        match self.first {
            None => self.first = Some(root),
            Some(first) => self.many |= first != root,
        }
    }
    fn other_than(&self, root: usize) -> bool {
        self.many || self.first.is_some_and(|first| first != root)
    }
}

/// The nested workspace roots of a source set (#1569), in path order, each proved only when
/// it is disjoint from every other root, proved or not. `parsed` holds every retained
/// manifest that parses, `nested` and `unread` the directories of the nested manifests with
/// and without readable content, both sorted, and `outer` what the checkout's root claims,
/// when it has a model. The test reads manifests only:
///
/// 1. **Claims.** No manifest the root claims, its own included, is claimed by another root.
/// 2. **`package.workspace`.** A claimed manifest with the key names the root's directory,
///    and every manifest whose key names that directory is claimed.
/// 3. **Containment.** No `members` or `exclude` entry leaves the root's directory or is
///    absolute or drive-qualified, and no claimed package's `[lib] path` leaves that
///    package's own directory or is absolute or drive-qualified.
/// 4. **Module directories.** No directory of a library or `src/main.rs` candidate the
///    member model admits for a claimed package, read in its claimant's workspace, is the
///    same as, above or below one of a package another root claims, nor the checkout's own
///    `src`, which is always reserved.
fn nested_roots<'a>(
    parsed: &'a BTreeMap<&'a str, toml::Table>,
    nested: &[&'a str],
    unread: &[&'a str],
    outer: Option<&[&'a str]>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<NestedRoot<'a>>> {
    let mut roots = Vec::new();
    for (&dir, table) in parsed {
        if dir.is_empty() || !nested_root(table) {
            continue;
        }
        let prefix = format!("{dir}/");
        let mut below = Vec::new();
        for dirs in [nested, unread] {
            let start = dirs.partition_point(|other| *other < prefix.as_str());
            for other in dirs[start..]
                .iter()
                .take_while(|other| other.starts_with(&prefix))
            {
                super::owner_step(work, check)?;
                below.push(*other);
            }
        }
        // A `[workspace]` table that cannot be read makes no nested root.
        let Some((mut claims, contained)) = workspace_dirs(table, dir, &below) else {
            continue;
        };
        // 3: a drive-qualified `members` or `exclude` entry leaves the portable relative path
        // model too. The checkout root's matcher is unchanged.
        let portable = table
            .get("workspace")
            .and_then(toml::Value::as_table)
            .is_some_and(|workspace| {
                ["members", "exclude"].into_iter().all(|key| {
                    strings(workspace.get(key))
                        .is_some_and(|entries| !entries.into_iter().any(drive_qualified))
                })
            });
        claims.sort_unstable();
        roots.push(NestedRoot {
            dir,
            table,
            claims,
            proved: contained && portable,
        });
    }
    if roots.is_empty() {
        return Ok(roots);
    }
    // 1: how many roots claim each manifest. A root's own manifest counts as its own.
    let mut claimants: BTreeMap<&str, usize> = BTreeMap::new();
    for &dir in outer.into_iter().flatten().chain(outer.map(|_| &"")) {
        super::owner_step(work, check)?;
        *claimants.entry(dir).or_default() += 1;
    }
    for root in &roots {
        for &dir in std::iter::once(&root.dir).chain(&root.claims) {
            super::owner_step(work, check)?;
            *claimants.entry(dir).or_default() += 1;
        }
    }
    // 2: the manifests whose `package.workspace` names each directory.
    let mut named: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (&dir, table) in parsed {
        if let Some(path) = package_workspace(table)
            .and_then(toml::Value::as_str)
            .and_then(|path| join(dir, path))
        {
            named.entry(path).or_default().push(dir);
        }
    }
    // 4: the roots with a crate root directory at each place, and below it. The checkout
    // is root 0, with its conventional `src`; nested root `n` is `n + 1`. Each claimed
    // package's directories are read in its claimant's workspace, whose manifest is `root`.
    let package_dirs = |root: &toml::Table, dirs: &mut dyn Iterator<Item = &'a str>| {
        dirs.filter_map(|dir| Some(root_dirs(dir, parsed.get(dir)?, root)))
            .flatten()
            .collect::<Vec<String>>()
    };
    let mut at: BTreeMap<String, Owners> = BTreeMap::new();
    let mut under: BTreeMap<String, Owners> = BTreeMap::new();
    let mut place = |root: usize, dir: &str| {
        at.entry(dir.to_owned()).or_default().add(root);
        for above in ancestors(dir) {
            under.entry(above.to_owned()).or_default().add(root);
        }
    };
    place(0, "src");
    let outer_dirs = match (outer, parsed.get("")) {
        (Some(claims), Some(root)) => {
            package_dirs(root, &mut std::iter::once("").chain(claims.iter().copied()))
        }
        _ => Vec::new(),
    };
    for dir in &outer_dirs {
        super::owner_step(work, check)?;
        place(0, dir);
    }
    let mut directories = Vec::with_capacity(roots.len());
    for (index, root) in roots.iter().enumerate() {
        let dirs = package_dirs(
            root.table,
            &mut std::iter::once(root.dir).chain(root.claims.iter().copied()),
        );
        for dir in &dirs {
            super::owner_step(work, check)?;
            place(index + 1, dir);
        }
        directories.push(dirs);
    }
    for (index, (root, dirs)) in roots.iter_mut().zip(&directories).enumerate() {
        check()?;
        let claimed = |dir: &str| root.dir == dir || root.claims.binary_search(&dir).is_ok();
        let members = || std::iter::once(root.dir).chain(root.claims.iter().copied());
        let alone = members().all(|dir| claimants.get(dir) == Some(&1));
        let agreed = members().all(|dir| {
            parsed
                .get(dir)
                .and_then(package_workspace)
                .is_none_or(|path| {
                    path.as_str().and_then(|path| join(dir, path)).as_deref() == Some(root.dir)
                })
        }) && named
            .get(root.dir)
            .is_none_or(|dirs| dirs.iter().all(|dir| claimed(dir)));
        let contained = members().all(|dir| {
            parsed
                .get(dir)
                .filter(|table| table.contains_key("package"))
                .and_then(library_path)
                .is_none_or(|path| {
                    !drive_qualified(path)
                        && join(dir, path).is_some_and(|file| file.starts_with(&format!("{dir}/")))
                })
        });
        let apart = dirs.iter().all(|dir| {
            let other =
                |owners: Option<&Owners>| owners.is_some_and(|owners| owners.other_than(index + 1));
            !other(at.get(dir))
                && !other(under.get(dir))
                && !ancestors(dir).any(|above| other(at.get(above)))
        });
        root.proved &= alone && agreed && contained && apart;
    }
    Ok(roots)
}

/// The member parsed from `table`, or `None` when it is not a proved package.
fn member(dir: &str, table: &toml::Table, root: &toml::Table) -> Option<Member> {
    let package = table.get("package")?.as_table()?;
    let name = package.get("name")?.as_str()?;
    if name.is_empty() {
        return None;
    }
    let mut crate_name = name.replace('-', "_");
    let library = match table.get("lib") {
        Some(toml::Value::Table(lib)) => {
            if let Some(lib_name) = lib.get("name") {
                crate_name = lib_name.as_str()?.to_owned();
            }
            let path = match lib.get("path") {
                None => "src/lib.rs",
                Some(path) => path.as_str()?,
            };
            Some(join(dir, path)?)
        }
        Some(_) => return None,
        None => (package.get("autolib").and_then(toml::Value::as_bool) != Some(false))
            .then(|| join(dir, "src/lib.rs"))
            .flatten(),
    };
    if !crate_name
        .chars()
        .next()
        .is_some_and(|c| c == '_' || c.is_alphabetic())
        || !crate_name.chars().all(|c| c == '_' || c.is_alphanumeric())
    {
        return None;
    }
    let binary = main_root(dir, table, root)?;
    Some(Member {
        dir: dir.to_owned(),
        package: name.to_owned(),
        crate_name,
        library,
        binary,
        uniform_paths: false,
        bindings: BTreeMap::new(),
        cross_bindings: BTreeMap::new(),
        cross_declarations: BTreeMap::new(),
        table: toml::Table::new(),
        workspace: 0,
    })
}

/// The binary crate root `src/main.rs` of the package manifest `table` in `dir`, when Cargo
/// builds it as a binary target, by Cargo's target auto-discovery (#1190); `None` when `table`
/// is no package or its `bin` is not an array. A `[[bin]]` names the file by its `path`, or
/// with no `path` by the package's name. Otherwise Cargo discovers it beside the explicit
/// `[[bin]]` entries unless one of them takes the package's name for another file, or
/// discovery is off: `autobins = false`, or, without an `autobins` key, a package of edition
/// 2015 (or one not proved later) that lists `[[bin]]` at all. Cargo's edition 2015 legacy
/// fallback paths for a `[[bin]]` with no `path` are not modelled, and the shortcut that a
/// `[[bin]]` with no `path` and the package's name is `src/main.rs` is inherited unchanged.
fn main_root(dir: &str, table: &toml::Table, root: &toml::Table) -> Option<Option<String>> {
    let package = table.get("package")?.as_table()?;
    let name = package.get("name")?.as_str()?;
    let main = join(dir, "src/main.rs")?;
    let bins = match table.get("bin") {
        None => None,
        Some(toml::Value::Array(bins)) => Some(bins),
        Some(_) => return None,
    };
    let mut named = false;
    for bin in bins.into_iter().flatten().filter_map(toml::Value::as_table) {
        let bin_name = bin.get("name").and_then(toml::Value::as_str);
        let names_main = match bin.get("path") {
            Some(path) => path.as_str().and_then(|p| join(dir, p)).as_ref() == Some(&main),
            None => bin_name == Some(name),
        };
        if names_main {
            return Some(Some(main));
        }
        named |= bin_name == Some(name);
    }
    let discovered = match package.get("autobins").and_then(toml::Value::as_bool) {
        Some(autobins) => autobins,
        None => bins.is_none() || edition(package, root).is_some_and(|e| e != "2015"),
    };
    Some((discovered && !named).then_some(main))
}

/// The package's edition: a literal string, or the one a sole `edition.workspace = true`
/// inherits from the `[workspace.package]` of `root`, the manifest of the package's own
/// workspace root. A missing key is `"2015"`; anything else is `None`.
fn edition<'a>(package: &'a toml::Table, root: &'a toml::Table) -> Option<&'a str> {
    match package.get("edition") {
        None => Some("2015"),
        Some(toml::Value::Table(inherit)) => {
            if inherit.len() != 1
                || inherit.get("workspace").and_then(toml::Value::as_bool) != Some(true)
            {
                return None;
            }
            root.get("workspace")?
                .as_table()?
                .get("package")?
                .as_table()?
                .get("edition")?
                .as_str()
        }
        Some(edition) => edition.as_str(),
    }
}

/// Whether every target of the package `table` is proved to be of edition 2018 or later,
/// where a `use` path starts in its own module and not at the crate root. Only a literal
/// `[package] edition`, or one inherited from the `[workspace.package]` of the package's own
/// workspace root manifest, proves it. A missing key is edition 2015, and an edition that is not a
/// string or that this list does not name proves nothing. A target can set an edition of
/// its own and compile any file under it (`[[example]] edition = "2015"` with
/// `path = "src/lib.rs"`), so an `edition` key in any other top-level table, or in any entry
/// of a top-level array, proves nothing for the whole package, whatever its value, and so
/// does a top-level array with an entry that is not a table (a `cargo-features` list that
/// is not empty). A package that names
/// another workspace root proves nothing either.
fn uniform_paths(table: &toml::Table, root: &toml::Table) -> bool {
    const UNIFORM: [&str; 3] = ["2018", "2021", "2024"];
    let own_edition = |section: &toml::Value| match section {
        toml::Value::Table(section) => section.contains_key("edition"),
        toml::Value::Array(entries) => entries.iter().any(|entry| {
            entry
                .as_table()
                .is_none_or(|entry| entry.contains_key("edition"))
        }),
        _ => false,
    };
    let Some(package) = table.get("package").and_then(toml::Value::as_table) else {
        return false;
    };
    if package.contains_key("workspace")
        || table.iter().any(|(key, section)| {
            !matches!(key.as_str(), "package" | "workspace") && own_edition(section)
        })
    {
        return false;
    }
    edition(package, root).is_some_and(|edition| UNIFORM.contains(&edition))
}

/// Whether the package manifest `table` names a target root, a target `path` or a string
/// `package.build`, by an absolute path: a leading `/`, a drive letter or a backslash.
fn absolute_target(table: &toml::Table) -> bool {
    let absolute = |path: Option<&toml::Value>| {
        path.and_then(toml::Value::as_str).is_some_and(|path| {
            path.starts_with('/') || path.contains('\\') || path.chars().nth(1) == Some(':')
        })
    };
    let named = |section: &toml::Value| absolute(section.as_table().and_then(|s| s.get("path")));
    let Some(package) = table.get("package").and_then(toml::Value::as_table) else {
        return false;
    };
    absolute(package.get("build"))
        || table.values().any(|section| match section {
            toml::Value::Table(_) => named(section),
            toml::Value::Array(entries) => entries.iter().any(named),
            _ => false,
        })
}

/// The directories the package manifest `table` in `dir` discovers targets in, each with
/// `dir` and a trailing `/`.
fn target_dirs(dir: &str, table: &toml::Table) -> Vec<(String, String)> {
    if !table.contains_key("package") {
        return Vec::new();
    }
    ["src/bin", "examples", "tests", "benches"]
        .into_iter()
        .filter_map(|targets| Some((dir.to_owned(), format!("{}/", join(dir, targets)?))))
        .collect()
}

/// The files the package manifest `table` in `dir` names as a target root: the conventional
/// library, binary and build script roots, a string `package.build`, and the `path` of
/// every top-level table and of every entry of
/// a top-level array (`[lib]`, `[[bin]]`, `[[example]]`, `[[test]]`, `[[bench]]`). A path
/// that leaves the checkout names no file of it. Nothing says whether Cargo would build the
/// target; a file is only ever proved less by being named.
fn target_roots(dir: &str, table: &toml::Table) -> BTreeSet<String> {
    let mut roots = BTreeSet::new();
    if !table.contains_key("package") {
        return roots;
    }
    // A string `package.build` is the custom-build target's root, whatever file it names;
    // `build = true`, `false` or no key claim nothing beyond the conventional `build.rs`.
    let build = table
        .get("package")
        .and_then(toml::Value::as_table)
        .and_then(|package| package.get("build"))
        .and_then(toml::Value::as_str);
    roots.extend(
        ["src/lib.rs", "src/main.rs", "build.rs"]
            .into_iter()
            .chain(build)
            .filter_map(|path| join(dir, path)),
    );
    let named = |section: &toml::Value| {
        section
            .as_table()
            .and_then(|section| section.get("path"))
            .and_then(toml::Value::as_str)
            .and_then(|path| join(dir, path))
    };
    for section in table.values() {
        match section {
            toml::Value::Table(_) => roots.extend(named(section)),
            toml::Value::Array(entries) => roots.extend(entries.iter().filter_map(named)),
            _ => {}
        }
    }
    roots
}

/// Each dependency table of a manifest that crate sources can name, with its section as
/// written: `[dependencies]` and `[dev-dependencies]` (or the legacy `[dev_dependencies]`),
/// also under `[target.<cfg>]`. Build dependencies, in either spelling, serve `build.rs`.
pub(super) fn dependency_tables(table: &toml::Table) -> Vec<(String, &toml::Table)> {
    tables(
        table,
        &["dependencies", "dev-dependencies", "dev_dependencies"],
    )
}

/// Each dependency table of a manifest that declares packages (#1269): those of
/// [`dependency_tables`] and the build tables, `[build-dependencies]` and the legacy
/// `[build_dependencies]`, also under `[target.<cfg>]`.
pub(super) fn declaration_tables(table: &toml::Table) -> Vec<(String, &toml::Table)> {
    tables(
        table,
        &[
            "dependencies",
            "dev-dependencies",
            "dev_dependencies",
            "build-dependencies",
            "build_dependencies",
        ],
    )
}

/// The tables of `sections` in a manifest, at its top level and under each `[target.<cfg>]`,
/// with each section as written.
fn tables<'t>(
    table: &'t toml::Table,
    sections: &'static [&'static str],
) -> Vec<(String, &'t toml::Table)> {
    let targets = table
        .get("target")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|targets| {
            targets
                .iter()
                .filter_map(|(cfg, target)| Some((format!("target.{cfg}."), target.as_table()?)))
        });
    std::iter::once((String::new(), table))
        .chain(targets)
        .flat_map(|(prefix, parent)| {
            sections.iter().filter_map(move |section| {
                let deps = parent.get(*section)?.as_table()?;
                Some((format!("{prefix}{section}"), deps))
            })
        })
        .collect()
}

/// One Cargo `path` dependency entry of a proved member (#1271): a reach from the member's
/// crate root to the dependency's library root. It binds no name and never feeds crate
/// ownership or the edition proof (#1165).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PathDependency {
    /// The entry's key as written in its table.
    pub key: String,
    /// The entry is in a dev table, so the site has the test role (#1269's declaration-site
    /// rule); normal and build tables are production.
    pub test: bool,
    /// The dependency's library root file, or why it is not known.
    pub library: std::result::Result<String, &'static str>,
}

/// Each crate root's Cargo path dependencies, by source set and root file.
pub(super) type PathDependencies = BTreeMap<(String, String), Vec<PathDependency>>;

/// The library root of the package whose manifest is in `dir`: its `[lib] path`, else
/// `src/lib.rs`, or why it is not known. A manifest that is not captured, does not parse or
/// is no package has none, and neither has one with `autolib = false` and no `[lib]`.
fn library_root(
    dir: &str,
    manifest: Option<&ManifestInput>,
    work: &mut Work,
) -> Result<std::result::Result<String, &'static str>> {
    use super::rust::reach::{UNCAPTURED, UNNORMALIZED, normalize};
    let Some(table) = manifest
        .map(|manifest| parse(manifest, work))
        .transpose()?
        .flatten()
    else {
        return Ok(Err(UNCAPTURED));
    };
    let Some(package) = table.get("package").and_then(toml::Value::as_table) else {
        return Ok(Err(UNCAPTURED));
    };
    Ok(match table.get("lib") {
        Some(toml::Value::Table(lib)) => match lib.get("path") {
            None => normalize(dir, "src/lib.rs"),
            Some(path) => path
                .as_str()
                .map_or(Err(UNNORMALIZED), |path| normalize(dir, path)),
        },
        Some(_) => Err(UNNORMALIZED),
        None if package.get("autolib").and_then(toml::Value::as_bool) == Some(false) => {
            Err(UNCAPTURED)
        }
        None => normalize(dir, "src/lib.rs"),
    })
}

impl Workspace {
    /// The Cargo `path` dependencies of each proved member (#1271), at its crate root: its
    /// library root, else its other root, the first that `indexed` holds, as #1269 places a
    /// declaration. Every declaring table counts, also under `[target.<cfg>]`. An entry is a
    /// path dependency when it has a `path`, or inherits one from its own workspace root's
    /// `[workspace.dependencies]` with `workspace = true`, read from that root's directory
    /// (#1569). Each dependency directory's manifest is read once.
    pub(super) fn path_dependencies(
        &self,
        manifests: &[ManifestInput],
        indexed: impl Fn(&str, &str) -> bool,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<PathDependencies> {
        use super::rust::reach::{UNNORMALIZED, normalize};
        let mut result = PathDependencies::new();
        // The captured manifests by source set and path, indexed at the first path dependency:
        // a checkout with none is charged nothing here.
        let mut by_path: Option<BTreeMap<(&str, &str), &ManifestInput>> = None;
        let mut libraries: BTreeMap<(String, String), std::result::Result<String, &'static str>> =
            BTreeMap::new();
        for member in self.crate_manifests() {
            let mut roots = member.library.into_iter().chain(
                member
                    .roots
                    .iter()
                    .copied()
                    .filter(|root| Some(*root) != member.library),
            );
            let Some(root) = roots.find(|root| indexed(member.source_set, root)) else {
                continue;
            };
            let mut dependencies = Vec::new();
            for (section, entries) in declaration_tables(member.table) {
                let test =
                    section.ends_with("dev-dependencies") || section.ends_with("dev_dependencies");
                for (key, entry) in entries {
                    let Some(entry) = entry.as_table() else {
                        continue;
                    };
                    // The written path and the directory it is read from.
                    let path = match entry.get("workspace") {
                        None => entry.get("path").map(|path| (member.dir, path)),
                        Some(toml::Value::Boolean(true)) => member
                            .inherited
                            .and_then(|inherited| inherited.get(key))
                            .and_then(toml::Value::as_table)
                            .filter(|shared| !shared.contains_key("workspace"))
                            .and_then(|shared| shared.get("path"))
                            .map(|path| (member.root, path)),
                        Some(_) => None,
                    };
                    let Some((dir, path)) = path else {
                        continue;
                    };
                    super::owner_step(work, check)?;
                    let library = match path.as_str().map(|path| normalize(dir, path)) {
                        None => Err(UNNORMALIZED),
                        Some(Err(reason)) => Err(reason),
                        Some(Ok(dir)) => {
                            let cached = (member.source_set.to_owned(), dir);
                            if let Some(library) = libraries.get(&cached) {
                                library.clone()
                            } else {
                                if by_path.is_none() {
                                    let mut index = BTreeMap::new();
                                    for manifest in manifests {
                                        super::owner_step(work, check)?;
                                        index.insert(
                                            (
                                                manifest.source_set_id.as_str(),
                                                manifest.path.as_str(),
                                            ),
                                            manifest,
                                        );
                                    }
                                    by_path = Some(index);
                                }
                                let path = manifest_path(&cached.1);
                                let manifest = by_path
                                    .as_ref()
                                    .and_then(|index| {
                                        index.get(&(member.source_set, path.as_str()))
                                    })
                                    .copied();
                                let library = library_root(&cached.1, manifest, work)?;
                                libraries.insert(cached, library.clone());
                                library
                            }
                        }
                    };
                    dependencies.push(PathDependency {
                        key: key.clone(),
                        test,
                        library,
                    });
                }
            }
            if !dependencies.is_empty() {
                result.insert(
                    (member.source_set.to_owned(), root.to_owned()),
                    dependencies,
                );
            }
        }
        Ok(result)
    }
}

impl Workspace {
    pub(super) fn new(
        manifests: &[ManifestInput],
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut by_set: BTreeMap<&str, BTreeMap<&str, &ManifestInput>> = BTreeMap::new();
        // The directories of the captured manifests whose content is unreadable.
        let mut unreadable: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for manifest in manifests {
            super::owner_step(work, check)?;
            let dir = match manifest.path.strip_suffix(ROOT) {
                Some("") => "",
                Some(dir) => match dir.strip_suffix('/') {
                    Some(dir) => dir,
                    None => continue,
                },
                None => continue,
            };
            if manifest.bytes.is_some() {
                by_set
                    .entry(&manifest.source_set_id)
                    .or_default()
                    .insert(dir, manifest);
            } else {
                unreadable
                    .entry(&manifest.source_set_id)
                    .or_default()
                    .push(dir);
            }
        }
        let mut result = Self::default();
        let mut unproved: Vec<(String, String)> = Vec::new();
        let sets: std::collections::BTreeSet<&str> =
            by_set.keys().chain(unreadable.keys()).copied().collect();
        let none = BTreeMap::new();
        for source_set in sets {
            check()?;
            let manifests = by_set.get(source_set).unwrap_or(&none);
            let unread = unreadable.get(source_set).map_or(&[][..], Vec::as_slice);
            let mut unprove =
                |dir: &str| unproved.push((source_set.to_owned(), manifest_path(dir)));
            let nested: Vec<&str> = manifests
                .keys()
                .copied()
                .filter(|d| !d.is_empty())
                .collect();
            let unread_nested: Vec<&str> =
                unread.iter().copied().filter(|d| !d.is_empty()).collect();
            // Each retained manifest is parsed once, the root's first.
            let mut parsed: BTreeMap<&str, toml::Table> = BTreeMap::new();
            for (&dir, &manifest) in manifests {
                if !dir.is_empty() {
                    super::owner_step(work, check)?;
                }
                if let Some(table) = parse(manifest, work)? {
                    parsed.insert(dir, table);
                }
            }
            // The checkout root's model is built first, as it is without nested roots: the
            // root manifest, and the directories its `[workspace]` names. Unreadable member
            // manifests prove nothing.
            let outer: Option<(&toml::Table, Vec<&str>, Vec<&str>)> = match manifests.get("") {
                None => {
                    if unread.contains(&"") {
                        unprove("");
                    }
                    None
                }
                Some(_) => {
                    let model = parsed.get("").and_then(|root| {
                        let dirs = member_dirs(root, &nested)?;
                        let unread = member_dirs(root, &unread_nested).unwrap_or_default();
                        Some((root, dirs, unread))
                    });
                    if model.is_none() {
                        unprove("");
                    }
                    model
                }
            };
            // Every retained package manifest, member or not, names target roots: a file two
            // of them name can be compiled under two editions. Each manifest counts once,
            // whether or not its workspace is proved.
            let mut claims: BTreeMap<String, usize> = BTreeMap::new();
            let mut discovered = Vec::new();
            let mut absolute = false;
            for (&dir, table) in &parsed {
                for path in target_roots(dir, table) {
                    if !dir.is_empty() {
                        super::owner_step(work, check)?;
                    }
                    *claims.entry(path).or_default() += 1;
                }
                discovered.extend(target_dirs(dir, table));
                absolute |= absolute_target(table);
            }
            let mut workspaces = Vec::new();
            let mut tables: Vec<(Member, &toml::Table)> = Vec::new();
            if let Some((root, dirs, unread)) = &outer {
                workspaces.push(WorkspaceRoot::new("", root));
                for dir in unread {
                    unprove(dir);
                }
                if let Some(mut member) = member("", root, root) {
                    member.uniform_paths = uniform_paths(root, root);
                    tables.push((member, root));
                } else if root.contains_key("package") {
                    unprove("");
                }
                for &dir in &nested {
                    if !dirs.contains(&dir) {
                        continue;
                    }
                    let proved = parsed
                        .get(dir)
                        .and_then(|table| Some((member(dir, table, root)?, table)));
                    match proved {
                        Some((mut member, table)) => {
                            member.uniform_paths = uniform_paths(table, root);
                            tables.push((member, table));
                        }
                        None => unprove(dir),
                    }
                }
            }
            // Then each nested root that is disjoint from every other root gives its own
            // members the same model, read from its own manifest (#1569). One that is not
            // adds nothing.
            let mut sorted_unread = unread_nested.clone();
            sorted_unread.sort_unstable();
            let outer_claims: Option<Vec<&str>> = outer
                .as_ref()
                .map(|(_, dirs, unread)| dirs.iter().chain(unread).copied().collect());
            let mut refused = BTreeSet::new();
            let mut proved_roots: BTreeSet<&str> = BTreeSet::new();
            for root in nested_roots(
                &parsed,
                &nested,
                &sorted_unread,
                outer_claims.as_deref(),
                work,
                check,
            )? {
                if !root.proved {
                    refused.insert(root.dir.to_owned());
                    result
                        .nested
                        .refused
                        .push((source_set.to_owned(), manifest_path(root.dir)));
                    continue;
                }
                let workspace = workspaces.len();
                workspaces.push(WorkspaceRoot::new(root.dir, root.table));
                proved_roots.insert(root.dir);
                let mut members = Vec::new();
                let own = root.table.contains_key("package").then_some(root.dir);
                for dir in own.into_iter().chain(root.claims) {
                    super::owner_step(work, check)?;
                    let proved = parsed
                        .get(dir)
                        .and_then(|table| Some((member(dir, table, root.table)?, table)));
                    match proved {
                        Some((mut member, table)) => {
                            member.uniform_paths = uniform_paths(table, root.table);
                            member.workspace = workspace;
                            tables.push((member, table));
                            members.push(manifest_path(dir));
                        }
                        None => unprove(dir),
                    }
                }
                members.sort_unstable();
                result.nested.proved.push((
                    source_set.to_owned(),
                    manifest_path(root.dir),
                    members,
                ));
            }
            // The retained nested manifests that are no proved root, for the comparisons:
            // unreadable, unparsable, or with a `workspace` key.
            for &dir in unread_nested.iter().chain(nested.iter().filter(|&&dir| {
                parsed.get(dir).is_none_or(|table| {
                    table.contains_key("workspace") && !proved_roots.contains(dir)
                })
            })) {
                result
                    .nested
                    .unproved
                    .push((source_set.to_owned(), manifest_path(dir)));
            }
            ensure!(
                tables.len() <= MAX_MEMBERS,
                "bounded_work: reference Cargo workspace members"
            );
            // Two workspaces may each have a package of one name; a duplicate proves
            // nothing within one workspace.
            let mut by_package: BTreeMap<(usize, &str), Vec<usize>> = BTreeMap::new();
            let mut by_dir: BTreeMap<&str, usize> = BTreeMap::new();
            for (index, (member, _)) in tables.iter().enumerate() {
                by_package
                    .entry((member.workspace, member.package.as_str()))
                    .or_default()
                    .push(index);
                by_dir.insert(member.dir.as_str(), index);
            }
            // The package a declaration names, proved by its own workspace.
            let target =
                |from: &Member, key: &str, declaration: &toml::Table| -> Option<(usize, bool)> {
                    let root = &workspaces[from.workspace];
                    let mut package = declaration.get("package");
                    let path = match declaration.get("workspace") {
                        None => join(&from.dir, declaration.get("path")?.as_str()?)?,
                        // Only `workspace = true` inherits, and only from an entry that does
                        // not itself say `workspace`; any other form proves nothing (#1265).
                        Some(toml::Value::Boolean(true)) => {
                            let shared = root.inherited.as_ref()?.get(key)?.as_table()?;
                            if shared.contains_key("workspace") {
                                return None;
                            }
                            // Cargo ignores a member-side `package` beside `workspace = true`.
                            package = shared.get("package");
                            // The path is read from the member's own root's directory.
                            join(&root.dir, shared.get("path")?.as_str()?)?
                        }
                        Some(_) => return None,
                    };
                    let renamed = package.is_some();
                    let package = match package {
                        Some(package) => package.as_str()?,
                        None => key,
                    };
                    let index = *by_dir.get(path.as_str())?;
                    let owners = by_package.get(&(tables[index].0.workspace, package))?;
                    (owners.as_slice() == [index]).then_some((index, renamed))
                };
            let mut bindings = Vec::with_capacity(tables.len());
            for (member, table) in &tables {
                let mut bound: BTreeMap<String, BTreeSet<Option<usize>>> = BTreeMap::new();
                let mut cross: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
                let mut cross_declarations = BTreeMap::<String, BTreeMap<String, usize>>::new();
                for (section, deps) in dependency_tables(table) {
                    for (key, declaration) in deps {
                        super::owner_step(work, check)?;
                        let Some(declaration) = declaration.as_table() else {
                            continue;
                        };
                        if declaration.get("path").is_none()
                            && declaration.get("workspace").is_none()
                        {
                            continue;
                        }
                        match target(member, key, declaration) {
                            Some((index, renamed)) => {
                                let name = if renamed {
                                    key.replace('-', "_")
                                } else {
                                    tables[index].0.crate_name.clone()
                                };
                                if tables[index].0.workspace != member.workspace {
                                    cross.entry(name).or_default().insert(index);
                                    cross_declarations
                                        .entry(section.clone())
                                        .or_default()
                                        .insert(key.clone(), index);
                                } else {
                                    bound.entry(name).or_default().insert(Some(index));
                                }
                            }
                            None => {
                                bound.entry(key.replace('-', "_")).or_default().insert(None);
                            }
                        }
                    }
                }
                bindings.push((
                    bound
                        .into_iter()
                        .map(|(name, targets)| {
                            let target = match targets.into_iter().collect::<Vec<_>>().as_slice() {
                                [Some(index)] => Some(*index),
                                _ => None,
                            };
                            (name, target)
                        })
                        .collect::<BTreeMap<_, _>>(),
                    cross,
                    cross_declarations,
                ));
            }
            let mut set = SourceSet {
                shared: claims
                    .into_iter()
                    .filter_map(|(path, packages)| (packages > 1).then_some(path))
                    .collect(),
                discovered,
                absolute,
                workspaces,
                refused,
                ..SourceSet::default()
            };
            let mut claimed: BTreeMap<String, Vec<CrateRoot>> = BTreeMap::new();
            for (index, ((mut member, table), (bindings, cross_bindings, cross_declarations))) in
                tables.into_iter().zip(bindings).enumerate()
            {
                member.bindings = bindings;
                member.cross_bindings = cross_bindings;
                member.cross_declarations = cross_declarations;
                member.table = table.clone();
                if let Some(library) = &member.library {
                    claimed.entry(library.clone()).or_default().push(CrateRoot {
                        member: index,
                        library: true,
                    });
                }
                if let Some(binary) = &member.binary {
                    claimed.entry(binary.clone()).or_default().push(CrateRoot {
                        member: index,
                        library: false,
                    });
                }
                set.members.push(member);
            }
            for (path, mut roots) in claimed {
                if roots.len() == 1 {
                    set.roots.insert(path, roots.pop().expect("one root"));
                }
            }
            result.sets.insert(source_set.to_owned(), set);
        }
        // #1269: one source-set and path order across workspaces.
        unproved.sort_unstable();
        unproved.dedup();
        result.unproved = unproved;
        result.nested.proved.sort_unstable();
        result.nested.unproved.sort_unstable();
        Ok(result)
    }

    /// Each proved member that owns crate roots alone, with its manifest (#1265): roots that
    /// another retained package manifest also names are left out.
    pub(super) fn crate_manifests(&self) -> Vec<CrateManifest<'_>> {
        let mut result = Vec::new();
        for (source_set, set) in &self.sets {
            let mut roots: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
            // A file another retained package manifest, member or not, also names as a target
            // root has no sole owner, so it binds no package.
            for (path, root) in set
                .roots
                .iter()
                .filter(|(path, _)| !set.shared.contains(*path))
            {
                roots.entry(root.member).or_default().push(path);
            }
            for (member, roots) in roots {
                let member = &set.members[member];
                let library = member
                    .library
                    .as_deref()
                    .filter(|library| roots.contains(library));
                result.push(CrateManifest {
                    source_set,
                    package: &member.package,
                    dir: &member.dir,
                    table: &member.table,
                    root: &set.workspaces[member.workspace].dir,
                    inherited: set.workspaces[member.workspace].inherited.as_ref(),
                    roots,
                    library,
                    set,
                    cross_declarations: &member.cross_declarations,
                });
            }
        }
        result
    }

    /// The captured manifests a package or member needs that prove nothing (#1269).
    pub(super) fn unproved(&self) -> &[(String, String)] {
        &self.unproved
    }

    /// The nested workspace roots the comparisons of #1269 read (#1569).
    pub(super) fn nested_roots(&self) -> &NestedRoots {
        &self.nested
    }

    /// The directories of the checkout root workspace's proved members, `""` for the root
    /// package (#1636).
    pub(super) fn checkout_members(&self) -> BTreeSet<String> {
        self.sets
            .values()
            .flat_map(|set| {
                set.members
                    .iter()
                    .filter(|member| {
                        set.workspaces
                            .get(member.workspace)
                            .is_some_and(|root| root.dir.is_empty())
                    })
                    .map(|member| member.dir.clone())
            })
            .collect()
    }

    /// The package names of every proved member, crate roots or not (#1269).
    pub(super) fn member_packages(&self) -> std::collections::BTreeSet<&str> {
        self.sets
            .values()
            .flat_map(|set| set.members.iter().map(|member| member.package.as_str()))
            .collect()
    }

    /// Each proved member's package name and directory (`""` for the root package), so a
    /// rules file can tell the members of its own scope (#1569, slice 3).
    pub(super) fn member_dirs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.sets.values().flat_map(|set| {
            set.members
                .iter()
                .map(|member| (member.package.as_str(), member.dir.as_str()))
        })
    }

    /// Whether `path` is under the directory of a nested workspace root that is not
    /// disjoint from every other root, and so adds nothing (#1569).
    pub(super) fn refused(&self, source_set: &str, path: &str) -> bool {
        self.sets.get(source_set).is_some_and(|set| {
            !set.refused.is_empty() && ancestors(path).any(|dir| set.refused.contains(dir))
        })
    }

    /// The crate root at `path`, when a proved member owns it alone.
    pub(super) fn crate_root(&self, source_set: &str, path: &str) -> Option<&CrateRoot> {
        self.sets.get(source_set)?.roots.get(path)
    }

    /// Whether the crate rooted at `path` is proved to be of edition 2018 or later: its
    /// package proves it, no other retained package manifest names the file as a target
    /// root, the file is in no directory another one discovers targets in, and no retained
    /// package manifest names a target root by an absolute path.
    pub(super) fn uniform_paths(&self, source_set: &str, path: &str) -> bool {
        self.sets.get(source_set).is_some_and(|set| {
            !set.absolute
                && !set.shared.contains(path)
                && set.roots.get(path).is_some_and(|root| {
                    let member = &set.members[root.member];
                    member.uniform_paths
                        && !set
                            .discovered
                            .iter()
                            .any(|(dir, targets)| *dir != member.dir && path.starts_with(targets))
                })
        })
    }

    /// New cross-workspace names with multiple independently proved library targets.
    /// Slice-1 bindings, including a binary's own library, keep precedence.
    pub(super) fn extern_conflicts(
        &self,
        source_set: &str,
        from: &CrateRoot,
        declared_external: impl Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let Some(set) = self.sets.get(source_set) else {
            return BTreeSet::new();
        };
        let member = &set.members[from.member];
        member
            .cross_bindings
            .iter()
            .filter_map(|(name, targets)| {
                if member.bindings.contains_key(name)
                    || (!from.library && name == &member.crate_name)
                    || declared_external(name)
                {
                    return None;
                }
                let proved: BTreeSet<&str> = targets
                    .iter()
                    .filter_map(|&target| set.proved_library(target))
                    .collect();
                (proved.len() > 1).then(|| name.clone())
            })
            .collect()
    }

    /// The extern crate names the crate `from` binds to member libraries: each dependency on
    /// another member, and a binary's own library, with the library root file, or `None`
    /// when the name is bound but unproved (to two crates, or to a crate with no proved
    /// library root). The third value marks a newly elected cross-workspace library.
    pub(super) fn externs(
        &self,
        source_set: &str,
        from: &CrateRoot,
        declared_external: impl Fn(&str) -> bool,
    ) -> Vec<(String, Option<&str>, bool)> {
        let Some(set) = self.sets.get(source_set) else {
            return Vec::new();
        };
        let member = &set.members[from.member];
        let mut externs: Vec<_> = member
            .bindings
            .iter()
            .map(|(name, target)| {
                (
                    name.clone(),
                    target.and_then(|target| set.library(target)),
                    false,
                )
            })
            .collect();
        if !from.library && !member.bindings.contains_key(&member.crate_name) {
            externs.push((member.crate_name.clone(), set.library(from.member), false));
        }
        // Select new names only after independent slice-1 bindings (including a
        // binary's own library) and declared external bindings are fixed. New entries never create
        // placeholders that can suppress another candidate in this group.
        for (name, targets) in &member.cross_bindings {
            if externs.iter().any(|(existing, _, _)| existing == name) || declared_external(name) {
                continue;
            }
            let proved: BTreeSet<&str> = targets
                .iter()
                .filter_map(|&target| set.proved_library(target))
                .collect();
            let target = if proved.len() == 1
                && targets
                    .iter()
                    .all(|&target| set.proved_library(target).is_some())
            {
                proved.first().copied()
            } else {
                None
            };
            externs.push((name.clone(), target, target.is_some()));
        }
        externs
    }
}

/// The nested Cargo workspace roots of one captured revision as the semantic producer plans
/// them (#1636), each by its directory, in path order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NestedWorkspacePlan {
    /// The proved nested roots (#1569).
    pub proved: Vec<String>,
    /// The nested roots that parse and are refused for overlapping another root.
    pub refused: Vec<String>,
    /// The proved roots a `path` dependency of a proved member of the checkout root workspace
    /// reaches: the checkout root's own analysis loads their crates.
    pub reached: BTreeSet<String>,
}

/// The nested workspace roots of the retained `Cargo.toml` files `manifests` (path and bytes,
/// `None` when unreadable), by the #1569 proof, bounded by `limit` units of work. Nothing is
/// executed. A bound past `limit` is the typed `bounded_work` error.
pub(crate) fn nested_workspace_plan(
    manifests: &[(String, Option<Vec<u8>>)],
    limit: usize,
) -> Result<NestedWorkspacePlan> {
    let inputs: Vec<ManifestInput> = manifests
        .iter()
        .filter(|(path, _)| path == ROOT || path.ends_with("/Cargo.toml"))
        .map(|(path, bytes)| ManifestInput {
            source_set_id: String::new(),
            native_revision_id: String::new(),
            dependency_hash: String::new(),
            path: path.clone(),
            content_hash: None,
            bytes: bytes.clone(),
        })
        .collect();
    let mut work = Work::new(limit);
    let mut check = || Ok(());
    let workspace = Workspace::new(&inputs, &mut work, &mut check)?;
    let dir = |path: &str| {
        path.strip_suffix(ROOT)
            .map(|dir| dir.trim_end_matches('/').to_owned())
            .unwrap_or_default()
    };
    let nested = workspace.nested_roots();
    let mut roots = NestedWorkspacePlan {
        proved: nested.proved.iter().map(|(_, path, _)| dir(path)).collect(),
        refused: nested.refused.iter().map(|(_, path)| dir(path)).collect(),
        reached: BTreeSet::new(),
    };
    roots.proved.sort();
    roots.refused.sort();
    // A proved root the checkout root workspace's own analysis loads: a `path` dependency of one
    // of its proved members (the root package included) names a directory inside it, directly
    // or through the checkout root's `[workspace.dependencies]` with `workspace = true`.
    // rust-analyzer loads every member and each member's path dependencies, so that is proof of
    // coverage. A path named anywhere else proves nothing and suppresses no root (#1636).
    let proved: BTreeSet<&str> = roots.proved.iter().map(String::as_str).collect();
    let members = workspace.checkout_members();
    let by_dir: BTreeMap<String, &ManifestInput> = inputs
        .iter()
        .map(|input| (dir(&input.path), input))
        .collect();
    let inherited = match by_dir.get("") {
        Some(root) => parse(root, &mut work)?.and_then(|table| {
            table
                .get("workspace")?
                .as_table()?
                .get("dependencies")?
                .as_table()
                .cloned()
        }),
        None => None,
    };
    for member in &members {
        let Some(table) = by_dir
            .get(member.as_str())
            .map(|input| parse(input, &mut work))
            .transpose()?
            .flatten()
        else {
            continue;
        };
        for (_, entries) in declaration_tables(&table) {
            for (key, entry) in entries {
                ensure!(
                    work.charge(1),
                    "bounded_work: nested workspace path dependencies"
                );
                let Some(entry) = entry.as_table() else {
                    continue;
                };
                let target = match entry.get("workspace") {
                    Some(toml::Value::Boolean(true)) => inherited
                        .as_ref()
                        .and_then(|shared| shared.get(key)?.as_table()?.get("path")?.as_str())
                        .and_then(|path| join("", path)),
                    _ => entry
                        .get("path")
                        .and_then(toml::Value::as_str)
                        .and_then(|path| join(member, path)),
                };
                let Some(target) = target else {
                    continue;
                };
                // The proved root holding the target, by its ancestors: bounded by the depth.
                for dir in std::iter::once(target.as_str()).chain(ancestors(&target)) {
                    ensure!(
                        work.charge(1),
                        "bounded_work: nested workspace path dependencies"
                    );
                    if proved.contains(dir) {
                        roots.reached.insert(dir.to_owned());
                        break;
                    }
                }
            }
        }
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(path: &str, text: &str) -> ManifestInput {
        ManifestInput {
            source_set_id: "s".into(),
            native_revision_id: "r".into(),
            dependency_hash: "d".into(),
            path: path.into(),
            content_hash: Some("h".into()),
            bytes: Some(text.as_bytes().to_vec()),
        }
    }

    fn workspace(files: &[(&str, &str)]) -> Workspace {
        let manifests: Vec<_> = files.iter().map(|(p, t)| manifest(p, t)).collect();
        Workspace::new(&manifests, &mut Work::new(1_000_000), &mut || Ok(())).unwrap()
    }

    const ROOT_TOML: &str = "[workspace]\nmembers = ['crates/*']\nexclude = ['crates/skip']\n[workspace.dependencies]\nshared = { path = 'crates/shared' }\n";

    /// Edition 2018 or later is proved only by a literal or root-inherited `edition`.
    #[test]
    fn uniform_paths_need_a_proved_edition() {
        let ws = workspace(&[
            (
                "Cargo.toml",
                "[workspace]\nmembers = ['*', 'host/*/*', 'implicit/sharer']\n[workspace.package]\nedition = '2021'\n",
            ),
            (
                "inherits/Cargo.toml",
                "[package]\nname = 'inherits'\nedition.workspace = true\n",
            ),
            (
                "literal/Cargo.toml",
                "[package]\nname = 'literal'\nedition = '2018'\n",
            ),
            ("absent/Cargo.toml", "[package]\nname = 'absent'\n"),
            (
                "old/Cargo.toml",
                "[package]\nname = 'old'\nedition = '2015'\n",
            ),
            (
                "target/Cargo.toml",
                "[package]\nname = 'target'\nedition = '2021'\n[[bin]]\nname = 'target'\nedition = '2015'\n",
            ),
            (
                "elsewhere/Cargo.toml",
                "[package]\nname = 'elsewhere'\nedition.workspace = true\nworkspace = '../other'\n",
            ),
            // Any target can set an edition of its own and compile any file under it.
            (
                "example/Cargo.toml",
                "[package]\nname = 'example'\nedition = '2021'\n[[example]]\nname = 'old'\nedition = '2015'\npath = 'src/lib.rs'\ncrate-type = ['lib']\n",
            ),
            (
                "test/Cargo.toml",
                "[package]\nname = 'test'\nedition = '2021'\n[[test]]\nname = 't'\nedition = '2021'\n",
            ),
            (
                "bench/Cargo.toml",
                "[package]\nname = 'bench'\nedition = '2021'\n[[bench]]\nname = 'b'\nedition = '2018'\n",
            ),
            (
                "lib/Cargo.toml",
                "[package]\nname = 'lib'\nedition = '2021'\n[lib]\nedition = '2021'\n",
            ),
            (
                "shape/Cargo.toml",
                "bin = ['not a table']\n[package]\nname = 'shape'\nedition = '2021'\n",
            ),
            (
                "unstable/Cargo.toml",
                "cargo-features = ['edition2027']\n[package]\nname = 'unstable'\nedition = '2024'\n",
            ),
            (
                "number/Cargo.toml",
                "[package]\nname = 'number'\nedition = 2021\n",
            ),
            // `plain` proves its own roots, but `borrower` names one of them as a target.
            (
                "plain/Cargo.toml",
                "[package]\nname = 'plain'\nedition = '2021'\n[[example]]\nname = 'e'\n",
            ),
            // `discovered` is a member, and its library root is also an example of `host`.
            (
                "host/Cargo.toml",
                "[package]\nname = 'host'\nedition = '2015'\n",
            ),
            (
                "host/examples/discovered/Cargo.toml",
                "[package]\nname = 'discovered'\nedition = '2021'\n[lib]\npath = 'main.rs'\n",
            ),
            (
                "host/crates/control/Cargo.toml",
                "[package]\nname = 'control'\nedition = '2021'\n",
            ),
            // A custom-build target is one more target: `builder` compiles `built`'s root.
            (
                "built/Cargo.toml",
                "[package]\nname = 'built'\nedition = '2021'\nbuild = false\n",
            ),
            (
                "builder/Cargo.toml",
                "[package]\nname = 'builder'\nedition = '2015'\nbuild = '../built/src/lib.rs'\n",
            ),
            // The conventional `build.rs` of `implicit` is `sharer`'s library root.
            (
                "implicit/Cargo.toml",
                "[package]\nname = 'implicit'\nedition = '2015'\n",
            ),
            (
                "implicit/sharer/Cargo.toml",
                "[package]\nname = 'sharer'\nedition = '2021'\n[lib]\npath = '../build.rs'\n",
            ),
            (
                "borrower/Cargo.toml",
                "[package]\nname = 'borrower'\n[[test]]\nname = 't'\npath = '../plain/src/lib.rs'\n",
            ),
        ]);
        let uniform = |member: &str| ws.uniform_paths("s", &format!("{member}/src/lib.rs"));
        assert!(uniform("inherits"));
        assert!(uniform("literal"));
        for member in [
            "absent",
            "old",
            "target",
            "elsewhere",
            "unknown",
            "example",
            "test",
            "bench",
            "lib",
            "shape",
            "unstable",
            "number",
            "plain",
            "borrower",
            "built",
            "builder",
        ] {
            assert!(!uniform(member), "{member}");
        }
        assert!(ws.uniform_paths("s", "plain/src/main.rs"));
        assert!(ws.uniform_paths("s", "built/src/main.rs"));
        assert!(!ws.uniform_paths("s", "implicit/build.rs"));
        assert!(!ws.uniform_paths("s", "host/examples/discovered/main.rs"));
        assert!(ws.uniform_paths("s", "host/crates/control/src/lib.rs"));
        assert!(ws.uniform_paths("s", "literal/src/main.rs"));
        assert!(!ws.uniform_paths("other", "literal/src/lib.rs"));
        // An absolute target or build path anywhere relates to no file, so nothing is proved.
        let package = "[package]\nname = 'modern'\nedition = '2021'\n";
        for other in [
            "[package]\nname = 'old'\n[lib]\npath = '/checkout/src/lib.rs'\n",
            "[package]\nname = 'old'\nbuild = '/checkout/src/lib.rs'\n",
            "[package]\nname = 'old'\n[[test]]\nname = 't'\npath = 'C:\\\\checkout\\\\src\\\\lib.rs'\n",
        ] {
            let ws = workspace(&[("Cargo.toml", package), ("old/Cargo.toml", other)]);
            assert!(!ws.uniform_paths("s", "src/lib.rs"), "{other}");
        }
        let ws = workspace(&[
            ("Cargo.toml", package),
            ("old/Cargo.toml", "[package]\nname = 'old'\nbuild = false\n"),
        ]);
        assert!(ws.uniform_paths("s", "src/lib.rs"));
    }

    #[test]
    fn members_bind_path_renamed_and_inherited_dependencies() {
        let ws = workspace(&[
            ("Cargo.toml", ROOT_TOML),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = 'app'\n[dependencies]\ncore-lib = { path = '../core' }\nalias = { package = 'util', path = '../util' }\nshared = { workspace = true }\nserde = '1'\n",
            ),
            ("crates/core/Cargo.toml", "[package]\nname = 'core-lib'\n"),
            (
                "crates/util/Cargo.toml",
                "[package]\nname = 'util'\n[lib]\nname = 'utl'\npath = 'lib.rs'\n",
            ),
            ("crates/shared/Cargo.toml", "[package]\nname = 'shared'\n"),
            ("crates/skip/Cargo.toml", "[package]\nname = 'skip'\n"),
        ]);
        let app = ws
            .crate_root("s", "crates/app/src/main.rs")
            .unwrap()
            .clone();
        assert!(!app.library);
        let externs: BTreeMap<_, _> = ws
            .externs("s", &app, |_| false)
            .into_iter()
            .map(|(name, target, _)| (name, target))
            .collect();
        assert_eq!(
            externs,
            BTreeMap::from([
                ("alias".to_owned(), Some("crates/util/lib.rs")),
                ("core_lib".to_owned(), Some("crates/core/src/lib.rs")),
                ("shared".to_owned(), Some("crates/shared/src/lib.rs")),
                // The binary's own package has no library root here.
                ("app".to_owned(), Some("crates/app/src/lib.rs")),
            ])
        );
        assert!(ws.crate_root("s", "crates/skip/src/lib.rs").is_none());
    }

    /// `workspace = true` takes the root entry's `package`; a member-side `package` beside
    /// it is ignored, as Cargo ignores it (#1265).
    #[test]
    fn an_inherited_renamed_path_dependency_uses_the_workspace_package() {
        let ws = workspace(&[
            (
                "Cargo.toml",
                "[workspace]\nmembers = ['crates/*']\n[workspace.dependencies]\nwire = { path = 'crates/wire', package = 'real-wire' }\n",
            ),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = 'app'\n[dependencies]\nwire = { workspace = true, package = 'ignored' }\n",
            ),
            ("crates/wire/Cargo.toml", "[package]\nname = 'real-wire'\n"),
        ]);
        let app = ws.crate_root("s", "crates/app/src/lib.rs").unwrap().clone();
        assert_eq!(
            ws.externs("s", &app, |_| false),
            vec![("wire".to_owned(), Some("crates/wire/src/lib.rs"), false)]
        );
        // `workspace = false`, which Cargo rejects, and an entry that itself says
        // `workspace` prove nothing, whatever path they name.
        let ws = workspace(&[
            (
                "Cargo.toml",
                "[workspace]\nmembers = ['crates/*']\n[workspace.dependencies]\nnested = { workspace = true, path = 'crates/wire', package = 'real-wire' }\n",
            ),
            (
                "crates/app/Cargo.toml",
                "[package]\nname = 'app'\n[dependencies]\noff = { workspace = false, path = '../wire', package = 'real-wire' }\nnested = { workspace = true }\n",
            ),
            ("crates/wire/Cargo.toml", "[package]\nname = 'real-wire'\n"),
        ]);
        let app = ws.crate_root("s", "crates/app/src/lib.rs").unwrap().clone();
        assert_eq!(
            ws.externs("s", &app, |_| false),
            vec![
                ("nested".to_owned(), None, false),
                ("off".to_owned(), None, false)
            ]
        );
    }

    /// A root another retained package manifest also names, member or not, has no sole
    /// owner, so no package binds there (#1265).
    #[test]
    fn a_shared_root_publishes_no_crate_manifest() {
        let ws = workspace(&[
            (
                "Cargo.toml",
                "[package]\nname = 'root'\n[workspace]\nexclude = ['tools/probe']\n",
            ),
            (
                "tools/probe/Cargo.toml",
                "[package]\nname = 'probe'\n[lib]\npath = '../../src/lib.rs'\n",
            ),
        ]);
        assert!(ws.crate_root("s", "src/lib.rs").is_some());
        let roots: Vec<_> = ws
            .crate_manifests()
            .into_iter()
            .flat_map(|manifest| manifest.roots)
            .collect();
        assert_eq!(roots, ["src/main.rs"]);
    }

    #[test]
    fn a_binary_binds_its_own_library_beside_explicit_bins() {
        let ws = workspace(&[(
            "Cargo.toml",
            "[package]\nname = 'my-tool'\nedition = '2021'\n[[bin]]\nname = 'stub'\npath = 'src/bin/stub.rs'\n",
        )]);
        let main = ws.crate_root("s", "src/main.rs").unwrap().clone();
        assert!(!main.library);
        assert_eq!(
            ws.externs("s", &main, |_| false),
            vec![("my_tool".to_owned(), Some("src/lib.rs"), false)]
        );
        let lib = ws.crate_root("s", "src/lib.rs").unwrap().clone();
        assert!(ws.externs("s", &lib, |_| false).is_empty());
        let ws = workspace(&[(
            "Cargo.toml",
            "[package]\nname = 'my-tool'\nautobins = false\n[[bin]]\nname = 'stub'\npath = 'src/bin/stub.rs'\n",
        )]);
        assert!(ws.crate_root("s", "src/main.rs").is_none());
    }

    /// `src/main.rs` follows Cargo's target auto-discovery beside explicit `[[bin]]` entries
    /// (#1190): one root when a `[[bin]]` also names it, none when a `[[bin]]` takes the
    /// package's name for another file or edition 2015 turns discovery off.
    #[test]
    fn src_main_follows_cargo_auto_discovery_beside_explicit_bins() {
        let main = |manifest: &str| {
            workspace(&[("Cargo.toml", manifest)])
                .crate_root("s", "src/main.rs")
                .cloned()
        };
        let stub = "[[bin]]\nname = 'stub'\npath = 'src/bin/stub.rs'\n";
        for named in [
            format!("[package]\nname = 'tool'\nedition = '2021'\n{stub}"),
            format!(
                "[package]\nname = 'tool'\nedition = '2021'\n{stub}[[bin]]\nname = 'tool'\npath = 'src/main.rs'\n"
            ),
            format!("[package]\nname = 'tool'\nedition = '2021'\n{stub}[[bin]]\nname = 'tool'\n"),
            format!(
                "[package]\nname = 'tool'\n{stub}[[bin]]\nname = 'main'\npath = 'src/main.rs'\n"
            ),
            format!("[package]\nname = 'tool'\nautobins = true\n{stub}"),
        ] {
            let root = main(&named).unwrap_or_else(|| panic!("{named}"));
            assert_eq!(
                root,
                CrateRoot {
                    member: 0,
                    library: false
                },
                "{named}"
            );
        }
        for unbuilt in [
            format!("[package]\nname = 'tool'\nedition = '2021'\nautobins = false\n{stub}"),
            format!("[package]\nname = 'tool'\n{stub}"),
            format!("[package]\nname = 'tool'\nedition = '2015'\n{stub}"),
            "[package]\nname = 'tool'\nedition = '2021'\n[[bin]]\nname = 'tool'\npath = 'src/bin/tool.rs'\n".to_owned(),
        ] {
            assert!(main(&unbuilt).is_none(), "{unbuilt}");
        }
        assert!(main("[package]\nname = 'tool'\n").is_some());
    }

    #[test]
    fn duplicate_package_names_and_unlisted_manifests_prove_nothing() {
        let ws = workspace(&[
            ("Cargo.toml", "[workspace]\nmembers = ['a', 'b', 'c']\n"),
            (
                "a/Cargo.toml",
                "[package]\nname = 'a'\n[dependencies]\ndup = { path = '../b' }\n",
            ),
            ("b/Cargo.toml", "[package]\nname = 'dup'\n"),
            ("c/Cargo.toml", "[package]\nname = 'dup'\n"),
            ("d/Cargo.toml", "[package]\nname = 'd'\n"),
        ]);
        let a = ws.crate_root("s", "a/src/lib.rs").unwrap().clone();
        assert_eq!(
            ws.externs("s", &a, |_| false),
            vec![("dup".to_owned(), None, false)]
        );
        assert!(ws.crate_root("s", "d/src/lib.rs").is_none());
    }

    #[test]
    fn malformed_manifests_are_skipped_without_failing() {
        for root in [
            "[workspace",
            "workspace = 1",
            "[workspace]\nmembers = 'x'",
            "\u{0}",
        ] {
            let ws = workspace(&[
                ("Cargo.toml", root),
                ("x/Cargo.toml", "[package]\nname='x'\n"),
            ]);
            assert!(ws.crate_root("s", "x/src/lib.rs").is_none(), "{root}");
        }
        let ws = workspace(&[
            ("Cargo.toml", "[workspace]\nmembers = ['x', 'y']\n"),
            ("x/Cargo.toml", "[package"),
            ("y/Cargo.toml", "[package]\nname = 'y'\n"),
        ]);
        assert!(ws.crate_root("s", "x/src/lib.rs").is_none());
        assert!(ws.crate_root("s", "y/src/lib.rs").is_some());
    }

    /// #1569: what the #1269 comparisons read of the nested roots. `proved` names each
    /// proved nested root with its proved members, its own package included; `unproved` every
    /// retained nested manifest that is unreadable, unparsable, or has a `workspace` key and
    /// is no proved root, whatever its role. Members, plain packages and the checkout's root
    /// are in neither.
    #[test]
    fn nested_roots_for_the_comparisons() {
        let package = |name: &str| format!("[package]\nname = '{name}'\nedition = '2021'\n");
        let mut manifests: Vec<_> = [
            ("Cargo.toml", "[workspace]\nmembers = ['m']\n".to_owned()),
            ("m/Cargo.toml", package("m")),
            ("plain/Cargo.toml", package("plain")),
            (
                "own/Cargo.toml",
                format!("{}[workspace]\nmembers = ['b', 'x']\n", package("own")),
            ),
            ("own/b/Cargo.toml", package("b")),
            ("own/x/Cargo.toml", "[package".to_owned()),
            (
                "virt/Cargo.toml",
                "[workspace]\nmembers = ['c']\n".to_owned(),
            ),
            ("virt/c/Cargo.toml", package("c")),
            ("bad/Cargo.toml", "[workspace]\nmembers = 1\n".to_owned()),
            (
                "gained/Cargo.toml",
                format!("{}workspace = '..'\n[workspace]\n", package("gained")),
            ),
            (
                "refused/Cargo.toml",
                "[workspace]\nmembers = ['../m']\n".to_owned(),
            ),
            ("broken/Cargo.toml", "[workspace".to_owned()),
        ]
        .iter()
        .map(|(path, text)| manifest(path, text))
        .collect();
        manifests.push(ManifestInput {
            bytes: None,
            content_hash: None,
            ..manifest("unread/Cargo.toml", "")
        });
        let ws = Workspace::new(&manifests, &mut Work::new(1_000_000), &mut || Ok(())).unwrap();
        let owned = |path: &str| ("s".to_owned(), path.to_owned());
        let nested = ws.nested_roots();
        assert_eq!(
            nested.proved,
            [
                (
                    "s".to_owned(),
                    "own/Cargo.toml".to_owned(),
                    vec!["own/Cargo.toml".to_owned(), "own/b/Cargo.toml".to_owned()]
                ),
                (
                    "s".to_owned(),
                    "virt/Cargo.toml".to_owned(),
                    vec!["virt/c/Cargo.toml".to_owned()]
                ),
            ]
        );
        assert_eq!(
            nested.unproved,
            [
                owned("bad/Cargo.toml"),
                owned("broken/Cargo.toml"),
                owned("gained/Cargo.toml"),
                owned("own/x/Cargo.toml"),
                owned("refused/Cargo.toml"),
                owned("unread/Cargo.toml"),
            ]
        );
        // The standalone list is unchanged: the proved root's unparsable member only.
        assert_eq!(ws.unproved(), [owned("own/x/Cargo.toml")]);
    }

    /// #1569: the members of a proved nested root count toward the member bound, and a
    /// source set over it fails typed, never partially.
    #[test]
    fn nested_members_count_toward_the_member_bound() {
        let build = |members: usize| {
            let mut manifests = vec![
                manifest("Cargo.toml", "[package]\nname = 'outer'\n"),
                manifest("ws/Cargo.toml", "[workspace]\nmembers = ['m/*']\n"),
            ];
            manifests.extend((0..members).map(|n| {
                manifest(
                    &format!("ws/m/p{n}/Cargo.toml"),
                    &format!("[package]\nname = 'p{n}'\n"),
                )
            }));
            Workspace::new(&manifests, &mut Work::new(100_000_000), &mut || Ok(()))
        };
        let ws = build(MAX_MEMBERS - 1).unwrap();
        assert!(ws.crate_root("s", "ws/m/p0/src/lib.rs").is_some());
        assert!(ws.crate_root("s", "src/lib.rs").is_some());
        let error = build(MAX_MEMBERS).unwrap_err();
        assert_eq!(
            error.to_string(),
            "bounded_work: reference Cargo workspace members"
        );
    }

    #[test]
    fn parsing_is_charged_to_the_work_budget() {
        let manifests = [manifest("Cargo.toml", ROOT_TOML)];
        let error = Workspace::new(&manifests, &mut Work::new(4), &mut || Ok(())).unwrap_err();
        assert!(error.to_string().starts_with("bounded_work:"), "{error}");
    }
}
