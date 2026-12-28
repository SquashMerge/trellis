//! A root `tsconfig.json` whose `extends` names an npm package (#799). The run's worktree
//! is written from the retained revision only and holds no `node_modules`, so TypeScript
//! cannot resolve the package there (TS6053). In this order:
//!
//! 1. The package's config, and every config its `extends` chain reaches, is read from the
//!    checkout's own `node_modules`, read-only, bounded and executing nothing. Each file is
//!    generated under `worktree/node_modules/` at the path TypeScript knows it by: its real
//!    path when a package name found it, the path as written when a relative `extends` did
//!    (#1986). Package specifiers are rewritten to relative paths, so every relative option
//!    keeps its meaning. What the checkout's captured configs reach in those packages
//!    themselves is supplied where TypeScript looks for it; when it would find something else
//!    there, the generated tsconfig replaces the repo's as in 2.
//! 2. When the checkout has no such package or file, the generated tsconfig (#652) replaces
//!    the repo's, and the plan records the replacement under `omitted`.
//! 3. Any other failure of an `extends` is the typed `producer_config_unresolved` refusal,
//!    naming the `extends`.
//!
//! The root config is chosen as the project's settings say (#717): the `--ts-project`
//! override, else `tsconfig.json`, else `jsconfig.json` (through a generated `tsconfig.json`
//! that extends it, since scip-typescript reads only `tsconfig.json`), else the generated
//! tsconfig. A root config Trellis cannot parse is the same typed refusal.

use super::package_projects::SkipReason;
use super::profiles::{Generated, Omission, Rules};
use super::settings::{Origin, Setting, Source, TsProject};
use super::worktree::{RetainedInputs, RootInput};
use crate::capture_records::{MAX_PROJECT_CONFIG_INPUTS, is_project_config_name, language_of_path};
use crate::jsonc::parse_jsonc;
/// The typed refusal of a config, at its old path.
pub use crate::root_inputs::CONFIG_UNRESOLVED;
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// The largest config or `package.json` read from `node_modules`.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
/// The most files (configs and `package.json` manifests) one resolution reads.
pub const MAX_CHAIN_FILES: usize = 16;
/// The most paths one resolution inspects while looking files up.
pub const MAX_PROBES: usize = 256;
const TSCONFIG: &str = "tsconfig.json";
const JSCONFIG: &str = "jsconfig.json";
/// The project config scip-typescript reads when the checkout's root config is a
/// `jsconfig.json`: TypeScript gives a `jsconfig.json` `allowJs` by default, and a config
/// reached through `extends` keeps none of its file-name defaults, so this sets it.
pub const JSCONFIG_PROJECT: &[u8] =
    br#"{"extends":"./jsconfig.json","compilerOptions":{"allowJs":true}}"#;
const NODE_MODULES: &str = "node_modules";
/// The export conditions TypeScript 5.9 matches when it resolves a config's `extends`
/// (`nodeNextJsonConfigResolver`: CommonJS mode, so `require`, `types` and `node`, plus
/// `default`, which always matches). Their order here does not matter: the manifest's does.
const CONDITIONS: [&str; 4] = ["require", "types", "node", "default"];
const MAX_EXPORTS_DEPTH: usize = 8;

/// Why one `extends` could not be supplied.
#[derive(Debug)]
enum Failure {
    /// The package or its file is not in the checkout: the generated tsconfig is used.
    Missing(String),
    /// Anything else: the typed refusal.
    Invalid(String),
}

/// The `extends` entries of a config: absent, one string or an array of strings.
fn extends_of(config: &Value) -> Result<Vec<String>, Failure> {
    let invalid = || Failure::Invalid("extends is not a string or an array of strings".into());
    match config.get("extends") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(one)) => Ok(vec![one.clone()]),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned).ok_or_else(invalid))
            .collect(),
        Some(_) => Err(invalid()),
    }
}

/// A path TypeScript resolves as a file rather than as a package.
fn is_path(specifier: &str) -> bool {
    specifier.starts_with('/')
        || matches!(specifier, "." | "..")
        || specifier.starts_with("./")
        || specifier.starts_with("../")
}

/// `dir` joined with `relative`, with `.` and `..` resolved, or `None` when it climbs out of
/// the checkout.
fn join(dir: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in relative.split('/') {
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

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The directories whose `node_modules` TypeScript looks into from `from`, a directory: it and
/// its ancestors up to the checkout root, except those that are a `node_modules` themselves.
fn lookup_dirs(from: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(from), |at| (!at.is_empty()).then(|| parent(at)))
        .filter(|at| at.rsplit('/').next() != Some(NODE_MODULES))
}

/// `to` relative to the directory `from`, in the `./` or `../` form `extends` reads as a path.
fn relative(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<&str> = to.split('/').collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = from.len() - common;
    let rest = to[common..].join("/");
    if up == 0 {
        format!("./{rest}")
    } else {
        format!("{}{rest}", "../".repeat(up))
    }
}

/// A package specifier's name (`pkg` or `@scope/pkg`) and its subpath, if any.
fn split_package(specifier: &str) -> Option<(String, Option<String>)> {
    let segments: Vec<&str> = specifier.split('/').collect();
    let take = if specifier.starts_with('@') { 2 } else { 1 };
    if segments.len() < take {
        return None;
    }
    let valid = |segment: &str| {
        !segment.is_empty()
            && !matches!(segment, "." | "..")
            && !segment.contains(['\\', '\0', ':'])
    };
    let (name, rest) = segments.split_at(take);
    if !name.iter().all(|segment| valid(segment)) || (take == 2 && name[0] == "@") {
        return None;
    }
    let subpath = (!rest.is_empty()).then(|| rest.join("/"));
    Some((name.join("/"), subpath))
}

/// A package's `exports`, with every object's properties in source order: conditions are
/// matched in the order the manifest lists them, as Node and TypeScript match them.
/// (`serde_json::Value` sorts object keys, which would put `default` before `types`.)
#[derive(Debug)]
enum Exports {
    Target(String),
    List(Vec<Exports>),
    Object(Vec<(String, Exports)>),
    Other,
}

impl<'de> serde::Deserialize<'de> for Exports {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Exports;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a package.json exports value")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Exports, E> {
                Ok(Exports::Target(value.to_owned()))
            }

            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Exports, E> {
                Ok(Exports::Other)
            }

            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Exports, E> {
                Ok(Exports::Other)
            }

            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Exports, E> {
                Ok(Exports::Other)
            }

            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Exports, E> {
                Ok(Exports::Other)
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Exports, E> {
                Ok(Exports::Other)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Exports, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Exports::List(items))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Exports, A::Error> {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Exports>()? {
                    entries.push((key, value));
                }
                Ok(Exports::Object(entries))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The two `package.json` fields a config lookup reads.
#[derive(Debug, serde::Deserialize)]
struct Manifest {
    exports: Option<Exports>,
    tsconfig: Option<Value>,
}

/// What is at a path, without following anything but the checkout's own directories.
enum Kind {
    Absent,
    File,
    Dir,
    Other,
}

/// A config under `node_modules`: its checkout-relative path, and whether TypeScript reads it
/// at its real path (found by package name) where that is another one, because `node_modules`
/// itself is a link. What it extends is then looked up from the real path, and the worktree
/// has it there.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    path: String,
    real: bool,
}

/// The configs one root `extends` reaches, read from a checkout.
struct Chain<'a> {
    workspace: &'a Path,
    /// The checkout's `node_modules`, canonical: every file read must really be under it.
    node_modules: Option<PathBuf>,
    /// `node_modules` is itself a link that leads out of the checkout: it counts as missing.
    linked_out: bool,
    /// The checkout-relative real path of `node_modules`: not its own when it is a link.
    real_root: String,
    /// Supplied files, with the bytes the worktree gets.
    files: BTreeMap<Place, Vec<u8>>,
    /// Every place a config was needed at, also where supplying it failed.
    needed: std::collections::BTreeSet<Place>,
    /// Paths still being read, so a cycle is refused instead of followed.
    reading: Vec<String>,
    /// Files read from `node_modules` (configs and manifests) by real path, at most
    /// `MAX_CHAIN_FILES`: one file supplied at two paths is read once.
    read: BTreeMap<PathBuf, Vec<u8>>,
    /// Paths inspected, against `MAX_PROBES`.
    probes: usize,
    /// Package lookups admit ancestor node_modules, not just the authored root's.
    package: Option<PackageScope<'a>>,
    limit_exceeded: bool,
    captured_failure: bool,
}

struct PackageScope<'a> {
    checkout: PathBuf,
    roots: BTreeSet<PathBuf>,
    from: BTreeMap<String, BTreeSet<PathBuf>>,
    inputs: &'a RetainedInputs,
    captured: BTreeSet<String>,
    bases: BTreeMap<Place, BTreeSet<String>>,
}

impl PackageScope<'_> {
    fn relative(&self, real: &Path) -> Option<String> {
        let relative = real.strip_prefix(&self.checkout).ok()?.to_str()?;
        (relative.split('/').any(|part| part == NODE_MODULES)
            && self.roots.iter().any(|root| real.starts_with(root)))
        .then(|| relative.to_owned())
    }
}

impl<'a> Chain<'a> {
    fn new(workspace: &'a Path, root: &str) -> Self {
        let checkout = fs::canonicalize(workspace).ok();
        let node_modules = fs::canonicalize(workspace.join(NODE_MODULES)).ok();
        let inside = |real: &PathBuf| {
            checkout
                .as_ref()
                .is_some_and(|checkout| real != checkout && real.starts_with(checkout))
        };
        Self {
            workspace,
            real_root: node_modules
                .as_ref()
                .zip(checkout.as_ref())
                .and_then(|(real, checkout)| real.strip_prefix(checkout).ok())
                .map_or_else(
                    || NODE_MODULES.to_owned(),
                    |real| real.to_string_lossy().into_owned(),
                ),
            linked_out: node_modules.as_ref().is_some_and(|real| !inside(real)),
            node_modules: node_modules.filter(inside),
            files: BTreeMap::new(),
            needed: std::collections::BTreeSet::new(),
            reading: vec![root.to_owned()],
            read: BTreeMap::new(),
            probes: 0,
            package: None,
            limit_exceeded: false,
            captured_failure: false,
        }
    }

    fn package(workspace: &'a Path, inputs: &'a RetainedInputs) -> Result<Self, Failure> {
        let mut chain = Self::new(workspace, "");
        chain.package = Some(PackageScope {
            checkout: fs::canonicalize(workspace)
                .map_err(|error| Failure::Invalid(error.to_string()))?,
            roots: BTreeSet::new(),
            from: BTreeMap::new(),
            inputs,
            captured: BTreeSet::new(),
            bases: BTreeMap::new(),
        });
        Ok(chain)
    }

    fn allow_from(&mut self, from: &str) -> Result<(), Failure> {
        let Some(scope) = &mut self.package else {
            return Ok(());
        };
        if let Some(roots) = scope.from.get(from) {
            scope.roots = roots.clone();
            return Ok(());
        }
        let mut roots = BTreeSet::new();
        for at in lookup_dirs(from) {
            let path = join(at, NODE_MODULES)
                .ok_or_else(|| Failure::Invalid("leaves the checkout".into()))?;
            if !matches!(self.kind(&path)?, Kind::Dir) {
                continue;
            }
            if let Ok(real) = fs::canonicalize(self.path(&path)) {
                let scope = self.package.as_ref().expect("package scope");
                if real != scope.checkout && real.starts_with(&scope.checkout) {
                    roots.insert(real);
                }
            }
        }
        let scope = self.package.as_mut().expect("package scope");
        scope.roots = roots.clone();
        scope.from.insert(from.to_owned(), roots);
        Ok(())
    }

    /// Refuse to look into a `node_modules` that leads out of the checkout, as if it were not
    /// there: a repository can hold such a link, and nothing outside is read for it.
    fn installed(&self) -> Result<(), Failure> {
        if self.package.is_none() && self.linked_out {
            return Err(Failure::Missing(
                "node_modules is a link that leads out of the checkout, so it counts as missing"
                    .into(),
            ));
        }
        Ok(())
    }

    /// The path under `node_modules` of a config found by package name, as a [`Place`].
    fn found_by_name(&self, path: String) -> Place {
        Place {
            path,
            real: self.package.is_none() && self.real_root != NODE_MODULES,
        }
    }

    /// The checkout-relative path TypeScript reads the config at, and the worktree has it at.
    fn read_at(&self, place: &Place) -> String {
        match place.path.strip_prefix(NODE_MODULES) {
            Some(inside) if place.real => format!("{}{inside}", self.real_root),
            _ => place.path.clone(),
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.workspace.join(relative)
    }

    /// What `relative` is. Only absence is `Absent`; any other error is a refusal.
    fn kind(&mut self, relative: &str) -> Result<Kind, Failure> {
        self.probes += 1;
        if self.probes > MAX_PROBES {
            self.limit_exceeded = true;
            return Err(Failure::Invalid(format!(
                "the extends lookup inspects more than {MAX_PROBES} paths"
            )));
        }
        match fs::metadata(self.path(relative)) {
            Ok(meta) if meta.is_file() => Ok(Kind::File),
            Ok(meta) if meta.is_dir() => Ok(Kind::Dir),
            Ok(_) => Ok(Kind::Other),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(Kind::Absent)
            }
            Err(error) => Err(Failure::Invalid(format!("{relative}: {error}"))),
        }
    }

    /// At most `MAX_FILE_BYTES` of a regular file whose real path is under the checkout's
    /// `node_modules`. The type is checked before the file is opened, so a FIFO or device is
    /// never opened.
    fn read(&mut self, relative: &str) -> Result<Vec<u8>, Failure> {
        let path = self.path(relative);
        let real = fs::canonicalize(&path)
            .map_err(|error| Failure::Invalid(format!("{relative}: {error}")))?;
        if self
            .package
            .as_ref()
            .is_some_and(|scope| scope.relative(&real).is_none())
        {
            return Err(outside(relative));
        }
        if let Some(bytes) = self.read.get(&real) {
            return Ok(bytes.clone());
        }
        if self.read.len() == MAX_CHAIN_FILES {
            self.limit_exceeded = true;
            return Err(Failure::Invalid(format!(
                "the extends chain reads more than {MAX_CHAIN_FILES} files"
            )));
        }
        let inside = match &self.package {
            Some(scope) => scope.relative(&real).is_some(),
            None => self
                .node_modules
                .as_ref()
                .is_some_and(|node_modules| real.starts_with(node_modules)),
        };
        if !inside {
            return Err(outside(relative));
        }
        let meta = fs::metadata(&real)
            .map_err(|error| Failure::Invalid(format!("{relative}: {error}")))?;
        if !meta.is_file() {
            return Err(Failure::Invalid(format!(
                "{relative} is not a regular file"
            )));
        }
        let too_large =
            || Failure::Invalid(format!("{relative} is larger than {MAX_FILE_BYTES} bytes"));
        if meta.len() > MAX_FILE_BYTES {
            self.limit_exceeded = true;
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        fs::File::open(&real)
            .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|error| Failure::Invalid(format!("{relative}: {error}")))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            self.limit_exceeded = true;
            return Err(too_large());
        }
        self.read.insert(real, bytes.clone());
        Ok(bytes)
    }

    /// The config file a package specifier names, at its real path.
    fn resolve_package(&mut self, specifier: &str, from_dir: &str) -> Result<Place, Failure> {
        let found = self.find_package(specifier, from_dir)?;
        Ok(self.found_by_name(self.real(&found)?))
    }

    /// The config file a package specifier names, where the lookup finds it. The
    /// `node_modules` of each of [`lookup_dirs`] is tried in turn: a package directory that
    /// gives no config, also because its `exports` has none for the specifier, passes the
    /// lookup outward.
    fn find_package(&mut self, specifier: &str, from_dir: &str) -> Result<String, Failure> {
        self.allow_from(from_dir)?;
        let (name, subpath) = split_package(specifier)
            .ok_or_else(|| Failure::Invalid("is not a valid package name".into()))?;
        self.installed()?;
        let mut last = format!("package {name} is not in the checkout's node_modules");
        for at in lookup_dirs(from_dir) {
            let package = join(at, &format!("{NODE_MODULES}/{name}"))
                .ok_or_else(|| Failure::Invalid("leaves the checkout".into()))?;
            if !matches!(self.kind(&package)?, Kind::Dir) {
                continue;
            }
            match self.resolve_in(&package, subpath.as_deref(), specifier)? {
                Ok(path) => return Ok(path),
                Err(reason) => last = reason,
            }
        }
        Err(Failure::Missing(last))
    }

    /// The checkout-relative real path of a config found by package name. TypeScript resolves
    /// such a config through its links (pnpm's `node_modules/preset` leads into `.pnpm`), and
    /// looks up what that config extends, and bases its relative options, from there (#1986).
    fn real(&self, relative: &str) -> Result<String, Failure> {
        let real = fs::canonicalize(self.path(relative))
            .map_err(|error| Failure::Invalid(format!("{relative}: {error}")))?;
        if let Some(scope) = &self.package {
            return scope.relative(&real).ok_or_else(|| outside(relative));
        }
        let inside = self
            .node_modules
            .as_ref()
            .and_then(|node_modules| real.strip_prefix(node_modules).ok())
            .ok_or_else(|| outside(relative))?;
        let inside = inside
            .to_str()
            .ok_or_else(|| Failure::Invalid(format!("{relative} has a non-UTF-8 real path")))?;
        Ok(format!("{NODE_MODULES}/{inside}"))
    }

    /// The config `specifier` names inside one package directory, or why it has none. With
    /// `exports`, only what they name is looked for.
    fn resolve_in(
        &mut self,
        package: &str,
        subpath: Option<&str>,
        specifier: &str,
    ) -> Result<Result<String, String>, Failure> {
        let manifest_path = format!("{package}/package.json");
        let manifest: Option<Manifest> = match self.kind(&manifest_path)? {
            Kind::Absent => None,
            Kind::File => {
                let bytes = self.read(&manifest_path)?;
                Some(serde_json::from_slice(&bytes).map_err(|_| {
                    Failure::Invalid(format!("{manifest_path} is not a valid package.json"))
                })?)
            }
            Kind::Dir | Kind::Other => {
                return Err(Failure::Invalid(format!(
                    "{manifest_path} is not a regular file"
                )));
            }
        };
        let key = subpath.map_or_else(|| ".".to_owned(), |sub| format!("./{sub}"));
        // `(candidate, whether a directory there is passed over)`.
        let candidates: Vec<(String, bool)> = match manifest
            .as_ref()
            .and_then(|manifest| manifest.exports.as_ref())
        {
            Some(exports) => export_targets(exports, &key)?
                .into_iter()
                .map(|target| (target, false))
                .collect(),
            None => match subpath {
                Some(sub) => vec![
                    (sub.to_owned(), true),
                    (format!("{sub}.json"), false),
                    (format!("{sub}/tsconfig.json"), false),
                ],
                None => manifest
                    .as_ref()
                    .and_then(|manifest| manifest.tsconfig.as_ref())
                    .and_then(Value::as_str)
                    .map(|field| (field.to_owned(), false))
                    .into_iter()
                    .chain([("tsconfig.json".to_owned(), false)])
                    .collect(),
            },
        };
        for (candidate, directory_passes) in candidates {
            let path = join(package, &candidate)
                .filter(|path| path.starts_with(&format!("{package}/")))
                .ok_or_else(|| Failure::Invalid(format!("{candidate} leaves {package}")))?;
            match self.kind(&path)? {
                Kind::File => return Ok(Ok(path)),
                Kind::Absent => {}
                Kind::Dir if directory_passes => {}
                Kind::Dir | Kind::Other => {
                    return Err(Failure::Invalid(format!("{path} is not a regular file")));
                }
            }
        }
        Ok(Err(format!("{package} has no config file for {specifier}")))
    }

    /// The file a relative `extends` names, from the config at `from`: the path itself, else
    /// with `.json` added, as TypeScript tries them. It must stay under `node_modules`, also
    /// from the path TypeScript reads `from` at.
    fn resolve_path(&mut self, specifier: &str, from: &Place) -> Result<Place, Failure> {
        self.allow_from(parent(&from.path))?;
        let real = from.real;
        let place = |path: String| Place { path, real };
        if specifier.starts_with('/') {
            return Err(Failure::Invalid("is an absolute path".into()));
        }
        let read = join(parent(&self.read_at(from)), specifier);
        let path = join(parent(&from.path), specifier)
            .filter(|path| {
                if self.package.is_some() {
                    path.split('/').any(|part| part == NODE_MODULES)
                } else {
                    path.starts_with(&format!("{NODE_MODULES}/"))
                }
            })
            .filter(|path| Some(self.read_at(&place(path.clone()))) == read)
            .ok_or_else(|| Failure::Invalid("leaves the checkout's node_modules".into()))?;
        self.installed()?;
        match self.kind(&path)? {
            Kind::File => return Ok(place(path)),
            Kind::Absent | Kind::Dir if !path.ends_with(".json") => {}
            Kind::Absent => return Err(Failure::Missing(format!("{path} is missing"))),
            Kind::Dir | Kind::Other => {
                return Err(Failure::Invalid(format!("{path} is not a regular file")));
            }
        }
        let path = format!("{path}.json");
        match self.kind(&path)? {
            Kind::File => Ok(place(path)),
            Kind::Absent => Err(Failure::Missing(format!("{path} is missing"))),
            Kind::Dir | Kind::Other => {
                Err(Failure::Invalid(format!("{path} is not a regular file")))
            }
        }
    }

    /// Read the config at `place` and everything its `extends` reaches.
    fn supply(&mut self, place: &Place) -> Result<(), Failure> {
        let path = place.path.as_str();
        if self.reading.iter().any(|reading| reading == path) {
            return Err(Failure::Invalid(format!("{path} extends itself")));
        }
        self.needed.insert(place.clone());
        if self.files.contains_key(place) {
            if let Some(scope) = &mut self.package
                && let Some(bases) = scope.bases.get(place)
            {
                scope.captured.extend(bases.iter().cloned());
            }
            return Ok(());
        }
        let bytes = self.read(path)?;
        let mut config = parse_jsonc(&bytes)
            .filter(Value::is_object)
            .ok_or_else(|| Failure::Invalid(format!("{path} is not a JSON object")))?;
        let extends = extends_of(&config).map_err(|failure| within(failure, path))?;
        self.reading.push(path.to_owned());
        let mut rewritten = Vec::with_capacity(extends.len());
        let mut changed = false;
        let mut captured = BTreeSet::new();
        for specifier in &extends {
            if let Some(scope) = &self.package
                && is_path(specifier)
                && !specifier.starts_with('/')
                && let Some(joined) = join(parent(&self.read_at(place)), specifier)
            {
                if let Some(base) = candidates(joined.clone())
                    .into_iter()
                    .find(|path| scope.inputs.config.iter().any(|file| file.path == *path))
                {
                    captured.insert(base);
                    rewritten.push(specifier.clone());
                    continue;
                }
                if !joined.split('/').any(|part| part == NODE_MODULES) {
                    self.captured_failure = true;
                    return Err(Failure::Missing(format!(
                        "{path} extends {specifier}, which is not captured"
                    )));
                }
            }
            let target = if is_path(specifier) {
                self.resolve_path(specifier, place)
            } else {
                self.resolve_package(specifier, parent(&self.read_at(place)))
            }
            .map_err(|failure| within(failure, &format!("{path} extends \"{specifier}\"")))?;
            self.supply(&target)?;
            if let Some(scope) = &self.package
                && let Some(bases) = scope.bases.get(&target)
            {
                captured.extend(bases.iter().cloned());
            }
            if is_path(specifier) {
                rewritten.push(specifier.clone());
            } else {
                let from = self.read_at(place);
                rewritten.push(relative(parent(&from), &self.read_at(&target)));
                changed = true;
            }
        }
        self.reading.pop();
        let bytes = if changed {
            set_extends(&mut config, rewritten);
            serde_json::to_vec(&config).map_err(|error| Failure::Invalid(error.to_string()))?
        } else {
            bytes
        };
        self.files.insert(place.clone(), bytes);
        if let Some(scope) = &mut self.package {
            scope.captured.extend(captured.iter().cloned());
            scope.bases.insert(place.clone(), captured);
        }
        Ok(())
    }

    /// Forward `found`, where the lookup finds a config by package name, to its real path: the
    /// worktree has no links. Returns `false` where a config is needed at `found` itself, for a
    /// written path. Only for when every chain is supplied: `supply` must not meet a forwarder.
    fn forward(&mut self, found: &str, real: &str) -> bool {
        if real != found {
            if self.needed.iter().any(|place| self.read_at(place) == found) {
                return false;
            }
            let extends = relative(parent(found), real);
            let forward = serde_json::json!({ "extends": extends }).to_string();
            let place = Place {
                path: found.to_owned(),
                real: false,
            };
            // Different captured package specifiers can normalize to this same alias.
            // Keep stock root forwarding unchanged.
            if self.package.is_some()
                && let Some(prior) = self.files.get(&place)
            {
                return prior.as_slice() == forward.as_bytes();
            }
            self.files.insert(place, forward.into_bytes());
        }
        true
    }

    /// A path that a package name and a written path both lead to, but which would need other
    /// content for each.
    fn contested(&self) -> Option<&str> {
        let other = |place: &Place| Place {
            path: place.path.clone(),
            real: !place.real,
        };
        self.files
            .iter()
            .find(|(place, bytes)| {
                let other = other(place);
                self.needed.contains(&other) && self.files.get(&other) != Some(*bytes)
            })
            .map(|(place, _)| place.path.as_str())
    }

    /// The supplied file TypeScript finds in the worktree for a package specifier: the worktree
    /// holds no `package.json` of a package, so only the default places count.
    fn in_worktree(&self, specifier: &str, from: &str) -> Option<String> {
        for at in lookup_dirs(parent(from)) {
            let named = join(at, &format!("{NODE_MODULES}/{specifier}"))?;
            let places = [
                named.clone(),
                format!("{named}.json"),
                format!("{named}/{TSCONFIG}"),
            ];
            for place in places {
                let supplied = || self.files.keys().any(|file| self.read_at(file) == place);
                if place.ends_with(".json") && supplied() {
                    return Some(place);
                }
            }
        }
        None
    }
}

/// An `extends` entry of a captured config that may reach into `node_modules`.
struct CapturedExtends {
    from: String,
    specifier: String,
    /// Reached from the root through relative `extends` alone, not through `references`.
    own: bool,
}

/// The `extends` entries TypeScript follows itself: the root's relative ones, and those of
/// every captured config the root reaches through relative `extends` and `references`, except
/// a package name in a referenced project itself, which [`references`] refuses. A config that
/// is not captured or not valid is left to TypeScript and to [`references`].
fn captured_extends(inputs: &RetainedInputs, root: &str, config: &Value) -> Vec<CapturedExtends> {
    let find = |path: &str| {
        let file = inputs.config.iter().find(|file| file.path == path)?;
        parse_jsonc(&file.bytes).filter(Value::is_object)
    };
    let mut entries = Vec::new();
    // A config can be both a base and a project, whose own references count too.
    let mut bases = std::collections::BTreeSet::from([root.to_owned()]);
    let mut seen = bases.clone();
    let mut projects = std::collections::VecDeque::from([(root.to_owned(), config.clone())]);
    while let Some((project, config)) = projects.pop_front() {
        let own = project == root;
        // scip-typescript follows no references of a jsconfig.json project.
        let referenced: Vec<String> = config
            .get("references")
            .filter(|_| root == TSCONFIG)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("path")?.as_str())
            .filter(|path| !path.starts_with('/'))
            .filter_map(|path| join(parent(&project), path))
            .collect();
        let mut chain = vec![(project.clone(), config)];
        while let Some((from, config)) = chain.pop() {
            for specifier in extends_of(&config).unwrap_or_default() {
                let path = is_path(&specifier);
                if path
                    && !specifier.starts_with('/')
                    && let Some(joined) = join(parent(&from), &specifier)
                    && let Some((target, bytes)) = candidates(joined).into_iter().find_map(|path| {
                        let file = inputs.config.iter().find(|file| file.path == path)?;
                        Some((path, &file.bytes))
                    })
                    && let Some(config) = parse_jsonc(bytes).filter(Value::is_object)
                    && bases.insert(target.clone())
                {
                    chain.push((target, config));
                }
                // The root's own package entries are rewritten to what they name.
                if path || from != project {
                    entries.push(CapturedExtends {
                        from: from.clone(),
                        specifier,
                        own,
                    });
                }
            }
        }
        for path in referenced {
            let path = if path.ends_with(".json") {
                path
            } else {
                join(&path, TSCONFIG).unwrap_or_default()
            };
            if let Some(config) = find(&path)
                && seen.insert(path.clone())
            {
                projects.push_back((path, config));
            }
        }
    }
    entries
}

/// The files a relative `extends` can name, in TypeScript's order: the path itself, then with
/// `.json` added. The first that exists is the one it reads.
fn candidates(joined: String) -> Vec<String> {
    if joined.ends_with(".json") {
        vec![joined]
    } else {
        vec![joined.clone(), format!("{joined}.json")]
    }
}

/// Worktree inputs of already selected projects, including the first supplied target of
/// each relative extends. Keep unread targets in the set: parsing failure does not make an
/// authored dependency safe to omit. References are supplied by the caller's project walk.
pub(super) fn captured_relative_inputs(
    inputs: &RetainedInputs,
    generated: &[Generated],
    projects: impl IntoIterator<Item = String>,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<BTreeSet<String>> {
    let mut pending: Vec<_> = projects.into_iter().collect();
    let mut required = BTreeSet::new();
    while let Some(path) = pending.pop() {
        check()?;
        if !required.insert(path.clone()) {
            continue;
        }
        let Some(config) =
            worktree_bytes(inputs, generated, &path).and_then(|bytes| parse_jsonc(&bytes))
        else {
            continue;
        };
        for specifier in extends_of(&config).unwrap_or_default() {
            check()?;
            if !is_path(&specifier) || specifier.starts_with('/') {
                continue;
            }
            if let Some(joined) = join(parent(&path), &specifier)
                && let Some(target) = candidates(joined)
                    .into_iter()
                    .find(|path| worktree_bytes(inputs, generated, path).is_some())
            {
                pending.push(target);
            }
        }
    }
    Ok(required)
}

/// With JSON module reads or explicit JSON roots, config traversal alone cannot prove an
/// unread config unnecessary to the authored program. Keep the stock refusal in that case.
pub(super) fn authored_may_read_json(
    inputs: &RetainedInputs,
    generated: &[Generated],
    required: &BTreeSet<String>,
) -> bool {
    required.iter().any(|path| {
        let Some(config) =
            worktree_bytes(inputs, generated, path).and_then(|bytes| parse_jsonc(&bytes))
        else {
            return false;
        };
        let options = &config["compilerOptions"];
        options["resolveJsonModule"] == true
            || options["moduleResolution"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case("bundler"))
            || config["files"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|file| file.as_str().is_some_and(|file| file.ends_with(".json")))
            })
    })
}

fn outside(relative: &str) -> Failure {
    Failure::Invalid(format!(
        "{relative} resolves outside the checkout's node_modules"
    ))
}

fn within(failure: Failure, context: &str) -> Failure {
    match failure {
        Failure::Missing(reason) => Failure::Missing(format!("{context}: {reason}")),
        Failure::Invalid(reason) => Failure::Invalid(format!("{context}: {reason}")),
    }
}

/// Replace `extends`, keeping a single string a string.
fn set_extends(config: &mut Value, specifiers: Vec<String>) {
    let value = match (&config["extends"], specifiers.as_slice()) {
        (Value::String(_), [one]) => Value::String(one.clone()),
        _ => Value::from(specifiers),
    };
    config["extends"] = value;
}

/// The targets `exports` gives `key` (`.` or `./sub`), in the order TypeScript tries them:
/// a string; each entry of an array; each matching condition of a conditions object, in
/// the manifest's own order. TypeScript tries the next target when one does not resolve.
fn export_targets(exports: &Exports, key: &str) -> Result<Vec<String>, Failure> {
    let entry = match exports {
        Exports::Object(entries) if entries.iter().any(|(name, _)| name.starts_with('.')) => {
            match entries.iter().find(|(name, _)| name == key) {
                Some((_, entry)) => entry,
                None if entries.iter().any(|(name, _)| name.contains('*')) => {
                    return Err(Failure::Invalid(
                        "package.json exports uses subpath patterns, which are not supported"
                            .into(),
                    ));
                }
                None => return Ok(Vec::new()),
            }
        }
        _ if key == "." => exports,
        _ => return Ok(Vec::new()),
    };
    let mut targets = Vec::new();
    conditional(entry, 0, &mut targets)?;
    Ok(targets)
}

fn conditional(value: &Exports, depth: usize, targets: &mut Vec<String>) -> Result<(), Failure> {
    if depth > MAX_EXPORTS_DEPTH {
        return Err(Failure::Invalid(format!(
            "package.json exports nests deeper than {MAX_EXPORTS_DEPTH} levels"
        )));
    }
    match value {
        Exports::Target(target) => targets.push(target.clone()),
        Exports::List(items) => {
            for item in items {
                conditional(item, depth + 1, targets)?;
            }
        }
        Exports::Object(entries) => {
            for (condition, value) in entries {
                if condition.starts_with("types@") {
                    return Err(Failure::Invalid(format!(
                        "package.json exports uses the versioned condition {condition}, which is not supported"
                    )));
                }
                if CONDITIONS.contains(&condition.as_str()) {
                    conditional(value, depth + 1, targets)?;
                }
            }
        }
        Exports::Other => {}
    }
    Ok(())
}

/// Whether the config `bytes` (already accepted by `resolve_root`) extends the root file `path`
/// by a relative path, with or without its `.json`.
fn extends_root(bytes: &[u8], path: &str) -> bool {
    let Some(config) = parse_jsonc(bytes) else {
        return false;
    };
    extends_of(&config).is_ok_and(|extends| {
        extends
            .iter()
            .filter(|specifier| is_path(specifier))
            .any(|specifier| {
                join("", specifier)
                    .is_some_and(|target| target == path || format!("{target}.json") == path)
            })
    })
}

/// The typed refusal. `extends` is the JSON text of the root's `extends` entry.
fn unresolved(root: &str, extends: &str, reason: &str) -> anyhow::Error {
    let extends: String = extends.chars().take(200).collect();
    anyhow::anyhow!(
        "{CONFIG_UNRESOLVED}: {root} extends {extends}, which cannot be supplied to the run's worktree: {reason}"
    )
}

/// Adjust scip-typescript's `rules` for the root config `root` (`tsconfig.json` or
/// `jsconfig.json`) whose `extends` names a package. A config Trellis cannot parse is the
/// typed refusal (#717). Returns why the generated tsconfig replaces it, when its package is
/// not in the checkout.
fn resolve_root(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    root: &RootInput,
    root_path: &'static str,
    workspace: &Path,
) -> Result<Option<String>> {
    if root.bytes == crate::skipped_config::PLACEHOLDER {
        anyhow::bail!(
            "{CONFIG_UNRESOLVED}: {root_path} is over the config input cap and was not read"
        );
    }
    let Some(mut config) = parse_jsonc(&root.bytes).filter(Value::is_object) else {
        anyhow::bail!("{CONFIG_UNRESOLVED}: {root_path} is not a JSON object");
    };
    let extends = match extends_of(&config) {
        Ok(extends) => extends,
        Err(Failure::Invalid(reason) | Failure::Missing(reason)) => {
            return Err(unresolved(
                root_path,
                &config["extends"].to_string(),
                &reason,
            ));
        }
    };
    if extends.iter().all(|specifier| is_path(specifier)) {
        return Ok(None);
    }
    let mut chain = Chain::new(workspace, root_path);
    let mut rewritten = Vec::with_capacity(extends.len());
    // `Some`: why the generated tsconfig replaces the root.
    let omitted = |rules: &mut Rules, reason: String| {
        rules.omit.push(Omission {
            path: root_path.into(),
            reason: reason.clone(),
        });
        Ok(Some(reason))
    };
    let replaced = |rules: &mut Rules, from: &str, specifier: &str, why: &str| {
        let by = if from == root_path {
            String::new()
        } else {
            format!("reaches {from}, which ")
        };
        let reason = format!(
            "{by}extends \"{specifier}\", which {why}; the generated tsconfig.json replaces it"
        );
        omitted(rules, reason)
    };
    let failed = |rules: &mut Rules, from: &str, specifier: &str, failure: Failure| match failure {
        Failure::Missing(reason) => replaced(
            rules,
            from,
            specifier,
            &format!("the checkout's node_modules does not hold ({reason})"),
        ),
        Failure::Invalid(reason) => Err(unresolved(
            from,
            &Value::from(specifier).to_string(),
            &reason,
        )),
    };
    for specifier in &extends {
        if is_path(specifier) {
            rewritten.push(specifier.clone());
            continue;
        }
        let supplied = chain
            .resolve_package(specifier, "")
            .and_then(|target| chain.supply(&target).map(|()| target));
        match supplied {
            Ok(target) => rewritten.push(relative("", &chain.read_at(&target))),
            Err(failure) => return failed(rules, root_path, specifier, failure),
        }
    }
    // Relative entries first, so that looking names up uses up none of their bounds.
    let mut captured = captured_extends(inputs, root_path, &config);
    captured.sort_by_key(|entry| !is_path(&entry.specifier));
    let mut named = Vec::new();
    for CapturedExtends {
        from,
        specifier,
        own,
    } in captured
    {
        let path = is_path(&specifier);
        let written = join(parent(&from), &specifier)
            .filter(|_| path && !specifier.starts_with('/'))
            .filter(|written| written.split('/').any(|part| part == NODE_MODULES));
        if path
            && !written
                .as_ref()
                .is_some_and(|written| written.starts_with(&format!("{NODE_MODULES}/")))
        {
            // Not supplied, but a forwarding config in a nested `node_modules` must not stand
            // for it.
            let places = written.into_iter().flat_map(candidates);
            chain
                .needed
                .extend(places.map(|path| Place { path, real: false }));
            continue;
        }
        let before = chain.files.clone();
        // A written path gets a copy whose own lookups start there: a copy at the real path has
        // another `baseUrl`. No entry of a captured config is rewritten.
        let supplied = if path {
            let from = Place {
                path: from.clone(),
                real: false,
            };
            chain
                .resolve_path(&specifier, &from)
                .map(|at| (at.path.clone(), at))
        } else {
            chain
                .find_package(&specifier, parent(&from))
                .and_then(|found| {
                    let real = chain.real(&found)?;
                    Ok((found, chain.found_by_name(real)))
                })
        }
        .and_then(|(found, at)| chain.supply(&at).map(|()| (found, chain.read_at(&at))));
        if supplied.is_err() {
            chain.files = before;
            chain.reading.truncate(1);
        }
        match supplied {
            // A referenced project's entry stays with TypeScript as before.
            Err(failure) if path && own => return failed(rules, &from, &specifier, failure),
            _ if path => {}
            supplied => named.push((from, specifier, supplied.ok())),
        }
    }
    if let Some(path) = chain.contested() {
        let reason = format!(
            "can't be used: the configs that the root extends lead to {path} by package name and by a relative path, which need different copies, because node_modules is a link; the generated tsconfig.json replaces it"
        );
        return omitted(rules, reason);
    }
    // A name must lead TypeScript to the same config as in the checkout, or, as before, nowhere.
    let forwarded: Vec<bool> = named
        .iter()
        .map(|(_, _, supplied)| {
            supplied
                .as_ref()
                .is_none_or(|(found, real)| chain.forward(found, real))
        })
        .collect();
    for ((from, specifier, supplied), forwarded) in named.into_iter().zip(forwarded) {
        let found = supplied.map(|(found, _)| found);
        if !forwarded || chain.in_worktree(&specifier, &from) != found {
            let why = "TypeScript would not find in the run's worktree as it does in the checkout";
            return replaced(rules, &from, &specifier, why);
        }
    }
    // Behind a linked `node_modules`, other files can claim the path a config is moved to.
    // Also where only the case differs, on every platform: a volume can ignore it.
    let supplied = std::mem::take(&mut chain.files);
    let keys: Vec<String> = supplied
        .keys()
        .map(|place| chain.read_at(place).to_lowercase())
        .collect();
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for ((place, bytes), key) in supplied.into_iter().zip(&keys) {
        let path = chain.read_at(&place);
        // A name with other characters can stand for this one, as `\u{17f}` can for `s`.
        let same = |other: &str| {
            let other = other.to_lowercase();
            let mut names = other.split('/').zip(key.split('/'));
            other.split('/').count() == key.split('/').count()
                && names.all(|(other, name)| other == name || !other.is_ascii())
        };
        let captured = inputs.config.iter().chain(&inputs.dependencies);
        let mut captured = captured.filter(|file| same(&file.path)).peekable();
        let conflict = if path == place.path {
            None
        } else if !path.is_ascii() {
            Some("the name has characters that a volume can spell in more than one way")
        } else if keys.iter().filter(|other| same(other)).count() > 1 {
            Some("another one of them belongs")
        } else if captured.peek().is_some() {
            if captured.all(|file| file.path == path && file.bytes == bytes) {
                continue; // The worktree has it already.
            }
            Some("the checkout has another config")
        } else if language_of_path(Path::new(key)).is_some() {
            // The worktree gets every captured source, and this is how capture knows one. The
            // list of them isn't here: every automatic check would read the whole inventory.
            Some("the checkout has a source file")
        } else if chain.needed.iter().any(|at| !at.real && same(&at.path)) {
            Some("a relative path leads, which is left to TypeScript")
        } else {
            None
        };
        files.insert(path.clone(), bytes);
        if let Some(why) = conflict {
            let reason = format!(
                "can't be used: the configs that the root extends need a file at {path}, where {why}; the generated tsconfig.json replaces it"
            );
            return omitted(rules, reason);
        }
    }
    set_extends(&mut config, rewritten);
    let packages: Vec<&str> = extends
        .iter()
        .filter(|specifier| !is_path(specifier))
        .map(String::as_str)
        .collect();
    rules.omit.push(Omission {
        path: root_path.into(),
        reason: format!(
            "extends {}, supplied from the checkout's node_modules; a copy with extends rewritten to the supplied files is generated",
            packages
                .iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    });
    // The rewritten root takes the place of the default-only generated one.
    rules
        .generated
        .retain(|file| file.path != format!("worktree/{root_path}"));
    rules.generated.push(Generated {
        path: format!("worktree/{root_path}"),
        bytes: serde_json::to_vec(&config)?,
        default_only: false,
        executable: false,
    });
    rules
        .generated
        .extend(files.into_iter().map(|(path, bytes)| Generated {
            path: format!("worktree/{path}"),
            bytes,
            default_only: false,
            executable: false,
        }));
    Ok(None)
}

/// Choose scip-typescript's project config and adjust its `rules` (#717): the override, else
/// the root `tsconfig.json`, else the root `jsconfig.json`, else the generated tsconfig
/// (#652). A root config's package `extends` is supplied from the checkout's `node_modules`
/// (#799). Returns the `typescript.project` setting.
pub fn apply(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    workspace: &Path,
    overridden: Option<TsProject>,
) -> Result<Setting> {
    let find = |path: &str| inputs.config.iter().find(|file| file.path == path);
    let (project, source) = match overridden {
        Some(project) => (project, Source::Override),
        None if find(TSCONFIG).is_some() => (TsProject::Tsconfig, Source::Project),
        None if find(JSCONFIG).is_some() => (TsProject::Jsconfig, Source::Project),
        None => (TsProject::Generated, Source::Default),
    };
    let given = if source == Source::Override {
        format!("given with --ts-project {}; ", project.as_str())
    } else {
        String::new()
    };
    let missing = |path: &str| {
        anyhow::anyhow!(
            "{CONFIG_UNRESOLVED}: --ts-project {path}, but the checkout has no root {path}"
        )
    };
    let setting = |value: TsProject, from: Option<&RootInput>, detail: String| Setting {
        name: "typescript.project",
        value: Value::from(value.as_str()),
        source,
        from: from.map(Origin::of).into_iter().collect(),
        detail: format!("{given}{detail}"),
    };
    match project {
        TsProject::Generated => {
            // The generated tsconfig extends nothing, so a root config it replaces is left out
            // of the worktree: it is never read, and one over the config input cap cannot
            // refuse the run (#822 review).
            for path in [TSCONFIG, JSCONFIG] {
                if find(path).is_some() {
                    rules.omit.push(Omission {
                        path: path.into(),
                        reason: format!(
                            "--ts-project generated: the generated tsconfig.json is used instead of the root {path}"
                        ),
                    });
                }
            }
            Ok(setting(
                project,
                None,
                if source == Source::Default {
                    "no root tsconfig.json or jsconfig.json: the generated tsconfig.json".into()
                } else {
                    "the generated tsconfig.json".into()
                },
            ))
        }
        TsProject::Tsconfig => {
            let root = find(TSCONFIG).ok_or_else(|| missing(TSCONFIG))?;
            let resolved = resolve_root(rules, inputs, root, TSCONFIG, workspace)?;
            // An explicit choice leaves out the root jsconfig.json it does not use, unless the
            // tsconfig.json extends it (#822 review).
            if source == Source::Override
                && find(JSCONFIG).is_some()
                && !extends_root(&root.bytes, JSCONFIG)
            {
                rules.omit.push(Omission {
                    path: JSCONFIG.into(),
                    reason: "--ts-project tsconfig.json: the root jsconfig.json is not used".into(),
                });
            }
            Ok(match resolved {
                Some(reason) => setting(
                    TsProject::Generated,
                    Some(root),
                    format!("root tsconfig.json {reason}"),
                ),
                None => setting(project, Some(root), "the root tsconfig.json".into()),
            })
        }
        TsProject::Jsconfig => {
            let root = find(JSCONFIG).ok_or_else(|| missing(JSCONFIG))?;
            if find(TSCONFIG).is_some() {
                rules.omit.push(Omission {
                    path: TSCONFIG.into(),
                    reason: "--ts-project jsconfig.json: a generated tsconfig.json extending the root jsconfig.json replaces it".into(),
                });
            }
            if let Some(reason) = resolve_root(rules, inputs, root, JSCONFIG, workspace)? {
                return Ok(setting(
                    TsProject::Generated,
                    Some(root),
                    format!("root jsconfig.json {reason}"),
                ));
            }
            rules
                .generated
                .retain(|file| file.path != format!("worktree/{TSCONFIG}"));
            rules.generated.push(Generated {
                path: format!("worktree/{TSCONFIG}"),
                bytes: JSCONFIG_PROJECT.to_vec(),
                default_only: false,
                executable: false,
            });
            Ok(setting(
                project,
                Some(root),
                "the root jsconfig.json, through a generated tsconfig.json that extends it with allowJs, since scip-typescript reads only tsconfig.json".into(),
            ))
        }
    }
}

/// The most project configs `typescript.projectReferences` follows from one root.
pub const MAX_REFERENCES: usize = 64;

/// The `typescript.projectReferences` setting (#717): the project configs scip-typescript
/// reaches through `references` from the chosen root `tsconfig.json`, followed as it follows
/// them (each reference names a directory holding a `tsconfig.json`, or a `.json` file).
/// Every config reached must be a retained input, which capture retains above JavaScript and
/// TypeScript sources (`tsconfig.json` and, #1511, `tsconfig.<name>.json` such as Angular's
/// `tsconfig.app.json`), so the worktree holds it and the plan hashes it; scip-typescript
/// would otherwise skip a missing one silently. A reference that leaves the checkout, names
/// another file name, or reaches a config that is not retained, a malformed `references`, a
/// referenced config with a package `extends` (only the root's is supplied, #799), and more
/// than [`MAX_REFERENCES`] configs are the typed refusal. The count bounds the walk's depth
/// too: each config is followed once.
pub fn references(inputs: &RetainedInputs, project: &Setting) -> Result<Setting> {
    let name = "typescript.projectReferences";
    let none = |detail: &str| Setting {
        name,
        value: Value::Array(Vec::new()),
        source: Source::Default,
        from: Vec::new(),
        detail: detail.into(),
    };
    match project.value.as_str() {
        Some(TSCONFIG) => {}
        Some(JSCONFIG) => {
            return Ok(none(
                "a jsconfig.json project is read through a generated tsconfig.json, and references are not inherited through extends",
            ));
        }
        _ => return Ok(none("the generated tsconfig.json has no references")),
    }
    let find = |path: &str| inputs.config.iter().find(|file| file.path == path);
    let refuse = |reason: String| anyhow::anyhow!("{CONFIG_UNRESOLVED}: {reason}");
    let root = find(TSCONFIG).ok_or_else(|| refuse("no root tsconfig.json".into()))?;
    let mut reached: Vec<String> = Vec::new();
    let mut origins = vec![Origin::of(root)];
    let mut queue = std::collections::VecDeque::from([TSCONFIG.to_owned()]);
    let mut seen = std::collections::BTreeSet::from([TSCONFIG.to_owned()]);
    while let Some(path) = queue.pop_front() {
        let input = find(&path).ok_or_else(|| refuse(format!("{path} is not retained")))?;
        if input.bytes == crate::skipped_config::PLACEHOLDER {
            return Err(refuse(format!(
                "{path} is over the config input cap and was not read"
            )));
        }
        let config = parse_jsonc(&input.bytes)
            .filter(Value::is_object)
            .ok_or_else(|| refuse(format!("{path} is not a JSON object")))?;
        if path != TSCONFIG {
            match extends_of(&config) {
                Ok(extends) if extends.iter().all(|specifier| is_path(specifier)) => {}
                Ok(_) => {
                    return Err(refuse(format!(
                        "{path} is a referenced project whose extends names a package; only the root config's package extends is supplied"
                    )));
                }
                Err(Failure::Invalid(reason) | Failure::Missing(reason)) => {
                    return Err(refuse(format!("{path}: {reason}")));
                }
            }
        }
        let items = match config.get("references") {
            None | Some(Value::Null) => continue,
            Some(Value::Array(items)) => items,
            Some(_) => {
                return Err(refuse(format!(
                    "{path}: references is not an array of {{\"path\": string}} objects"
                )));
            }
        };
        for item in items {
            let Some(specifier) = item.get("path").and_then(Value::as_str) else {
                return Err(refuse(format!(
                    "{path}: references is not an array of {{\"path\": string}} objects"
                )));
            };
            let shown: String = specifier.chars().take(200).collect();
            let joined = (!specifier.starts_with('/'))
                .then(|| join(parent(&path), specifier))
                .flatten()
                .ok_or_else(|| {
                    refuse(format!("{path} references {shown:?}, outside the checkout"))
                })?;
            let target = if joined.ends_with(".json") {
                let file = joined.rsplit('/').next().unwrap_or(&joined);
                if file != TSCONFIG && !is_project_config_name(file) {
                    return Err(refuse(format!(
                        "{path} references {shown:?}, a config not named tsconfig.json or tsconfig.<name>.json, which capture does not retain"
                    )));
                }
                joined
            } else if joined.is_empty() {
                TSCONFIG.to_owned()
            } else {
                format!("{joined}/{TSCONFIG}")
            };
            if !seen.insert(target.clone()) {
                continue;
            }
            let Some(referenced) = find(&target) else {
                return Err(refuse(format!(
                    "{path} references {shown:?}, but capture retained no {target}: a nested tsconfig.json or tsconfig.<name>.json is retained only above JavaScript or TypeScript sources, and at most {MAX_PROJECT_CONFIG_INPUTS} tsconfig.<name>.json files are"
                )));
            };
            if seen.len() > MAX_REFERENCES + 1 {
                return Err(refuse(format!(
                    "the project references reach more than {MAX_REFERENCES} configs"
                )));
            }
            origins.push(Origin::of(referenced));
            reached.push(target.clone());
            queue.push_back(target);
        }
    }
    if reached.is_empty() {
        return Ok(none("the root tsconfig.json has no references"));
    }
    Ok(Setting {
        name,
        value: Value::from(reached),
        source: Source::Project,
        from: origins,
        detail: "references of the root tsconfig.json, followed as scip-typescript follows them"
            .into(),
    })
}

/// The `include` pattern a files-only project is widened with: TypeScript's own default
/// `include`, every source under the config's directory that its options admit.
pub const COVER_PATTERN: &str = "**/*";

#[derive(Debug)]
pub(super) struct PackageConfigError {
    pub reason: SkipReason,
    pub detail: String,
}

impl std::fmt::Display for PackageConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for PackageConfigError {}

impl PackageConfigError {
    fn config(detail: impl Into<String>) -> Self {
        Self {
            reason: SkipReason::Config,
            detail: detail.into(),
        }
    }
}

impl Chain<'_> {
    fn package_error(&self, failure: Failure) -> PackageConfigError {
        let (Failure::Missing(detail) | Failure::Invalid(detail)) = failure;
        PackageConfigError {
            reason: if self.limit_exceeded {
                SkipReason::Limit
            } else if self.captured_failure {
                SkipReason::Config
            } else {
                SkipReason::Preset
            },
            detail,
        }
    }
}

/// Resolve package presets without rewriting any captured config. Captured bases are read
/// separately from the bounded installed-file chain and do not consume its file allowance.
pub(super) fn package_presets(
    inputs: &RetainedInputs,
    workspace: &Path,
    projects: &[String],
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Vec<RootInput>> {
    enum Task {
        Config(String),
        Leave(String),
        Extends(String, String),
    }
    let mut chain = Chain::package(workspace, inputs).map_err(|failure| {
        let (Failure::Missing(detail) | Failure::Invalid(detail)) = failure;
        PackageConfigError {
            reason: SkipReason::Preset,
            detail,
        }
    })?;
    let mut pending: Vec<_> = projects.iter().rev().cloned().map(Task::Config).collect();
    let mut active = BTreeSet::new();
    let mut done = BTreeSet::new();
    let mut named = Vec::new();
    while let Some(task) = pending.pop() {
        check()?;
        match task {
            Task::Leave(path) => {
                active.remove(&path);
                done.insert(path);
            }
            Task::Config(path) => {
                if done.contains(&path) {
                    continue;
                }
                if !active.insert(path.clone()) {
                    return Err(PackageConfigError::config(format!("{path} extends itself")).into());
                }
                let file = inputs
                    .config
                    .iter()
                    .find(|file| file.path == path)
                    .ok_or_else(|| PackageConfigError::config(format!("{path} is not captured")))?;
                let config = parse_jsonc(&file.bytes)
                    .filter(Value::is_object)
                    .ok_or_else(|| {
                        PackageConfigError::config(format!("{path} is not a JSON object"))
                    })?;
                let extends = extends_of(&config).map_err(|failure| {
                    let (Failure::Missing(detail) | Failure::Invalid(detail)) = failure;
                    PackageConfigError::config(format!("{path}: {detail}"))
                })?;
                pending.push(Task::Leave(path.clone()));
                pending.extend(
                    extends
                        .into_iter()
                        .rev()
                        .map(|specifier| Task::Extends(path.clone(), specifier)),
                );
            }
            Task::Extends(from, specifier) => {
                if is_path(&specifier) {
                    let joined = (!specifier.starts_with('/'))
                        .then(|| join(parent(&from), &specifier))
                        .flatten()
                        .ok_or_else(|| {
                            PackageConfigError::config(format!(
                                "{from} extends outside the checkout"
                            ))
                        })?;
                    if let Some(base) = candidates(joined.clone())
                        .into_iter()
                        .find(|path| inputs.config.iter().any(|file| file.path == *path))
                    {
                        pending.push(Task::Config(base));
                    } else if joined.split('/').any(|part| part == NODE_MODULES) {
                        let place = Place {
                            path: from,
                            real: false,
                        };
                        let supplied = chain
                            .resolve_path(&specifier, &place)
                            .and_then(|target| chain.supply(&target));
                        supplied.map_err(|failure| chain.package_error(failure))?;
                    } else {
                        return Err(PackageConfigError::config(format!(
                            "{from} extends {specifier}, which is not captured"
                        ))
                        .into());
                    }
                } else {
                    let supplied =
                        chain
                            .find_package(&specifier, parent(&from))
                            .and_then(|found| {
                                let real = chain.real(&found)?;
                                let place = chain.found_by_name(real.clone());
                                chain.supply(&place)?;
                                Ok((found, real))
                            });
                    let (found, real) = supplied.map_err(|failure| chain.package_error(failure))?;
                    let (name, subpath) =
                        split_package(&specifier).expect("resolved package specifier");
                    let package = lookup_dirs(parent(&from))
                        .filter_map(|at| join(at, &format!("{NODE_MODULES}/{name}")))
                        .find(|package| found.starts_with(&format!("{package}/")))
                        .expect("package lookup origin");
                    let alias = match subpath {
                        Some(subpath) if subpath.ends_with(".json") => {
                            format!("{package}/{subpath}")
                        }
                        Some(subpath) => format!("{package}/{subpath}.json"),
                        None => format!("{package}/{TSCONFIG}"),
                    };
                    named.push((from, specifier, alias, real));
                }
            }
        }
        if let Some(scope) = &mut chain.package {
            pending.extend(
                std::mem::take(&mut scope.captured)
                    .into_iter()
                    .rev()
                    .map(Task::Config),
            );
        }
    }
    for (from, specifier, alias, real) in named {
        if !chain.forward(&alias, &real)
            || chain.in_worktree(&specifier, &from).as_deref() != Some(alias.as_str())
        {
            return Err(PackageConfigError {
                reason: SkipReason::Preset,
                detail: format!(
                    "{from} extends {specifier}, which cannot be supplied at its lookup path"
                ),
            }
            .into());
        }
    }
    let mut files = BTreeMap::new();
    for (place, bytes) in &chain.files {
        let path = chain.read_at(place);
        if files.get(&path).is_some_and(|prior| prior != bytes) {
            return Err(PackageConfigError {
                reason: SkipReason::Preset,
                detail: format!("conflicting preset at {path}"),
            }
            .into());
        }
        files.insert(path, bytes.clone());
    }
    Ok(files
        .into_iter()
        .map(|(path, bytes)| RootInput { path, bytes })
        .collect())
}

/// A project reference's normalized checkout-relative config path.
pub(super) fn package_reference(from: &str, specifier: &str) -> Option<String> {
    if specifier.starts_with('/') || specifier.contains(['\\', ':', '\0']) {
        return None;
    }
    let joined = join(parent(from), specifier)?;
    Some(if joined.ends_with(".json") {
        joined
    } else {
        join(&joined, TSCONFIG)?
    })
}

/// Prepare only a package-phase copy. Restoring the pre-widening include on the copy keeps
/// all compiler options at their original origins through the unchanged extends chain.
pub(super) fn prepare_package_config_overlay(
    inputs: &RetainedInputs,
    authored_rules: &Rules,
    package_config_path: &str,
) -> Result<Option<RootInput>> {
    let file = inputs
        .config
        .iter()
        .find(|file| file.path == package_config_path)
        .ok_or_else(|| {
            PackageConfigError::config(format!("{package_config_path} is not captured"))
        })?;
    let mut config = parse_jsonc(&file.bytes)
        .filter(Value::is_object)
        .ok_or_else(|| {
            PackageConfigError::config(format!("{package_config_path} is not a JSON object"))
        })?;
    let entry_only = match config.get("files") {
        None | Some(Value::Null) => false,
        Some(Value::Array(files)) if files.iter().all(Value::is_string) => !files.is_empty(),
        _ => {
            return Err(PackageConfigError::config(format!(
                "{package_config_path}: files is not an array of strings"
            ))
            .into());
        }
    };
    let own = match config.get("include") {
        None | Some(Value::Null) => None,
        Some(value) => Some(strings(value).ok_or_else(|| {
            PackageConfigError::config(format!(
                "{package_config_path}: include is not an array of strings"
            ))
        })?),
    };
    if own.is_some() && !entry_only {
        return Ok(None);
    }
    // Rewritten npm extends and supplied presets stay in the view; only the include that
    // authored entry preparation changed is restored from the retained config.
    let mut before = authored_rules.generated.clone();
    for generated in before.iter_mut().filter(|file| !file.default_only) {
        let Some(path) = generated.path.strip_prefix("worktree/") else {
            continue;
        };
        let Some(original) = inputs
            .config
            .iter()
            .find(|file| file.path == path)
            .and_then(|file| parse_jsonc(&file.bytes))
            .filter(Value::is_object)
        else {
            continue;
        };
        let Some(mut written) = parse_jsonc(&generated.bytes).filter(Value::is_object) else {
            continue;
        };
        let mut old_fields = original.clone();
        let mut new_fields = written.clone();
        for value in [&mut old_fields, &mut new_fields] {
            let object = value.as_object_mut().expect("config object");
            object.remove("include");
            object.remove("extends");
        }
        if old_fields != new_fields {
            continue;
        }
        match original.get("include") {
            Some(include) => {
                written["include"] = include.clone();
            }
            None => {
                written
                    .as_object_mut()
                    .expect("config object")
                    .remove("include");
            }
        }
        generated.bytes = serde_json::to_vec(&written)?;
    }
    if !entry_only && before == authored_rules.generated {
        return Ok(None);
    }
    let inherited = |generated: &[Generated]| -> Result<Option<Vec<String>>, PackageConfigError> {
        let mut walk = IncludeWalk {
            inputs,
            generated,
            reading: vec![package_config_path.to_owned()],
            reads: 0,
            packages: true,
            completed: BTreeMap::new(),
        };
        walk.inherited(package_config_path, &config, "include")
            .map_err(|detail| PackageConfigError {
                reason: if walk.reads > MAX_PROBES {
                    SkipReason::Limit
                } else {
                    SkipReason::Config
                },
                detail: format!("{package_config_path}: {detail}"),
            })
    };
    let original = match own {
        Some(own) => Some(own),
        None => inherited(&before)?,
    };
    let mut include = original.clone().unwrap_or_default();
    if entry_only {
        if !include.iter().any(|pattern| pattern == COVER_PATTERN) {
            include.push(COVER_PATTERN.to_owned());
        }
    } else if inherited(&authored_rules.generated)? == original {
        return Ok(None);
    }
    config["include"] = Value::from(include);
    Ok(Some(RootInput {
        path: package_config_path.to_owned(),
        bytes: serde_json::to_vec(&config)?,
    }))
}

/// One followed project as the plan has it before any widening.
struct Followed {
    path: String,
    config: Value,
    /// Its own non-empty `files`: it is widened.
    entry_only: bool,
    /// Whether it sets `include` itself.
    own_include: bool,
    /// Its effective `include` (its own, or the one it inherits), rebased to its directory;
    /// read only for a widened project and one that inherits the widening.
    include: Option<Vec<String>>,
    /// It sets no `include` and its `extends` chain reaches a widened config.
    inherits_widening: bool,
}

/// Widen every followed project that lists entry files (#1511), and only those. scip-typescript
/// indexes only the files a config names (`files` and `include` matches), not the files they
/// import, so a project with a non-empty `files` of its own, such as Angular's
/// `tsconfig.app.json` (`files: ["src/main.ts"]`, `include: ["src/**/*.d.ts"]`), would index its
/// entry files and leave everything they reach without evidence. Such a config is replaced in
/// the worktree by a copy that also includes [`COVER_PATTERN`]: its own `include`, or the one
/// it inherits through a relative `extends` (rebased as TypeScript rebases it), plus every
/// source under its directory. Its compiler options, `files`, `exclude`, `extends` and
/// `references` are kept, so its `exclude` still applies and its program's options are
/// unchanged. The plan lists the config under `omitted` and the copy under `generatedConfig`.
///
/// Widening is project-local. Another followed project that inherits its `include` through
/// `extends` from a widened config would inherit the widening too, so when its inherited
/// `include` changes, it gets a copy that sets the `include` it had before explicitly: its
/// inherited patterns, rebased, or none. (It inherits the widened config's `files` or has its
/// own, so with no `include` it had none.) Its program is then exactly what it was.
///
/// Projects are the chosen root `tsconfig.json` and the configs `references` reaches; a
/// `jsconfig.json` or generated project is left alone. A `files` or `include` that is not an
/// array (of strings, for `include`) is the typed refusal, as TypeScript would not load the
/// project.
pub fn cover_entry_projects(
    rules: &mut Rules,
    inputs: &RetainedInputs,
    project: &Setting,
    references: &Setting,
) -> Result<()> {
    if project.value.as_str() != Some(TSCONFIG) {
        return Ok(());
    }
    let mut paths = vec![TSCONFIG.to_owned()];
    paths.extend(
        references
            .value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    let refuse = |reason: String| anyhow::anyhow!("{CONFIG_UNRESOLVED}: {reason}");
    // Every project and every base is read as the plan has it before widening: the retained
    // config, or the copy the plan supplies in its place (#799).
    let before = rules.generated.clone();
    let mut followed = Vec::new();
    for path in paths {
        let Some(bytes) = worktree_bytes(inputs, &before, &path) else {
            continue;
        };
        let Some(config) = parse_jsonc(&bytes).filter(Value::is_object) else {
            return Err(refuse(format!("{path} is not a JSON object")));
        };
        let entry_only = match config.get("files") {
            None | Some(Value::Null) => false,
            Some(Value::Array(items)) => !items.is_empty(),
            Some(_) => return Err(refuse(format!("{path}: files is not an array"))),
        };
        followed.push(Followed {
            own_include: !matches!(config.get("include"), None | Some(Value::Null)),
            path,
            config,
            entry_only,
            include: None,
            inherits_widening: false,
        });
    }
    // Nothing to widen: every project is used as it is, and nothing more is read.
    if !followed.iter().any(|project| project.entry_only) {
        return Ok(());
    }
    let widened: std::collections::BTreeSet<String> = followed
        .iter()
        .filter(|project| project.entry_only)
        .map(|project| project.path.clone())
        .collect();
    // The `include` each project had: read for a widened project, and for one that inherits it
    // through an `extends` chain reaching a widened config. No other project is read further.
    for project in &mut followed {
        if project.own_include {
            if project.entry_only {
                let own = &project.config["include"];
                project.include = Some(strings(own).ok_or_else(|| {
                    refuse(format!(
                        "{}: include is not an array of strings",
                        project.path
                    ))
                })?);
            }
            continue;
        }
        project.inherits_widening = !project.entry_only
            && reaches(inputs, &before, &project.path, &project.config, &widened);
        if project.entry_only || project.inherits_widening {
            project.include = IncludeWalk {
                inputs,
                generated: &before,
                reading: vec![project.path.clone()],
                reads: 0,
                packages: false,
                completed: BTreeMap::new(),
            }
            .inherited(&project.path, &project.config, "include")
            .map_err(|reason| refuse(format!("{}: {reason}", project.path)))?;
        }
    }
    for project in followed.iter().filter(|project| project.entry_only) {
        let mut include = project.include.clone().unwrap_or_default();
        if !include.iter().any(|pattern| pattern == COVER_PATTERN) {
            include.push(COVER_PATTERN.to_owned());
        }
        replace(
            rules,
            &project.path,
            &project.config,
            include,
            &format!(
                "lists entry files (files), and scip-typescript indexes only the files a config names, not the files they import: a copy that also includes \"{COVER_PATTERN}\" is generated"
            ),
        )?;
    }
    // Keep the widening project-local: a project whose inherited `include` it changed sets the
    // one it had. A preserved copy can be another's base, so this repeats until nothing changes;
    // each project is preserved at most once.
    let mut preserved = std::collections::BTreeSet::new();
    loop {
        let mut changed = false;
        for project in &followed {
            if !project.inherits_widening || preserved.contains(&project.path) {
                continue;
            }
            let now = IncludeWalk {
                inputs,
                generated: &rules.generated,
                reading: vec![project.path.clone()],
                reads: 0,
                packages: false,
                completed: BTreeMap::new(),
            }
            .inherited(&project.path, &project.config, "include")
            .map_err(|reason| refuse(format!("{}: {reason}", project.path)))?;
            if now == project.include {
                continue;
            }
            // The widened config it inherits from lists files, so it has `files` too: with no
            // inherited `include`, it had none, which an empty one keeps.
            replace(
                rules,
                &project.path,
                &project.config,
                project.include.clone().unwrap_or_default(),
                "extends a config that is widened for its own entry files: a copy that sets the include it had is generated, so its program is unchanged",
            )?;
            preserved.insert(project.path.clone());
            changed = true;
        }
        if !changed {
            return Ok(());
        }
    }
}

/// Whether the `extends` chain of the config at `path` reaches one of `targets`: relative
/// `extends` only, each config read once, so the walk ends within the worktree's configs
/// without the chain bound. A base that cannot be read or parsed reaches nothing.
fn reaches(
    inputs: &RetainedInputs,
    generated: &[Generated],
    path: &str,
    config: &Value,
    targets: &std::collections::BTreeSet<String>,
) -> bool {
    let mut seen = std::collections::BTreeSet::from([path.to_owned()]);
    let mut pending = vec![(path.to_owned(), config.clone())];
    while let Some((path, config)) = pending.pop() {
        let Ok(extends) = extends_of(&config) else {
            continue;
        };
        for specifier in extends {
            if !is_path(&specifier) || specifier.starts_with('/') {
                continue;
            }
            let Some(joined) = join(parent(&path), &specifier) else {
                continue;
            };
            let Some((base, bytes)) = candidates(joined).into_iter().find_map(|candidate| {
                worktree_bytes(inputs, generated, &candidate).map(|bytes| (candidate, bytes))
            }) else {
                continue;
            };
            if targets.contains(&base) {
                return true;
            }
            if !seen.insert(base.clone()) {
                continue;
            }
            if let Some(base_config) = parse_jsonc(&bytes).filter(Value::is_object) {
                pending.push((base, base_config));
            }
        }
    }
    false
}

/// The bytes of the config at checkout-relative `path` as the worktree holds it: a file in
/// `generated` in its place, else the retained one. A default-only generated file gives way
/// to a retained one, so it is never a project or a base here.
fn worktree_bytes(inputs: &RetainedInputs, generated: &[Generated], path: &str) -> Option<Vec<u8>> {
    let worktree_path = format!("worktree/{path}");
    if let Some(file) = generated
        .iter()
        .find(|file| file.path == worktree_path && !file.default_only)
    {
        return Some(file.bytes.clone());
    }
    inputs
        .config
        .iter()
        .find(|file| file.path == path)
        .map(|file| file.bytes.clone())
}

/// Put a copy of the project config at `path`, `config` with `include`, in the worktree in its
/// place, and list it under `omitted` for `reason`.
fn replace(
    rules: &mut Rules,
    path: &str,
    config: &Value,
    include: Vec<String>,
    reason: &str,
) -> Result<()> {
    let mut config = config.clone();
    config["include"] = Value::from(include);
    let worktree_path = format!("worktree/{path}");
    match rules.omit.iter_mut().find(|omission| omission.path == path) {
        Some(omission) => omission.reason = format!("{}; it {reason}", omission.reason),
        None => rules.omit.push(Omission {
            path: path.to_owned().into(),
            reason: format!("it {reason}"),
        }),
    }
    rules.generated.retain(|file| file.path != worktree_path);
    rules.generated.push(Generated {
        path: worktree_path,
        bytes: serde_json::to_vec(&config)?,
        default_only: false,
        executable: false,
    });
    Ok(())
}

/// The strings of a JSON array of strings.
fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// The `include` a config inherits through relative `extends`, read from the retained configs
/// and `generated`. Authored walks retain their file bound. Package presets have already
/// charged distinct installed files in `package_presets`; captured bases and repeats do not
/// charge that allowance. Memoization and a separate work bound keep the include walk bounded.
struct IncludeWalk<'a> {
    inputs: &'a RetainedInputs,
    generated: &'a [Generated],
    /// Configs still being read, so a cycle is refused instead of followed.
    reading: Vec<String>,
    reads: usize,
    packages: bool,
    completed: BTreeMap<(String, String), Option<Vec<String>>>,
}

impl IncludeWalk<'_> {
    /// The `key` the config at `path` inherits, its patterns rebased to its directory.
    /// TypeScript applies an `extends` list in order, so a later base's value wins. A base the
    /// worktree does not hold is skipped: TypeScript does not load that project.
    fn inherited(
        &mut self,
        path: &str,
        config: &Value,
        key: &str,
    ) -> Result<Option<Vec<String>>, String> {
        let extends = extends_of(config).map_err(|failure| match failure {
            Failure::Invalid(reason) | Failure::Missing(reason) => reason,
        })?;
        for specifier in extends.iter().rev() {
            if specifier.starts_with('/') {
                continue;
            }
            let places = if is_path(specifier) {
                join(parent(path), specifier)
                    .map(candidates)
                    .unwrap_or_default()
            } else if self.packages {
                lookup_dirs(parent(path))
                    .filter_map(|at| join(at, &format!("{NODE_MODULES}/{specifier}")))
                    .flat_map(|path| {
                        [
                            path.clone(),
                            format!("{path}.json"),
                            format!("{path}/{TSCONFIG}"),
                        ]
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let Some((base, bytes)) = places.into_iter().find_map(|candidate| {
                worktree_bytes(self.inputs, self.generated, &candidate)
                    .map(|bytes| (candidate, bytes))
            }) else {
                continue;
            };
            if self.reading.contains(&base) {
                return Err(format!("{base} extends itself"));
            }
            let cache_key = (base.clone(), key.to_owned());
            if self.packages
                && let Some(found) = self.completed.get(&cache_key)
            {
                if let Some(patterns) = found {
                    return Ok(Some(
                        patterns
                            .iter()
                            .map(|pattern| rebase(pattern, parent(path), parent(&base)))
                            .collect(),
                    ));
                }
                continue;
            }
            self.reads += 1;
            let maximum = if self.packages {
                MAX_PROBES
            } else {
                MAX_CHAIN_FILES
            };
            if self.reads > maximum {
                return Err(format!("the extends chain reads more than {maximum} files"));
            }
            let base_config = parse_jsonc(&bytes)
                .filter(Value::is_object)
                .ok_or_else(|| format!("{base} is not a JSON object"))?;
            let found = match base_config.get(key) {
                None | Some(Value::Null) => {
                    self.reading.push(base.clone());
                    let found = self.inherited(&base, &base_config, key)?;
                    self.reading.pop();
                    found
                }
                Some(own) => Some(
                    strings(own)
                        .ok_or_else(|| format!("{base}: {key} is not an array of strings"))?,
                ),
            };
            if self.packages {
                self.completed.insert(cache_key, found.clone());
            }
            if let Some(patterns) = found {
                return Ok(Some(
                    patterns
                        .iter()
                        .map(|pattern| rebase(pattern, parent(path), parent(&base)))
                        .collect(),
                ));
            }
        }
        Ok(None)
    }
}

/// `pattern`, relative to the directory `to`, rewritten relative to the directory `from`, as
/// TypeScript rebases an inherited `include`. Rooted and `${configDir}` patterns are kept.
fn rebase(pattern: &str, from: &str, to: &str) -> String {
    if pattern.starts_with('/') || pattern.starts_with("${configDir}") {
        return pattern.to_owned();
    }
    let from: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<&str> = to.split('/').filter(|part| !part.is_empty()).collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    if parts.is_empty() {
        pattern.to_owned()
    } else {
        format!("{}/{pattern}", parts.join("/"))
    }
}
