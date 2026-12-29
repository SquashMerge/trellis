//! Plan-time Yarn workspace links. No package manager or installed tree is consulted.

use super::package_projects::{
    Plan,
    v2::{Links, PathKind},
};
use crate::capture::{Capture, CapturePathKind};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const MAX_LOCK_BYTES: usize = 16 * 1024 * 1024;
const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_MEMBER_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINK_ENTRIES: usize = 65_536;
const MAX_RELIED_ON: usize = 262_144;
const DEPENDENCIES: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];
const MENTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

/// `packages.members` is the existing package plan's ownership seam, not its candidate list.
/// Missing/unread captured bytes remain distinguishable from plan-time-only inputs.
pub(crate) struct Inputs<'a> {
    pub checkout: &'a Path,
    pub packages: &'a Plan,
    pub captured: &'a BTreeMap<String, Option<Vec<u8>>>,
    pub paths: &'a BTreeSet<String>,
    pub ignore: &'a [(String, Vec<String>)],
    pub symlinks: &'a [String],
    pub not_captured: &'a [String],
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ReasonCode {
    Boundary,
    Conflict,
    Hoisting,
    Limit,
    LockfileSchema,
    LockfileSyntax,
    LockfileUnreadable,
    MemberManifestUnreadable,
    MemberName,
    Mentioned,
    NoDeclaration,
    NodeLinker,
    Nonunique,
    OtherPackage,
    PackageExtensionsMember,
    PackageExtensionsUnreadable,
    Range,
    RangeMismatch,
    Resolution,
    ResolutionsUnreadable,
    RootDeclaration,
    RootManifestUnreadable,
    TypesPackage,
    YarnPath,
    YarnSettingsUnreadable,
}

/// Checkout, name, importer/name, or directory (`importer` without `name`) scope.
/// No source lines, parser errors or unrelated configuration values escape here.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Reason {
    pub reason: ReasonCode,
    pub importer: Option<String>,
    pub name: Option<String>,
}

impl Reason {
    fn checkout(reason: ReasonCode) -> Self {
        Self {
            reason,
            importer: None,
            name: None,
        }
    }

    fn name(reason: ReasonCode, name: &str) -> Self {
        Self {
            reason,
            importer: None,
            name: Some(name.to_owned()),
        }
    }

    fn pair(reason: ReasonCode, importer: &str, name: &str) -> Self {
        Self {
            reason,
            importer: Some(importer.to_owned()),
            name: Some(name.to_owned()),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct YarnSettings {
    pub node_linker: Option<String>,
    pub yarn_path: Option<String>,
    pub enable_transparent_workspaces: Option<bool>,
    pub nm_hoisting_limits: Option<String>,
    pub nm_self_references: Option<bool>,
    pub package_extensions_sha256: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceLinkSettings {
    pub table_sha256: Option<String>,
    pub lockfile_schema: Option<u32>,
    pub yarn: YarnSettings,
    pub reasons: BTreeSet<Reason>,
}

pub(crate) struct BuiltLinks {
    pub links: Option<Links>,
    pub settings: WorkspaceLinkSettings,
}

impl BuiltLinks {
    pub(crate) fn disable(&mut self, reason: ReasonCode) {
        self.links = None;
        self.settings.table_sha256 = None;
        self.settings.reasons.insert(Reason::checkout(reason));
    }
}

/// Version admission is deliberately separate: automatic settings have no resolved TS version.
#[cfg(test)]
pub(crate) fn workspace_link_settings(inputs: &Inputs<'_>) -> WorkspaceLinkSettings {
    build_workspace_links(inputs).settings
}

/// Common retained inputs for manual and automatic planning. In particular, absent component
/// entries are not confused with present files omitted from a producer's controlled copy.
pub(crate) struct Basis {
    captured: BTreeMap<String, Option<Vec<u8>>>,
    paths: BTreeSet<String>,
    ignore: Vec<(String, Vec<String>)>,
    not_captured: Vec<String>,
}

impl Basis {
    pub(crate) fn read(reader: &crate::store::NativeReader<'_>) -> anyhow::Result<Self> {
        use super::worktree::RetainedSource;
        let mut basis = Self {
            captured: BTreeMap::new(),
            paths: BTreeSet::new(),
            ignore: Vec::new(),
            not_captured: Vec::new(),
        };
        let (config, dependencies) = reader.components()?;
        for entry in config.iter().chain(&dependencies) {
            let Some(path) = entry["path"].as_str() else {
                continue;
            };
            let bytes = entry["bytes"].as_str().map(hex::decode).transpose()?;
            if entry["type"] == "present" && bytes.is_none() {
                basis.not_captured.push(path.to_owned());
            }
            basis.captured.entry(path.to_owned()).or_insert(bytes);
        }
        for (path, bytes) in &basis.captured {
            if matches!(path.rsplit('/').next(), Some(".gitignore" | ".ignore"))
                && let Some(bytes) = bytes
            {
                if let Ok(text) = std::str::from_utf8(bytes)
                    && !text.contains('\0')
                {
                    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                    basis
                        .ignore
                        .push((folder.to_owned(), text.lines().map(str::to_owned).collect()));
                } else {
                    basis.not_captured.push(path.clone());
                }
            }
        }
        // Merge both ignore files per directory without dropping line order or duplicates.
        let mut ignore: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (folder, lines) in basis.ignore {
            ignore.entry(folder).or_default().extend(lines);
        }
        basis.ignore = ignore.into_iter().collect();
        let mut inventory = reader.inventory()?;
        let placeholders: BTreeMap<_, _> = crate::skipped_source::LANGUAGES
            .into_iter()
            .map(|language| {
                (
                    language,
                    crate::skipped_source::placeholder_hashes(language),
                )
            })
            .collect();
        while let Some(document) = inventory.next_document()? {
            if placeholders
                .get(document.key.language.as_str())
                .is_some_and(|hashes| hashes.contains(&document.content_hash))
            {
                basis.not_captured.push(document.key.path.clone());
            }
            basis.paths.insert(document.key.path);
        }
        basis.not_captured.sort();
        basis.not_captured.dedup();
        Ok(basis)
    }

    pub(crate) fn inputs<'a>(&'a self, checkout: &'a Path, packages: &'a Plan) -> Inputs<'a> {
        Inputs {
            checkout,
            packages,
            captured: &self.captured,
            paths: &self.paths,
            ignore: &self.ignore,
            symlinks: &[],
            not_captured: &self.not_captured,
        }
    }
}

pub(crate) fn build_workspace_links(inputs: &Inputs<'_>) -> BuiltLinks {
    let mut settings = WorkspaceLinkSettings::default();
    let links = match build(inputs, &mut settings) {
        Ok(links) => {
            // Links contains only strings, lists and maps, so serialization cannot fail.
            settings.table_sha256 = serde_json::to_vec(&links)
                .ok()
                .map(|bytes| hex::encode(Sha256::digest(bytes)));
            Some(links)
        }
        Err(reason) => {
            settings.reasons.insert(Reason::checkout(reason));
            None
        }
    };
    BuiltLinks { links, settings }
}

fn captured<'a>(inputs: &'a Inputs<'_>, path: &str) -> Option<&'a [u8]> {
    inputs.captured.get(path)?.as_deref()
}

fn manifest(bytes: &[u8]) -> Option<Map<String, Value>> {
    let value = object(bytes)?;
    for field in MENTIONS {
        if let Some(deps) = value.get(field) {
            let deps = deps.as_object()?;
            if !deps
                .iter()
                .all(|(name, range)| package_name(name) && range.is_string())
            {
                return None;
            }
        }
    }
    Some(value)
}

fn object(bytes: &[u8]) -> Option<Map<String, Value>> {
    if bytes.len() as u64 > crate::skipped_config::CONFIG_INPUT_MAX_BYTES {
        return None;
    }
    let Value::Object(value) = serde_json::from_slice(bytes).ok()? else {
        return None;
    };
    Some(value)
}

/// Same-user ancestor replacement is outside T00; existing symlinks are not followed.
fn checkout_file(root: &Path, relative: &str, cap: usize) -> Option<Vec<u8>> {
    if !relative_path(relative, false) {
        return None;
    }
    for ancestor in Path::new(relative).ancestors().skip(1) {
        if !ancestor.as_os_str().is_empty()
            && !std::fs::symlink_metadata(root.join(ancestor))
                .ok()?
                .is_dir()
        {
            return None;
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join(relative))
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > cap as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= cap).then_some(bytes)
}

fn relative_path(path: &str, root: bool) -> bool {
    (root && path.is_empty())
        || (!path.is_empty()
            && !path.contains(['\\', '\0'])
            && path
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".."))
}

/// L8 checks only checkout-local misses. L7a's installed-package slots are never
/// proved by checkout absence, even when no node_modules directory exists.
pub(crate) fn check_relied_on(capture: &Capture, relied_on: &[(String, PathKind)]) -> bool {
    check_relied_on_with_limit(capture, relied_on, MAX_RELIED_ON)
}

pub(crate) fn check_relied_on_for_basis(
    capture: &Capture,
    root: &Path,
    root_id: &str,
    source_revision: &str,
    relied_on: &[(String, PathKind)],
) -> anyhow::Result<bool> {
    let (_, revision) = crate::native_evidence::captured_revision_header(capture, root, root_id)?;
    Ok(revision.id == source_revision && check_relied_on(capture, relied_on))
}

fn check_relied_on_with_limit(
    capture: &Capture,
    relied_on: &[(String, PathKind)],
    maximum: usize,
) -> bool {
    if relied_on.len() > maximum {
        return false;
    }
    let qualification = capture.path_qualification();
    relied_on.iter().all(|(path, kind)| {
        relative_path(path, false)
            && !path
                .split('/')
                .any(|part| part.to_uppercase() == "NODE_MODULES")
            && qualification.allows_missing(
                path,
                match kind {
                    PathKind::File => CapturePathKind::File,
                    PathKind::Folder => CapturePathKind::Folder,
                },
            )
            && checkout_missing(capture.physical_root(), path, *kind)
    })
}

fn checkout_missing(root: &Path, relative: &str, kind: PathKind) -> bool {
    let mut path = root.to_owned();
    if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        return false;
    }
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
        };
        let folder = parts.peek().is_some() || kind == PathKind::Folder;
        if meta.is_dir() {
            if parts.peek().is_none() {
                return false;
            }
        } else if meta.is_file() && folder {
            // A real, readable file proves this directory (and anything below it)
            // absent. A symlink, special file or failed open proves nothing.
            return std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path)
                .and_then(|file| file.metadata())
                .is_ok_and(|meta| meta.is_file());
        } else {
            return false;
        }
    }
    false
}

fn confined_yarn_path(path: &str) -> bool {
    if path.starts_with('/') || path.contains(['\\', '\0']) {
        return false;
    }
    let parts: Vec<_> = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    parts.len() > 2 && parts[..2] == [".yarn", "releases"] && !parts.contains(&"..")
}

fn package_name(name: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.contains(['/', '@', '\\', '\0'])
            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
    };
    if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('/')
            .is_some_and(|(scope, name)| part(scope) && part(name))
    } else {
        part(name)
    }
}

/// The names that the driver accepts in its table: `packageName` in the driver. A `node_modules`
/// segment and JavaScript's extra whitespace are ordinary text to Yarn's files.
fn linkable_name(name: &str) -> bool {
    package_name(name)
        && !name.starts_with('#')
        && !name.contains('\u{feff}')
        && !name
            .split('/')
            .any(|part| part.to_uppercase() == "NODE_MODULES")
}

/// One key for names that a case-insensitive file system puts in one folder.
fn folded(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

fn descriptor(text: &str) -> Option<(&str, &str)> {
    let start = usize::from(text.starts_with('@'));
    let index = text.get(start..)?.find('@')? + start;
    let (name, range) = text.split_at(index);
    (package_name(name) && range.len() > 1).then_some((name, &range[1..]))
}

fn workspace(text: &str) -> Option<(&str, &str)> {
    let (name, range) = descriptor(text)?;
    let dir = range.strip_prefix("workspace:")?;
    let dir = if dir == "." { "" } else { dir };
    relative_path(dir, true).then_some((name, dir))
}

/// The generated Yarn subset has no aliases, tags, escaped keys or flow collections.
fn scalar(text: &str) -> Option<&str> {
    if text.starts_with('"') || text.starts_with('\'') {
        let quote = text.as_bytes()[0] as char;
        let inner = text.strip_prefix(quote)?.strip_suffix(quote)?;
        (!inner.contains([quote, '\\']) && !inner.chars().any(char::is_control)).then_some(inner)
    } else {
        (!text.is_empty()
            && !text.starts_with(['&', '*', '!', '|', '>', '{', '[', '"', '\''])
            && !text.contains(['\\', '"', '\''])
            && !text.ends_with(':')
            && !text
                .as_bytes()
                .windows(2)
                .any(|pair| pair[0] == b':' && pair[1].is_ascii_whitespace())
            && !text.chars().any(char::is_control))
        .then_some(text)
    }
}

fn key_value(line: &str) -> Option<(&str, Option<&str>)> {
    let end = if line.starts_with('"') || line.starts_with('\'') {
        let quote = line.as_bytes()[0] as char;
        line.get(1..)?.find(quote)? + 2
    } else {
        line.find(':')?
    };
    let key = scalar(line.get(..end)?)?;
    let rest = line.get(end..)?.strip_prefix(':')?;
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        // Grouped lock descriptors are handled separately.
        return None;
    }
    if rest.is_empty() {
        Some((key, None))
    } else {
        Some((key, Some(rest.strip_prefix(' ')?)))
    }
}

#[derive(Default)]
struct LockEntry {
    resolution: String,
    deps: BTreeMap<String, String>,
}

struct Lock {
    schema: u32,
    entries: Vec<LockEntry>,
    descriptors: BTreeMap<String, usize>,
    importers: BTreeMap<String, usize>,
    // Entry IDs share resolutions across grouped descriptors, without duplicating strings.
    names: BTreeMap<String, BTreeSet<usize>>,
}

fn parse_lock(bytes: &[u8]) -> Result<Lock, ReasonCode> {
    use ReasonCode::{LockfileSchema, LockfileSyntax};
    if bytes.len() > MAX_LOCK_BYTES {
        return Err(ReasonCode::LockfileUnreadable);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| LockfileSyntax)?;
    let mut lock = Lock {
        schema: 0,
        entries: Vec::new(),
        descriptors: BTreeMap::new(),
        importers: BTreeMap::new(),
        names: BTreeMap::new(),
    };
    let mut metadata = false;
    let mut saw_metadata = false;
    let mut index = None;
    let mut section = "";
    let mut nested = false;
    let mut seen = BTreeSet::new();
    let mut children = BTreeSet::new();
    let mut properties = BTreeSet::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        let body = &line[indent..];
        match indent {
            0 => {
                let key =
                    scalar(body.strip_suffix(':').ok_or(LockfileSyntax)?).ok_or(LockfileSyntax)?;
                metadata = key == "__metadata";
                section = "";
                nested = false;
                seen.clear();
                if metadata {
                    if saw_metadata {
                        return Err(LockfileSyntax);
                    }
                    saw_metadata = true;
                    index = None;
                } else {
                    let id = lock.entries.len();
                    lock.entries.push(LockEntry::default());
                    index = Some(id);
                    for key in key.split(", ") {
                        let (name, _) = descriptor(key).ok_or(LockfileSyntax)?;
                        if lock.descriptors.insert(key.to_owned(), id).is_some() {
                            return Err(LockfileSyntax);
                        }
                        lock.names.entry(folded(name)).or_default().insert(id);
                    }
                }
            }
            2 => {
                let (key, value) = key_value(body).ok_or(LockfileSyntax)?;
                if !seen.insert(key) || (!metadata && index.is_none()) {
                    return Err(LockfileSyntax);
                }
                children.clear();
                nested = false;
                section = "";
                if metadata {
                    let value = scalar(value.ok_or(LockfileSyntax)?).ok_or(LockfileSyntax)?;
                    match key {
                        "version" => lock.schema = value.parse().map_err(|_| LockfileSchema)?,
                        "cacheKey" => {}
                        _ => return Err(LockfileSyntax),
                    }
                } else {
                    match (key, value) {
                        ("dependencies" | "peerDependencies" | "bin", None)
                        | ("dependenciesMeta" | "peerDependenciesMeta", None) => section = key,
                        (
                            "version" | "resolution" | "checksum" | "languageName" | "linkType"
                            | "conditions",
                            Some(value),
                        ) => {
                            let value = scalar(value).ok_or(LockfileSyntax)?;
                            if key == "resolution" {
                                let entry = &mut lock.entries[index.ok_or(LockfileSyntax)?];
                                entry.resolution = value.to_owned();
                            }
                        }
                        _ => return Err(LockfileSyntax),
                    }
                }
            }
            4 if !metadata && !section.is_empty() => {
                let (key, value) = key_value(body).ok_or(LockfileSyntax)?;
                if !children.insert(key) {
                    return Err(LockfileSyntax);
                }
                nested = matches!(section, "dependenciesMeta" | "peerDependenciesMeta");
                properties.clear();
                if nested {
                    if value.is_some() {
                        return Err(LockfileSyntax);
                    }
                } else {
                    let value = scalar(value.ok_or(LockfileSyntax)?).ok_or(LockfileSyntax)?;
                    if section != "bin" && !package_name(key) {
                        return Err(LockfileSyntax);
                    }
                    if section == "dependencies" {
                        lock.entries[index.ok_or(LockfileSyntax)?]
                            .deps
                            .insert(key.to_owned(), value.to_owned());
                    }
                }
            }
            6 if nested && !metadata => {
                let (key, value) = key_value(body).ok_or(LockfileSyntax)?;
                if !matches!(key, "optional" | "built" | "unplugged")
                    || !properties.insert(key)
                    || !matches!(value, Some("true" | "false"))
                {
                    return Err(LockfileSyntax);
                }
            }
            _ => return Err(LockfileSyntax),
        }
    }
    if !matches!(lock.schema, 6 | 8 | 9 | 10) {
        return Err(LockfileSchema);
    }
    for entry in &lock.entries {
        descriptor(&entry.resolution).ok_or(LockfileSyntax)?;
    }
    for (index, entry) in lock.entries.iter().enumerate() {
        if let Some((_, path)) = workspace(&entry.resolution)
            && lock.importers.insert(path.to_owned(), index).is_some()
        {
            return Err(LockfileSyntax);
        }
    }
    Ok(lock)
}

fn without_comment(text: &str) -> &str {
    let mut quote = None;
    for (index, c) in text.char_indices() {
        if matches!(c, '"' | '\'') {
            if quote == Some(c) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(c);
            }
        } else if c == '#'
            && quote.is_none()
            && (index == 0 || text.as_bytes()[index - 1].is_ascii_whitespace())
        {
            return text[..index].trim_end();
        }
    }
    text.trim_end()
}

struct ReadSettings {
    yarn: YarnSettings,
    extension_names: BTreeSet<String>,
}

fn parse_settings(bytes: &[u8]) -> Result<ReadSettings, ReasonCode> {
    use ReasonCode::{PackageExtensionsUnreadable, YarnSettingsUnreadable};
    let text = std::str::from_utf8(bytes).map_err(|_| YarnSettingsUnreadable)?;
    let mut result = ReadSettings {
        yarn: YarnSettings::default(),
        extension_names: BTreeSet::new(),
    };
    let mut seen = BTreeSet::new();
    let mut active = "";
    let mut extension_lines = Vec::new();
    let mut entry = false;
    let mut section = "";
    let mut peer = false;
    let mut extension_keys = BTreeSet::new();
    for line in text.lines() {
        let line = without_comment(line);
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        let body = &line[indent..];
        if indent == 0 {
            let (key, value) = key_value(body).ok_or(YarnSettingsUnreadable)?;
            if !seen.insert(key) {
                return Err(YarnSettingsUnreadable);
            }
            active = key;
            let allowed_scalar = |v: Option<&str>| {
                scalar(v.ok_or(YarnSettingsUnreadable)?)
                    .map(str::to_owned)
                    .ok_or(YarnSettingsUnreadable)
            };
            match key {
                "nodeLinker" => result.yarn.node_linker = Some(allowed_scalar(value)?),
                "yarnPath" => result.yarn.yarn_path = Some(allowed_scalar(value)?),
                "nmHoistingLimits" => {
                    let value = allowed_scalar(value)?;
                    if !matches!(value.as_str(), "none" | "workspaces" | "dependencies") {
                        return Err(YarnSettingsUnreadable);
                    }
                    result.yarn.nm_hoisting_limits = Some(value);
                }
                "enableTransparentWorkspaces" | "nmSelfReferences" => {
                    let value = match value.and_then(scalar) {
                        Some("true") => true,
                        Some("false") => false,
                        _ => return Err(YarnSettingsUnreadable),
                    };
                    if key == "nmSelfReferences" {
                        result.yarn.nm_self_references = Some(value);
                    } else {
                        result.yarn.enable_transparent_workspaces = Some(value);
                    }
                }
                "packageExtensions" => {
                    if !matches!(value, None | Some("{}")) {
                        return Err(PackageExtensionsUnreadable);
                    }
                    extension_lines.push(line);
                    if value.is_some() {
                        active = "emptyExtensions";
                    }
                }
                // Values outside the allowlist, including plugin configuration, are not read.
                _ => {}
            }
        } else if active == "packageExtensions" {
            let (key, value) = key_value(body).ok_or(PackageExtensionsUnreadable)?;
            if !extension_keys.insert((indent, key.to_owned())) {
                return Err(PackageExtensionsUnreadable);
            }
            match indent {
                2 => {
                    let (name, _) = descriptor(key).ok_or(PackageExtensionsUnreadable)?;
                    if value.is_some() {
                        return Err(PackageExtensionsUnreadable);
                    }
                    result.extension_names.insert(folded(name));
                    entry = true;
                    section = "";
                    extension_keys.retain(|(depth, _)| *depth == 2);
                }
                4 if entry => {
                    if value.is_some()
                        || !matches!(
                            key,
                            "dependencies" | "peerDependencies" | "peerDependenciesMeta"
                        )
                    {
                        return Err(PackageExtensionsUnreadable);
                    }
                    section = key;
                    peer = false;
                    extension_keys.retain(|(depth, _)| *depth <= 4);
                }
                6 if !section.is_empty() => {
                    if !package_name(key) {
                        return Err(PackageExtensionsUnreadable);
                    }
                    peer = section == "peerDependenciesMeta";
                    if peer {
                        if value.is_some() {
                            return Err(PackageExtensionsUnreadable);
                        }
                    } else {
                        scalar(value.ok_or(PackageExtensionsUnreadable)?)
                            .ok_or(PackageExtensionsUnreadable)?;
                    }
                    result.extension_names.insert(folded(key));
                    extension_keys.retain(|(depth, _)| *depth <= 6);
                }
                8 if peer && key == "optional" && matches!(value, Some("true" | "false")) => {}
                _ => return Err(PackageExtensionsUnreadable),
            }
            extension_lines.push(line);
        } else if matches!(
            active,
            "nodeLinker"
                | "yarnPath"
                | "enableTransparentWorkspaces"
                | "nmHoistingLimits"
                | "nmSelfReferences"
                | "emptyExtensions"
        ) {
            return Err(YarnSettingsUnreadable);
        }
    }
    if !extension_lines.is_empty() {
        result.yarn.package_extensions_sha256 = Some(hex::encode(Sha256::digest(
            extension_lines.join("\n").as_bytes(),
        )));
    }
    Ok(result)
}

#[derive(Default)]
struct Resolutions {
    global: BTreeMap<String, BTreeSet<Option<String>>>,
    parents: BTreeMap<String, BTreeSet<(Selector, Selector)>>,
}

impl Resolutions {
    fn blocks(
        &self,
        parent: &Map<String, Value>,
        entry: Option<&LockEntry>,
        name: &str,
        range: Option<&str>,
    ) -> bool {
        // Unparented entries exclude the name checkout-wide under L5/L6.
        self.global.contains_key(name) || self.parent_blocks(parent, entry, name, range)
    }

    fn parent_blocks(
        &self,
        parent: &Map<String, Value>,
        entry: Option<&LockEntry>,
        name: &str,
        range: Option<&str>,
    ) -> bool {
        self.parents.get(name).is_some_and(|selectors| {
            selectors.iter().any(|(from, dependency)| {
                from.covers_locator(parent, entry) && dependency.covers_descriptor(range)
            })
        })
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Selector {
    name: String,
    qualifier: Option<String>,
}

impl Selector {
    fn new((name, qualifier): (&str, Option<&str>)) -> Self {
        Self {
            name: name.to_owned(),
            qualifier: qualifier.map(str::to_owned),
        }
    }

    fn covers_locator(&self, manifest: &Map<String, Value>, entry: Option<&LockEntry>) -> bool {
        let locator = entry.and_then(|entry| descriptor(&entry.resolution));
        let manifest_name = text(manifest, "name");
        let locator_name = locator.map(|(name, _)| name);
        if manifest_name
            .zip(locator_name)
            .is_some_and(|(manifest, locator)| manifest != locator)
        {
            return manifest_name == Some(self.name.as_str())
                || locator_name == Some(self.name.as_str());
        }
        let name = manifest_name.or(locator_name);
        if name.is_some_and(|name| name != self.name) {
            return false;
        }
        let Some(qualifier) = self.qualifier.as_deref() else {
            return true;
        };
        let Some((_, reference)) = locator else {
            return true;
        };
        if let Some(path) = qualifier.strip_prefix("workspace:")
            && !matches!(path, "*" | "^" | "~")
            && (path == "." || relative_path(path, false))
        {
            return qualifier == reference;
        }
        if qualifier.strip_prefix("npm:").is_some_and(exact_version) {
            return qualifier == reference;
        }
        if exact_version(qualifier) {
            return reference.strip_prefix("npm:") == Some(qualifier);
        }
        // Ranges, plugin protocols and missing locator evidence cannot prove noncoverage.
        true
    }

    fn covers_descriptor(&self, range: Option<&str>) -> bool {
        let (Some(qualifier), Some(range)) = (self.qualifier.as_deref(), range) else {
            return true;
        };
        // Yarn 3 leaves `npm:` out of its lockfile.
        if qualifier.strip_prefix("npm:").unwrap_or(qualifier)
            == range.strip_prefix("npm:").unwrap_or(range)
        {
            return true;
        }
        if qualifier.starts_with("workspace:") || qualifier.starts_with("npm:") {
            return false;
        }
        if let Some(range) = range.strip_prefix("npm:")
            && !qualifier.contains(':')
        {
            return qualifier == range;
        }
        true
    }
}

fn selector_parts(value: &str) -> Option<(&str, Option<&str>)> {
    // Yarn 1's `**/name` has no meaning in later versions.
    if value.starts_with('*') {
        return None;
    }
    if package_name(value) {
        Some((value, None))
    } else {
        descriptor(value).map(|(name, qualifier)| (name, Some(qualifier)))
    }
}

fn exact_version(value: &str) -> bool {
    let (version, suffix) = value
        .split_once(['-', '+'])
        .map_or((value, None), |(version, suffix)| (version, Some(suffix)));
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
        && suffix.is_none_or(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        })
}

fn resolutions(root: &Map<String, Value>) -> Result<Resolutions, ReasonCode> {
    let mut result = Resolutions::default();
    let Some(value) = root.get("resolutions") else {
        return Ok(result);
    };
    let entries = value.as_object().ok_or(ReasonCode::ResolutionsUnreadable)?;
    for key in entries.keys() {
        // Yarn's selector is either a descriptor, or parent/descriptor. A scoped
        // identifier's slash is not a separator, nor is a slash in the range.
        let mut candidate = selector_parts(key).map(|selector| (None, selector));
        for (index, _) in key.match_indices('/') {
            let (left, right) = (&key[..index], &key[index + 1..]);
            if let (Some(parent), Some(selector)) = (selector_parts(left), selector_parts(right)) {
                candidate = Some((Some(parent), selector));
                break;
            }
        }
        // Prefer a parent selector to a descriptor whose range contains the separator.
        let (parent, selector) = candidate.ok_or(ReasonCode::ResolutionsUnreadable)?;
        if key.contains(['\\', '\0']) || key.chars().any(char::is_whitespace) || key.contains("//")
        {
            return Err(ReasonCode::ResolutionsUnreadable);
        }
        let selector = Selector::new(selector);
        if let Some(parent) = parent {
            result
                .parents
                .entry(selector.name.clone())
                .or_default()
                .insert((Selector::new(parent), selector));
        } else {
            result
                .global
                .entry(selector.name)
                .or_default()
                .insert(selector.qualifier);
        }
    }
    Ok(result)
}

fn text<'a>(manifest: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    manifest.get(key)?.as_str()
}

fn identity(manifest: &Map<String, Value>) -> Option<(&str, &str)> {
    let name = text(manifest, "name")?;
    Some((
        if name.is_empty() { "." } else { name },
        match text(manifest, "version") {
            Some("") => ".",
            Some(version) => version,
            None => "HEAD",
        },
    ))
}

fn has_hoisting(manifest: &Map<String, Value>) -> bool {
    match manifest.get("installConfig") {
        None => false,
        Some(Value::Object(config)) => config.contains_key("hoistingLimits"),
        Some(_) => true,
    }
}

fn in_boundary(path: &str, boundaries: &BTreeSet<String>) -> bool {
    boundaries
        .iter()
        .any(|dir| path == dir || path.starts_with(&format!("{dir}/")))
}

fn sorted_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn checkout_boundaries(inputs: &Inputs<'_>, markers: &[&str]) -> BTreeSet<String> {
    let mut directories = BTreeSet::new();
    for path in inputs.captured.keys().chain(inputs.paths) {
        for dir in Path::new(path).ancestors().skip(1) {
            if let Some(dir) = dir.to_str().filter(|dir| relative_path(dir, false)) {
                directories.insert(dir.to_owned());
            }
        }
    }
    directories.extend(inputs.packages.members.iter().cloned());
    let mut boundaries = BTreeSet::new();
    for dir in directories {
        if !relative_path(&dir, false)
            || dir
                .split('/')
                .any(|part| part.to_uppercase() == "NODE_MODULES")
        {
            continue;
        }
        let mut path = inputs.checkout.to_path_buf();
        let real_directory = dir.split('/').all(|part| {
            path.push(part);
            std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
        });
        let manifest = format!("{dir}/package.json");
        let unavailable_manifest = real_directory
            && !inputs.captured.get(&manifest).is_some_and(Option::is_some)
            && match std::fs::symlink_metadata(path.join("package.json")) {
                Ok(_) => true,
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            };
        if !real_directory
            || unavailable_manifest
            || markers.iter().any(
                |marker| match std::fs::symlink_metadata(path.join(marker)) {
                    Ok(_) => true,
                    Err(error) => error.kind() != std::io::ErrorKind::NotFound,
                },
            )
        {
            boundaries.insert(dir);
        }
    }
    boundaries
}

fn entry_count(links: &Links) -> usize {
    links.declared.values().map(BTreeMap::len).sum::<usize>()
        + links.single.len()
        + links.root_declared.len()
        + links
            .root_fallback_denied
            .values()
            .map(Vec::len)
            .sum::<usize>()
        + links.mentions.values().map(Vec::len).sum::<usize>()
        + links.boundaries.len()
        + links.symlinks.len()
        + links.not_captured.len()
        + links
            .ignore
            .iter()
            .map(|(_, lines)| 1 + lines.len())
            .sum::<usize>()
}

/// The lock names workspace folders even when capture had no script below them. Apply the
/// existing declaration matcher to those names, solely to read their plan-time settings;
/// they are never added to package ownership, candidates, importers or link targets.
fn source_free_members(inputs: &Inputs<'_>, lock: &Lock) -> Result<Vec<String>, ReasonCode> {
    use crate::js_workspace_inventory::{self as inventory, Declaration, Manifest};
    use crate::references::work::{REFERENCE_CEILING, Work};
    let paths: Vec<_> = lock
        .importers
        .keys()
        .filter(|dir| {
            !dir.is_empty()
                && inputs.packages.members.binary_search(dir).is_err()
                && !inputs.captured.contains_key(&format!("{dir}/package.json"))
        })
        .map(|dir| format!("{dir}/package.json"))
        .collect();
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut manifests: Vec<_> = inputs
        .captured
        .iter()
        .filter(|(path, _)| matches!(path.as_str(), "package.json" | "pnpm-workspace.yaml"))
        .map(|(path, bytes)| Manifest {
            path,
            bytes: bytes.as_deref(),
        })
        .collect();
    manifests.extend(paths.iter().map(|path| Manifest { path, bytes: None }));
    let mut work = Work::new(REFERENCE_CEILING);
    let Some(declaration) = inventory::members(&manifests, &mut work, &mut || Ok(()))
        .map_err(|_| ReasonCode::MemberManifestUnreadable)?
    else {
        return Ok(Vec::new());
    };
    let Declaration::Members(mut members) = declaration else {
        return Err(ReasonCode::MemberManifestUnreadable);
    };
    let mut result = Vec::new();
    while let Some(member) = members
        .next(&mut work, &mut || Ok(()))
        .map_err(|_| ReasonCode::MemberManifestUnreadable)?
    {
        if member.bytes.is_none() {
            result.push(member.dir.to_owned());
        }
    }
    Ok(result)
}

fn build(inputs: &Inputs<'_>, settings: &mut WorkspaceLinkSettings) -> Result<Links, ReasonCode> {
    use ReasonCode::*;
    let root = captured(inputs, "package.json")
        .and_then(manifest)
        .ok_or(RootManifestUnreadable)?;
    let lock = parse_lock(captured(inputs, "yarn.lock").ok_or(LockfileUnreadable)?)?;
    settings.lockfile_schema = Some(lock.schema);
    let rc = checkout_file(inputs.checkout, ".yarnrc.yml", MAX_SETTINGS_BYTES)
        .ok_or(YarnSettingsUnreadable)?;
    let read = parse_settings(&rc)?;
    settings.yarn = read.yarn;
    if settings.yarn.node_linker.as_deref() != Some("node-modules") {
        return Err(NodeLinker);
    }
    if let Some(path) = &settings.yarn.yarn_path
        && !confined_yarn_path(path)
    {
        return Err(YarnPath);
    }
    let overrides = resolutions(&root)?;
    let members: BTreeSet<_> = inputs.packages.members.iter().map(String::as_str).collect();
    let mut manifests = BTreeMap::from([(String::new(), root)]);
    let mut hoisting =
        settings.yarn.nm_hoisting_limits.is_some() || settings.yarn.nm_self_references.is_some();
    let mut budget = MAX_MEMBER_BYTES;
    let mut settings_names = BTreeSet::new();
    for member in &members {
        if !relative_path(member, false) {
            return Err(MemberManifestUnreadable);
        }
        let path = format!("{member}/package.json");
        if let Some(bytes) = inputs.captured.get(&path) {
            let value = bytes
                .as_deref()
                .and_then(manifest)
                .ok_or(MemberManifestUnreadable)?;
            if let Some(name) = text(&value, "name") {
                settings_names.insert(folded(name));
            }
            manifests.insert((*member).to_owned(), value);
        } else {
            let value = checkout_file(inputs.checkout, &path, MAX_MANIFEST_BYTES.min(budget));
            if let Some(bytes) = &value {
                budget -= bytes.len();
            }
            // A plan-only member contributes settings, never a target or an importer.
            match value.as_deref().and_then(manifest) {
                Some(value) => {
                    hoisting |= has_hoisting(&value);
                    if let Some(name) = text(&value, "name") {
                        settings_names.insert(folded(name));
                    }
                }
                None => hoisting = true,
            }
        }
    }
    for member in source_free_members(inputs, &lock)? {
        let path = format!("{member}/package.json");
        let bytes = checkout_file(inputs.checkout, &path, MAX_MANIFEST_BYTES.min(budget));
        if let Some(bytes) = &bytes {
            budget -= bytes.len();
        }
        match bytes.as_deref().and_then(manifest) {
            Some(value) => {
                hoisting |= has_hoisting(&value);
                if let Some(name) = text(&value, "name") {
                    settings_names.insert(folded(name));
                }
            }
            None => hoisting = true,
        }
    }
    let boundary_files = [
        "yarn.lock",
        ".yarnrc.yml",
        "package-lock.json",
        "pnpm-lock.yaml",
        "pnpm-workspace.yaml",
        "bun.lock",
        "bun.lockb",
    ];
    // Probe only ancestors already named by capture/ownership, never walk the checkout.
    // These markers are next-plan-only inputs; their contents are neither read nor hashed.
    let mut boundaries = checkout_boundaries(inputs, &boundary_files);
    for path in inputs.paths.iter().chain(inputs.captured.keys()) {
        let Some((dir, file)) = path.rsplit_once('/') else {
            continue;
        };
        if boundary_files.contains(&file) {
            boundaries.insert(dir.to_owned());
        }
        if file != "package.json" {
            continue;
        }
        let value = captured(inputs, path).and_then(manifest);
        if let Some(value) = &value {
            hoisting |= has_hoisting(value);
        }
        if value.as_ref().is_some_and(|m| m.contains_key("workspaces"))
            || (!members.contains(dir)
                && value
                    .as_ref()
                    .is_none_or(|m| MENTIONS.iter().any(|key| m.contains_key(*key))))
        {
            boundaries.insert(dir.to_owned());
        }
    }
    hoisting |= manifests.values().any(has_hoisting);
    for boundary in &boundaries {
        settings.reasons.insert(Reason {
            reason: Boundary,
            importer: Some(boundary.clone()),
            name: None,
        });
    }
    let mut identities = BTreeMap::new();
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (dir, value) in &manifests {
        if members.contains(dir.as_str())
            && let Some(name) = text(value, "name")
        {
            names.entry(folded(name)).or_default().push(dir.clone());
        }
    }
    // R8's namespace includes every captured package folder, not just members.
    for (path, bytes) in inputs.captured {
        if (path == "package.json" || path.ends_with("/package.json"))
            && let Some(value) = bytes.as_deref().and_then(object)
            && let Some((name, version)) = identity(&value)
        {
            *identities
                .entry((name.to_owned(), version.to_owned()))
                .or_insert(0usize) += 1;
        }
    }
    if read
        .extension_names
        .iter()
        .any(|name| settings_names.contains(name))
    {
        return Err(PackageExtensionsMember);
    }
    let mut links = Links {
        typescript: "5.9.3".to_owned(),
        declared: BTreeMap::new(),
        single: BTreeMap::new(),
        root_declared: BTreeMap::new(),
        root_fallback_denied: BTreeMap::new(),
        mentions: BTreeMap::new(),
        boundaries: boundaries.iter().cloned().collect(),
        ignore: inputs.ignore.to_vec(),
        symlinks: sorted_paths(inputs.symlinks),
        not_captured: sorted_paths(inputs.not_captured),
    };
    links.ignore.sort_by(|a, b| a.0.cmp(&b.0));
    links.ignore.dedup_by(|a, b| a.0 == b.0);
    for dirs in names.values() {
        for dir in dirs {
            let value = &manifests[dir];
            let Some(current) = text(value, "name").filter(|n| linkable_name(n)) else {
                continue;
            };
            let resolutions = lock.names.get(&folded(current));
            let why = if in_boundary(dir, &boundaries) {
                Some(Boundary)
            } else if dirs.len() != 1
                || identity(value).is_some_and(|(name, version)| {
                    identities.get(&(name.to_owned(), version.to_owned())) != Some(&1)
                })
            {
                Some(Nonunique)
            } else if current.starts_with("@types/")
                || lock
                    .importers
                    .get(dir)
                    .and_then(|i| workspace(&lock.entries[*i].resolution))
                    .is_some_and(|(name, _)| name != current)
                || resolutions.is_some_and(|res| {
                    res.len() == 1
                        && res
                            .iter()
                            .next()
                            .and_then(|i| workspace(&lock.entries[*i].resolution))
                            .is_some_and(|(n, path)| n != current || path != dir.as_str())
                })
            {
                Some(MemberName)
            } else if resolutions.is_none_or(|res| {
                res.is_empty()
                    || res.iter().any(|i| {
                        workspace(&lock.entries[*i].resolution) != Some((current, dir.as_str()))
                    })
            }) {
                Some(OtherPackage)
            } else if lock.names.contains_key(&folded(&types_name(current))) {
                Some(TypesPackage)
            } else {
                None
            };
            if let Some(reason) = why {
                settings.reasons.insert(Reason::name(reason, current));
            } else {
                links.single.insert(current.to_owned(), dir.clone());
            }
        }
    }
    for (importer, value) in &manifests {
        let mentioned: BTreeSet<_> = MENTIONS
            .iter()
            .filter_map(|kind| value.get(*kind)?.as_object())
            .flat_map(|deps| deps.keys().cloned())
            .collect();
        // A name left out here has no member in `single`, so it can't gain a link.
        links.mentions.insert(
            importer.clone(),
            mentioned
                .iter()
                .filter(|name| linkable_name(name))
                .cloned()
                .collect(),
        );
        let entry = lock.importers.get(importer).map(|i| &lock.entries[*i]);
        for name in mentioned
            .iter()
            .filter(|name| names.contains_key(&folded(name)))
        {
            let ranges: Vec<_> = DEPENDENCIES
                .iter()
                .filter_map(|kind| value.get(*kind)?.get(name)?.as_str())
                .collect();
            let why = if in_boundary(importer, &boundaries) {
                Some(Boundary)
            } else if ranges.is_empty() {
                Some(NoDeclaration)
            } else if ranges.iter().any(|range| *range != ranges[0]) {
                Some(Conflict)
            } else if entry.is_none_or(|entry| {
                let owner = workspace(&entry.resolution).map(|(name, _)| name);
                text(value, "name").is_some_and(|name| Some(name) != owner)
            }) {
                Some(MemberName)
            } else if entry
                .and_then(|entry| entry.deps.get(name))
                .is_none_or(|range| {
                    range != ranges[0] && range.strip_prefix("npm:") != Some(ranges[0])
                })
            {
                Some(RangeMismatch)
            } else if !links.single.contains_key(name) {
                // The name-scoped reason already explains the target refusal.
                continue;
            } else {
                let target = &manifests[&links.single[name]];
                let range = ranges[0];
                let version_range = text(target, "version").is_some_and(|version| {
                    range == version
                        || range.strip_prefix('^') == Some(version)
                        || range.strip_prefix('~') == Some(version)
                });
                if !matches!(range, "workspace:*" | "workspace:^" | "workspace:~")
                    && (!version_range
                        || settings.yarn.enable_transparent_workspaces == Some(false))
                {
                    Some(Range)
                } else if overrides.blocks(
                    value,
                    entry,
                    name,
                    entry.and_then(|entry| entry.deps.get(name).map(String::as_str)),
                ) {
                    Some(Resolution)
                } else if links.single[name] == *importer {
                    Some(RootDeclaration)
                } else {
                    let lock_range = &entry.ok_or(LockfileSyntax)?.deps[name];
                    let selected = lock
                        .descriptors
                        .get(&format!("{name}@{lock_range}"))
                        .map(|i| &lock.entries[*i]);
                    if selected.and_then(|e| workspace(&e.resolution))
                        != Some((name.as_str(), links.single[name].as_str()))
                    {
                        Some(RangeMismatch)
                    } else {
                        None
                    }
                }
            };
            if let Some(reason) = why {
                if reason == NoDeclaration {
                    settings
                        .reasons
                        .insert(Reason::pair(Mentioned, importer, name));
                }
                settings
                    .reasons
                    .insert(Reason::pair(reason, importer, name));
            } else {
                links
                    .declared
                    .entry(importer.clone())
                    .or_default()
                    .insert(name.clone(), links.single[name].clone());
            }
        }
    }
    for (name, member) in &links.single {
        if links.declared.get("").and_then(|d| d.get(name)) == Some(member) {
            if hoisting {
                settings.reasons.insert(Reason::name(Hoisting, name));
            } else {
                links.root_declared.insert(name.clone(), member.clone());
            }
        } else {
            settings.reasons.insert(Reason::name(RootDeclaration, name));
        }
    }
    let mut count = entry_count(&links);
    if count > MAX_LINK_ENTRIES {
        return Err(Limit);
    }
    for name in overrides
        .parents
        .keys()
        .filter(|name| links.root_declared.contains_key(*name))
    {
        let range = lock
            .importers
            .get("")
            .and_then(|i| lock.entries[*i].deps.get(name))
            .map(String::as_str);
        for (importer, manifest) in &manifests {
            if importer.is_empty() || links.mentions[importer].contains(name) {
                continue;
            }
            let entry = lock.importers.get(importer).map(|i| &lock.entries[*i]);
            if overrides.parent_blocks(manifest, entry, name, range) {
                if count == MAX_LINK_ENTRIES {
                    return Err(Limit);
                }
                links
                    .root_fallback_denied
                    .entry(importer.clone())
                    .or_default()
                    .push(name.clone());
                count += 1;
                settings
                    .reasons
                    .insert(Reason::pair(Resolution, importer, name));
            }
        }
    }
    Ok(links)
}

fn types_name(name: &str) -> String {
    format!(
        "@types/{}",
        name.strip_prefix('@').unwrap_or(name).replace('/', "__")
    )
}

#[cfg(test)]
mod planning_tests {
    use super::*;
    use crate::producer::{
        ProducerName, TrustProfile,
        package_projects::{self, Preparation},
        profiles::{self, Target},
        settings::{Setting, Source},
        worktree::{PackageInputs, RetainedInputs, RootInput},
    };
    use serde_json::json;
    use std::{fs, time::Instant};

    #[test]
    #[ignore = "observed debug timing: setup excluded, no scheduling-sensitive duration assertion"]
    fn plan_256_candidates_10000_scripts_with_workspace_table() {
        let checkout = tempfile::tempdir().unwrap();
        fs::write(
            checkout.path().join(".yarnrc.yml"),
            "nodeLinker: node-modules\n",
        )
        .unwrap();
        let mut inputs = RetainedInputs::default();
        let mut captured = BTreeMap::new();
        let mut add = |path: String, value: Value| {
            let bytes = serde_json::to_vec(&value).unwrap();
            captured.insert(path.clone(), Some(bytes.clone()));
            inputs.config.push(RootInput { path, bytes });
        };
        add(
            "package.json".into(),
            json!({"name":"root","workspaces":["packages/*"],
            "dependencies":{"@test/p000":"workspace:*"}}),
        );
        add("tsconfig.json".into(), json!({"files":["root.ts"]}));
        let mut lock = String::from(
            "__metadata:\n  version: 10\n\n\"root@workspace:.\":\n  resolution: \"root@workspace:.\"\n  dependencies:\n    \"@test/p000\": \"workspace:*\"\n\n",
        );
        let mut scripts = vec!["root.ts".to_owned()];
        for n in 0..256 {
            let dir = format!("packages/p{n:03}");
            fs::create_dir_all(checkout.path().join(&dir)).unwrap();
            add(
                format!("{dir}/package.json"),
                json!({"name":format!("@test/p{n:03}"),"version":"1.0.0"}),
            );
            add(format!("{dir}/tsconfig.json"), json!({"include":["src"]}));
            let descriptor = if n == 0 {
                format!("@test/p000@workspace:*, @test/p000@workspace:{dir}")
            } else {
                format!("@test/p{n:03}@workspace:{dir}")
            };
            lock.push_str(&format!(
                "\"{descriptor}\":\n  resolution: \"@test/p{n:03}@workspace:{dir}\"\n\n"
            ));
        }
        for n in 0..9999 {
            scripts.push(format!("packages/p{:03}/src/f{n:05}.ts", n % 256));
        }
        scripts.sort();
        captured.insert("yarn.lock".into(), Some(lock.into_bytes()));
        let paths = scripts.iter().cloned().collect();
        let row = profiles::row(
            Target::Real(ProducerName::ScipTypescript),
            TrustProfile::Restricted,
        )
        .unwrap();
        let rules = profiles::rules(&row);
        let project = Setting {
            name: "typescript.project",
            value: json!("tsconfig.json"),
            source: Source::Project,
            from: Vec::new(),
            detail: String::new(),
        };
        let references = Setting {
            name: "typescript.projectReferences",
            value: json!([]),
            source: Source::Project,
            from: Vec::new(),
            detail: String::new(),
        };
        let started = Instant::now();
        let members = package_projects::membership(&inputs, &mut || Ok(())).unwrap();
        let built = build_workspace_links(&Inputs {
            checkout: checkout.path(),
            packages: &members,
            captured: &captured,
            paths: &paths,
            ignore: &[],
            symlinks: &[],
            not_captured: &[],
        });
        let plan = package_projects::prepare_with_members(
            &inputs,
            &rules,
            &project,
            &references,
            checkout.path(),
            "0.4.0",
            &mut Preparation {
                scripts: &scripts,
                check: &mut || Ok(()),
            },
            members,
        )
        .unwrap();
        let mut packages = PackageInputs::new(plan).unwrap();
        let members = packages.plan.members.clone();
        packages.select_links(built.links, None, members).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(packages.plan.candidates.len(), 256);
        assert_eq!(scripts.len(), 10_000);
        assert!(packages.active_links());
        println!(
            "workspace-link planning: 256 candidate packages, 10000 scripts, table and serialization included, setup excluded: {elapsed:?}"
        );
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    use crate::{indexer::IndexOptions, model::CancelFlag};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tempfile::TempDir;

    struct Checkout(TempDir);

    impl Checkout {
        fn new() -> Self {
            let checkout = Self(tempfile::tempdir().unwrap());
            checkout.put("anchor.ts", b"export {};\n");
            checkout
        }

        fn put(&self, relative: &str, bytes: &[u8]) {
            let path = self.0.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        fn capture(&self) -> Capture {
            self.capture_with_options(|_| {})
        }

        fn capture_with_options(&self, change: impl FnOnce(&mut IndexOptions)) -> Capture {
            let mut options = IndexOptions::new(self.0.path().to_owned());
            change(&mut options);
            Capture::admit(&options, &CancelFlag::default(), &|_| {}).unwrap()
        }
    }

    fn check(capture: &Capture, path: &str, kind: PathKind) -> bool {
        check_relied_on(capture, &[(path.to_owned(), kind)])
    }

    fn has_source(capture: &Capture, path: &str) -> bool {
        capture.files.iter().any(|file| file.path == path)
    }

    #[test]
    fn case_aliases_of_node_modules_are_not_absence_proofs() {
        let checkout = Checkout::new();
        let capture = checkout.capture();
        for folder in [
            "node_modules",
            "NODE_MODULES",
            "NoDe_MoDuLeS",
            "node_moduleſ",
        ] {
            for kind in [PathKind::File, PathKind::Folder] {
                assert!(!check(
                    &capture,
                    &format!("app/{folder}/other/missing.ts"),
                    kind
                ));
            }
        }
        assert!(check(&capture, "app/ordinary/missing.ts", PathKind::File));
    }

    #[test]
    fn capture_and_relied_on_use_same_decision() {
        let checkout = Checkout::new();
        checkout.put(".ignore", b"omitted*/\n");
        checkout.put("omitted-present/index.ts", b"export {};\n");
        checkout.put("included/index.ts", b"export {};\n");
        let capture = checkout.capture();
        assert!(!has_source(&capture, "omitted-present/index.ts"));
        assert!(has_source(&capture, "included/index.ts"));

        // Both probes are physically absent. Only capture's rule can distinguish
        // them; a metadata-only checker would incorrectly accept the second.
        assert!(check(&capture, "included-missing", PathKind::Folder));
        assert!(!check(&capture, "omitted-missing", PathKind::Folder));
        assert!(!check(&capture, "omitted-present/index.ts", PathKind::File));
        assert!(!check(&capture, "included/index.ts", PathKind::File));

        // An ordinary file's suffix cannot turn its parent into a folder probe.
        assert!(check(&capture, "included/absent.ts", PathKind::File));
        assert!(!check(&capture, "dist/absent.ts", PathKind::File));
        assert!(!check(&capture, ".hidden/absent.ts", PathKind::File));
    }

    #[test]
    fn ignore_whitelist_precedence_is_shared() {
        let checkout = Checkout::new();
        checkout.put(".ignore", b"!parent/visible.ts\n!.hidden.ts\nprobe*/\n");
        checkout.put(".gitignore", b"parent/visible.ts\n.hidden.ts\n");
        checkout.put("parent/.ignore", b"!probe-allowed/\n");
        checkout.put("parent/.gitignore", b"visible.ts\nprobe-allowed/\n");
        checkout.put("parent/visible.ts", b"export {};\n");
        checkout.put(".hidden.ts", b"export {};\n");
        checkout.put("parent/probe-allowed/index.ts", b"export {};\n");
        checkout.put("parent/probe-blocked/index.ts", b"export {};\n");
        let capture = checkout.capture();
        assert!(has_source(&capture, "parent/visible.ts"));
        assert!(has_source(&capture, ".hidden.ts"));
        assert!(has_source(&capture, "parent/probe-allowed/index.ts"));
        assert!(!has_source(&capture, "parent/probe-blocked/index.ts"));
        assert!(check(
            &capture,
            "parent/probe-allowed/absent.ts",
            PathKind::File
        ));
        assert!(!check(
            &capture,
            "parent/probe-blocked/absent.ts",
            PathKind::File
        ));
        assert!(!check(&capture, ".hidden.ts", PathKind::File));

        // Verification must use the captured bytes, not reload live ignore files.
        checkout.put("parent/.ignore", b"probe-allowed/\n!probe-blocked/\n");
        assert!(check(
            &capture,
            "parent/probe-allowed/absent.ts",
            PathKind::File
        ));
        assert!(!check(
            &capture,
            "parent/probe-blocked/absent.ts",
            PathKind::File
        ));
    }

    #[test]
    fn dotfile_probe_is_checked_as_file() {
        let checkout = Checkout::new();
        checkout.put("member/index.ts", b"export {};\n");
        checkout.put("member/.ignore", b".ts/\n");
        let capture = checkout.capture();
        for path in ["member/.ts", "member/.d.ts", "member/.tsx"] {
            assert!(check(&capture, path, PathKind::File), "{path}");
            assert!(!check(&capture, path, PathKind::Folder), "{path}");
        }
        checkout.put("member/.ts", b"export {};\n");
        let capture = checkout.capture();
        assert!(!has_source(&capture, "member/.ts"));
        assert!(!check(&capture, "member/.ts", PathKind::File));
    }

    #[test]
    fn dotted_directory_is_checked_as_folder() {
        let checkout = Checkout::new();
        checkout.put(".ignore", b"x_types.gen/\n");
        checkout.put("x_types.gen.ts", b"export {};\n");
        checkout.put("index.web.tsx", b"export {};\n");
        let capture = checkout.capture();
        assert!(has_source(&capture, "x_types.gen.ts"));
        assert!(has_source(&capture, "index.web.tsx"));
        assert!(!check(&capture, "x_types.gen", PathKind::Folder));
        assert!(check(&capture, "x_types.gen", PathKind::File));
        assert!(check(&capture, "index.web", PathKind::Folder));
    }

    #[test]
    fn existing_file_proves_folder_missing() {
        let checkout = Checkout::new();
        checkout.put("candidate", b"not a directory\n");
        let capture = checkout.capture();
        assert!(check(&capture, "candidate", PathKind::Folder));
        assert!(check(&capture, "candidate/absent.ts", PathKind::File));
        assert!(!check(&capture, "candidate", PathKind::File));
    }

    #[test]
    fn existing_folder_does_not_prove_file_missing() {
        let checkout = Checkout::new();
        checkout.put("candidate/index.ts", b"export {};\n");
        let capture = checkout.capture();
        assert!(!check(&capture, "candidate", PathKind::File));
        assert!(!check(&capture, "candidate", PathKind::Folder));
        assert!(check(&capture, "candidate/absent.ts", PathKind::File));
    }

    #[test]
    fn symlink_or_skipped_path_repeats() {
        let checkout = Checkout::new();
        checkout.put("real/index.ts", b"export {};\n");
        symlink("real", checkout.0.path().join("linked")).unwrap();
        symlink("absent", checkout.0.path().join("dangling")).unwrap();
        symlink("real/index.ts", checkout.0.path().join("linked.ts")).unwrap();
        checkout.put("oversized.ts", &[b'x'; 64]);
        checkout.put("invalid.ts", &[0xff]);
        checkout.put("package.json", &[b'x'; 64]);
        let capture = checkout.capture_with_options(|options| {
            options.max_file_bytes = 32;
            options.max_config_bytes = 32;
        });
        assert_eq!(
            capture.bytes(&capture.physical_root().join("package.json")),
            Some(crate::skipped_config::PLACEHOLDER)
        );
        assert!(!check(&capture, "package.json", PathKind::File));
        assert!(!check(&capture, "package.json", PathKind::Folder));
        for path in ["linked", "dangling", "linked.ts"] {
            assert!(!check(&capture, path, PathKind::File), "{path}");
            assert!(!check(&capture, path, PathKind::Folder), "{path}");
            assert!(!check(
                &capture,
                &format!("{path}/absent.ts"),
                PathKind::File
            ));
        }
        for path in ["oversized.ts", "invalid.ts"] {
            assert!(capture.files.iter().any(|file| {
                file.path == path
                    && crate::skipped_source::skipped(&file.language, &file.text).is_some()
            }));
            assert!(!check(&capture, path, PathKind::File));
            assert!(!check(&capture, path, PathKind::Folder));
            assert!(!check(
                &capture,
                &format!("{path}/absent.ts"),
                PathKind::File
            ));
        }

        checkout.put("unreadable", b"not a directory\n");
        std::fs::set_permissions(
            checkout.0.path().join("unreadable"),
            std::fs::Permissions::from_mode(0o0),
        )
        .unwrap();
        if unsafe { libc::geteuid() } != 0 {
            assert!(!check(&capture, "unreadable", PathKind::Folder));
            assert!(!check(&capture, "unreadable/absent.ts", PathKind::File));
        }
    }

    #[test]
    fn nonregular_path_is_not_missing_proof() {
        let checkout = Checkout::new();
        let fifo = std::ffi::CString::new(
            checkout
                .0
                .path()
                .join("candidate")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let _socket =
            std::os::unix::net::UnixListener::bind(checkout.0.path().join("socket")).unwrap();
        let capture = checkout.capture();
        for path in ["candidate", "socket"] {
            assert!(!check(&capture, path, PathKind::File), "{path}");
            assert!(!check(&capture, path, PathKind::Folder), "{path}");
            assert!(!check(
                &capture,
                &format!("{path}/absent.ts"),
                PathKind::File
            ));
        }
    }

    #[test]
    fn relied_on_node_modules_path_fails() {
        let checkout = Checkout::new();
        let capture = checkout.capture();
        for path in [
            "node_modules",
            "node_modules/pkg/index.ts",
            "member/node_modules/@scope/pkg",
            "member/node_modules/@types/scope__pkg/index.d.ts",
        ] {
            assert!(!check(&capture, path, PathKind::File), "{path}");
            assert!(!check(&capture, path, PathKind::Folder), "{path}");
        }
        assert!(check(
            &capture,
            "not_node_modules/absent.ts",
            PathKind::File
        ));
        for path in [
            "",
            "/outside.ts",
            "../outside.ts",
            "a/../b",
            "a//b",
            "./a",
            "a/",
            "a\\b",
            "a\0b",
        ] {
            assert!(!check(&capture, path, PathKind::File), "{path:?}");
        }
    }

    #[test]
    fn relied_on_limit_repeats() {
        assert_eq!(MAX_RELIED_ON, 262_144);
        let checkout = Checkout::new();
        let capture = checkout.capture();
        let paths = [
            ("a.ts".to_owned(), PathKind::File),
            ("b.gen".to_owned(), PathKind::Folder),
            ("c/.ts".to_owned(), PathKind::File),
        ];
        assert!(check_relied_on(&capture, &paths));
        assert!(check_relied_on_with_limit(&capture, &paths[..2], 2));
        assert!(!check_relied_on_with_limit(&capture, &paths, 2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    const NAME: &str = "@acme/foo";
    const MEMBER: &str = "packages/foo";

    struct Workspace {
        checkout: TempDir,
        packages: Plan,
        captured: BTreeMap<String, Option<Vec<u8>>>,
        paths: BTreeSet<String>,
        ignore: Vec<(String, Vec<String>)>,
        symlinks: Vec<String>,
        not_captured: Vec<String>,
    }

    impl Workspace {
        fn new() -> Self {
            let fixture = fixture();
            let mut workspace = Self {
                checkout: tempfile::tempdir().unwrap(),
                packages: Plan {
                    members: vec!["app".to_owned(), MEMBER.to_owned()],
                    ..Plan::default()
                },
                captured: BTreeMap::new(),
                paths: BTreeSet::new(),
                ignore: Vec::new(),
                symlinks: Vec::new(),
                not_captured: Vec::new(),
            };
            for (path, value) in fixture["base"].as_object().unwrap() {
                workspace.put(path, value.as_str().unwrap());
            }
            workspace
        }

        fn put(&mut self, path: &str, bytes: &str) {
            let absolute = self.checkout.path().join(path);
            std::fs::create_dir_all(absolute.parent().unwrap()).unwrap();
            std::fs::write(absolute, bytes).unwrap();
            self.paths.insert(path.to_owned());
            if path != ".yarnrc.yml" {
                self.captured
                    .insert(path.to_owned(), Some(bytes.as_bytes().to_vec()));
            }
        }

        fn change_manifest(&mut self, path: &str, change: impl FnOnce(&mut Value)) {
            let mut value: Value =
                serde_json::from_slice(self.captured[path].as_deref().unwrap()).unwrap();
            change(&mut value);
            self.put(path, &serde_json::to_string(&value).unwrap());
        }

        fn lock(&self) -> String {
            String::from_utf8(self.captured["yarn.lock"].clone().unwrap()).unwrap()
        }

        fn settings(&mut self, extra: &str) {
            self.put(".yarnrc.yml", &format!("nodeLinker: node-modules\n{extra}"));
        }

        fn root_declaration(&mut self) {
            self.change_manifest("package.json", |value| {
                value["devDependencies"] = serde_json::json!({(NAME): "workspace:^"});
            });
            self.put("app/package.json", r#"{"name":"app"}"#);
            let lock = self.lock().replace("app@workspace:app", "root@workspace:.");
            self.put("yarn.lock", &lock);
        }

        fn inputs(&self) -> Inputs<'_> {
            Inputs {
                checkout: self.checkout.path(),
                packages: &self.packages,
                captured: &self.captured,
                paths: &self.paths,
                ignore: &self.ignore,
                symlinks: &self.symlinks,
                not_captured: &self.not_captured,
            }
        }

        fn build(&self) -> BuiltLinks {
            build_workspace_links(&self.inputs())
        }

        fn uncaptured_member(&mut self, dir: &str, bytes: &str) {
            self.packages.members.push(dir.to_owned());
            let path = format!("{dir}/package.json");
            self.put(&path, bytes);
            self.captured.remove(&path);
        }
    }

    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/producer/workspace-links/table/cases.json"
        ))
        .unwrap()
    }

    fn reason(built: &BuiltLinks, code: ReasonCode, importer: Option<&str>, name: Option<&str>) {
        let expected = Reason {
            reason: code,
            importer: importer.map(str::to_owned),
            name: name.map(str::to_owned),
        };
        assert!(
            built.settings.reasons.contains(&expected),
            "missing {expected:?}: {:?}",
            built.settings.reasons
        );
    }

    fn checkout_refusal(workspace: &Workspace, code: ReasonCode) {
        let built = workspace.build();
        assert!(built.links.is_none());
        assert!(built.settings.table_sha256.is_none());
        reason(&built, code, None, None);
    }

    fn pair_refusal(workspace: &Workspace, code: ReasonCode) {
        let built = workspace.build();
        assert!(
            !built.links.as_ref().unwrap().declared.contains_key("app"),
            "refused pair must not be authorized"
        );
        reason(&built, code, Some("app"), Some(NAME));
    }

    fn app_is_linked(workspace: &Workspace) {
        let built = workspace.build();
        assert_eq!(built.links.as_ref().unwrap().declared["app"][NAME], MEMBER);
    }

    fn name_is_not_authorized(links: &Links, name: &str) {
        assert!(!links.single.contains_key(name));
        assert!(!links.root_declared.contains_key(name));
        assert!(
            links
                .declared
                .values()
                .all(|pairs| !pairs.contains_key(name))
        );
        assert!(
            links
                .root_fallback_denied
                .values()
                .all(|names| !names.iter().any(|denied| denied == name))
        );
    }

    fn ported_table_case(id: &str) {
        let fixture = fixture();
        assert_eq!(fixture["cases"].as_array().unwrap().len(), 27);
        let case = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["id"] == id)
            .unwrap();
        let mut workspace = Workspace::new();
        if case["rootDeclaration"] == true {
            workspace.root_declaration();
        }
        if let Some(extra) = case["settings"].as_str() {
            workspace.settings(extra);
        }
        if let Some(files) = case["files"].as_object() {
            for (path, bytes) in files {
                workspace.put(path, bytes.as_str().unwrap());
            }
        }
        for key in ["uncapturedMembers", "capturedMembers"] {
            if let Some(members) = case[key].as_array() {
                for member in members {
                    let member = member.as_str().unwrap();
                    workspace.packages.members.push(member.to_owned());
                    if key == "uncapturedMembers" {
                        workspace.captured.remove(&format!("{member}/package.json"));
                    }
                }
            }
        }
        let mut lock = workspace.lock();
        if let Some(schema) = case["schema"].as_u64() {
            lock = lock.replacen("version: 8", &format!("version: {schema}"), 1);
        }
        if let Some(dependency) = case["extraDependency"].as_str() {
            lock = lock.replace(
                "    \"@acme/foo\": \"workspace:^\"\n",
                &format!("    \"@acme/foo\": \"workspace:^\"\n{dependency}"),
            );
        }
        if let Some(extra) = case["extraLock"].as_str() {
            lock.push_str(extra);
        }
        workspace.put("yarn.lock", &lock);
        let built = workspace.build();
        assert_eq!(
            built.links.as_ref().map_or(0, |links| links.declared.len()),
            case["declared"].as_u64().unwrap() as usize,
            "{id}"
        );
        match case["scope"].as_str() {
            Some("checkout") => assert!(built.links.is_none(), "{id}"),
            Some("name") if case["declared"] == 0 => {
                let links = built.links.as_ref().unwrap();
                name_is_not_authorized(links, NAME);
                assert_eq!(links.single["app"], "app", "{id}");
            }
            _ => {}
        }
        if case["declared"] == 1 {
            let links = built.links.as_ref().unwrap();
            let importer = if case["rootDeclaration"] == true {
                ""
            } else {
                "app"
            };
            assert_eq!(
                links.declared,
                BTreeMap::from([(
                    importer.to_owned(),
                    BTreeMap::from([(NAME.to_owned(), MEMBER.to_owned())]),
                )]),
                "{id}"
            );
            assert_eq!(links.single[NAME], MEMBER, "{id}");
            if importer == "app" {
                assert_eq!(links.single["app"], "app", "{id}");
            }
        }
        if let Some(expected) = case["rootDeclared"].as_u64() {
            assert_eq!(
                built.links.as_ref().unwrap().root_declared.len(),
                expected as usize,
                "{id}"
            );
            if expected == 1 {
                assert_eq!(
                    built.links.as_ref().unwrap().root_declared,
                    BTreeMap::from([(NAME.to_owned(), MEMBER.to_owned())]),
                    "{id}"
                );
            }
        }
        if let Some(expected) = case["reason"].as_str() {
            let reasons = serde_json::to_value(&built.settings.reasons).unwrap();
            let found = reasons.as_array().unwrap().iter().find(|r| {
                r["reason"] == expected
                    && match case["scope"].as_str().unwrap() {
                        "checkout" => r["importer"].is_null() && r["name"].is_null(),
                        "name" => r["importer"].is_null() && r["name"] == NAME,
                        "pair" => r["importer"] == "app" && r["name"] == NAME,
                        scope => panic!("unknown fixture scope {scope}"),
                    }
            });
            assert!(found.is_some(), "{id}: {reasons}");
        }
        if case["schema"].as_u64().is_some_and(|s| s != 11) {
            assert_eq!(
                built.settings.lockfile_schema.unwrap() as u64,
                case["schema"].as_u64().unwrap(),
                "{id}"
            );
        }
    }

    macro_rules! table_cases {
        ($($test:ident => $id:literal),+ $(,)?) => {
            $(
                #[test]
                fn $test() {
                    ported_table_case($id);
                }
            )+
        };
    }

    table_cases! {
        ported_table_cases_t01 => "T01",
        ported_table_cases_t02 => "T02",
        ported_table_cases_t03 => "T03",
        ported_table_cases_t04 => "T04",
        ported_table_cases_t05 => "T05",
        ported_table_cases_t06 => "T06",
        ported_table_cases_t07 => "T07",
        ported_table_cases_t08 => "T08",
        ported_table_cases_t09 => "T09",
        ported_table_cases_t10 => "T10",
        ported_table_cases_t11 => "T11",
        ported_table_cases_t12 => "T12",
        ported_table_cases_t13 => "T13",
        ported_table_cases_t14 => "T14",
        ported_table_cases_t15 => "T15",
        ported_table_cases_t16 => "T16",
        ported_table_cases_t17 => "T17",
        ported_table_cases_t18 => "T18",
        ported_table_cases_t19 => "T19",
        ported_table_cases_t20 => "T20",
        ported_table_cases_t21 => "T21",
        ported_table_cases_t22 => "T22",
        ported_table_cases_t23 => "T23",
        ported_table_cases_t24 => "T24",
        ported_table_cases_t25 => "T25",
        ported_table_cases_t26 => "T26",
        ported_table_cases_t27 => "T27",
    }

    #[test]
    fn package_extensions_unrelated_target_keeps_table() {
        ported_table_case("T02");
    }

    #[test]
    fn package_extensions_member_target_disables_table() {
        ported_table_case("T04");
    }

    #[test]
    fn package_extensions_added_member_dependency_disables_table() {
        ported_table_case("T05");
    }

    #[test]
    fn package_extensions_added_member_peer_disables_table() {
        ported_table_case("T06");
    }

    #[test]
    fn package_extensions_unreadable_disables_table() {
        ported_table_case("T07");
    }

    #[test]
    fn uncaptured_member_manifest_unreadable_keeps_table_and_blocks_hoisted_fallback() {
        ported_table_case("T25");
    }

    fn source_free_extension_refusal(extension: &str) {
        let mut workspace = Workspace::new();
        workspace.uncaptured_member("packages/doc", r#"{"name":"guide"}"#);
        let links = workspace.build().links.unwrap();
        assert!(!links.single.contains_key("guide"));
        assert!(!links.mentions.contains_key("packages/doc"));
        assert!(!links.declared.contains_key("packages/doc"));
        workspace.settings(extension);
        checkout_refusal(&workspace, ReasonCode::PackageExtensionsMember);
    }

    #[test]
    fn package_extensions_source_free_member_target_disables_table() {
        source_free_extension_refusal("packageExtensions:\n  \"guide@*\":\n");
    }

    #[test]
    fn package_extensions_added_source_free_dependency_disables_table() {
        source_free_extension_refusal(
            "packageExtensions:\n  \"outside@*\":\n    dependencies:\n      guide: \"*\"\n",
        );
    }

    #[test]
    fn package_extensions_added_source_free_peer_disables_table() {
        source_free_extension_refusal(
            "packageExtensions:\n  \"outside@*\":\n    peerDependencies:\n      guide: \"*\"\n",
        );
    }

    #[test]
    fn source_free_names_do_not_disable_unrelated_extensions_or_create_links() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.uncaptured_member("packages/doc", r#"{"name":"guide"}"#);
        workspace.settings(
            "packageExtensions:\n  \"outside@*\":\n    dependencies:\n      unrelated: \"*\"\n",
        );
        let links = workspace.build().links.unwrap();
        assert_eq!(links.declared[""][NAME], MEMBER);
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert!(!links.single.contains_key("guide"));
        assert!(!links.mentions.contains_key("packages/doc"));
    }

    #[test]
    fn unreadable_source_free_name_keeps_table_and_conservatively_blocks_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.uncaptured_member("packages/doc", "{");
        workspace.settings("packageExtensions:\n  \"guide@*\":\n");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.declared[""][NAME], MEMBER);
        assert!(links.root_declared.is_empty());
        assert!(!links.mentions.contains_key("packages/doc"));
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn unsupported_lockfile_schema_disables_links() {
        ported_table_case("T15");
    }

    #[test]
    fn strict_lockfile_grammar_failure_disables_links() {
        let mut workspace = Workspace::new();
        for suffix in [
            "\nnot yaml\n",
            "\n  unknown: value\n",
            "\n   resolution: value\n",
            "\n  dependencies:\n    foo: {nested: value}\n",
            "\n  peerDependenciesMeta:\n    foo:\n      optional: maybe\n",
        ] {
            let lock = Workspace::new().lock();
            workspace.put("yarn.lock", &format!("{lock}{suffix}"));
            checkout_refusal(&workspace, ReasonCode::LockfileSyntax);
        }
    }

    #[test]
    fn unquoted_colon_whitespace_lock_value_disables_links() {
        let mut workspace = Workspace::new();
        let lock = workspace
            .lock()
            .replace("languageName: unknown", "languageName: node: invalid");
        workspace.put("yarn.lock", &lock);
        checkout_refusal(&workspace, ReasonCode::LockfileSyntax);
    }

    #[test]
    fn unquoted_colon_whitespace_yarn_path_disables_links() {
        let mut workspace = Workspace::new();
        workspace.settings("yarnPath: .yarn/releases/custom.cjs: invalid\n");
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
    }

    #[test]
    fn quoted_colon_whitespace_scalars_remain_readable() {
        let mut workspace = Workspace::new();
        let lock = workspace
            .lock()
            .replace("languageName: unknown", "languageName: \"node: literal\"");
        workspace.put("yarn.lock", &lock);
        workspace.settings("yarnPath: \".yarn/releases/custom.cjs: literal\"\n");
        app_is_linked(&workspace);
    }

    #[test]
    fn unreadable_root_lockfile_disables_links() {
        let mut workspace = Workspace::new();
        workspace.captured.insert("yarn.lock".to_owned(), None);
        checkout_refusal(&workspace, ReasonCode::LockfileUnreadable);
    }

    #[test]
    fn missing_or_non_node_modules_linker_disables_links() {
        let mut workspace = Workspace::new();
        for bytes in ["", "nodeLinker: pnp\n", "nodeLinker: pnpm\n"] {
            workspace.put(".yarnrc.yml", bytes);
            checkout_refusal(&workspace, ReasonCode::NodeLinker);
        }
    }

    #[test]
    fn unreadable_required_yarn_settings_disables_links() {
        let mut workspace = Workspace::new();
        for bytes in [
            "nodeLinker: node-modules\nnodeLinker: pnp\n",
            "nodeLinker: *linker\n",
            "nodeLinker:\n  value: node-modules\n",
            "nodeLinker: node-modules\nenableTransparentWorkspaces: maybe\n",
        ] {
            workspace.put(".yarnrc.yml", bytes);
            checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
        }
        std::fs::remove_file(workspace.checkout.path().join(".yarnrc.yml")).unwrap();
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
    }

    #[test]
    fn absolute_yarn_path_disables_links() {
        let mut workspace = Workspace::new();
        workspace.settings("yarnPath: /.yarn/releases/yarn.cjs\n");
        checkout_refusal(&workspace, ReasonCode::YarnPath);
    }

    #[test]
    fn parent_component_yarn_path_disables_links() {
        let mut workspace = Workspace::new();
        workspace.settings("yarnPath: .yarn/releases/../yarn.cjs\n");
        checkout_refusal(&workspace, ReasonCode::YarnPath);
    }

    #[test]
    fn yarn_path_outside_releases_disables_links() {
        let mut workspace = Workspace::new();
        workspace.settings("yarnPath: tools/yarn.cjs\n");
        checkout_refusal(&workspace, ReasonCode::YarnPath);
    }

    #[test]
    fn confined_yarn_path_does_not_require_a_release_filename_pattern() {
        let mut workspace = Workspace::new();
        for path in [
            ".yarn/releases/custom/named.js",
            "./.yarn/releases/custom.js",
        ] {
            workspace.settings(&format!("yarnPath: {path}\n"));
            app_is_linked(&workspace);
        }
    }

    #[test]
    fn unreadable_root_manifest_disables_links() {
        let mut workspace = Workspace::new();
        for bytes in ["{", "[]", "null"] {
            workspace.put("package.json", bytes);
            checkout_refusal(&workspace, ReasonCode::RootManifestUnreadable);
        }
    }

    #[test]
    fn unreadable_captured_member_manifest_disables_links() {
        ported_table_case("T27");
    }

    #[test]
    fn unreadable_resolution_key_disables_links() {
        for key in ["not a selector", "**/@acme/foo", "**/foo"] {
            let mut workspace = Workspace::new();
            workspace.change_manifest("package.json", |root| {
                root["resolutions"] = serde_json::json!({(key): "workspace:^"});
            });
            checkout_refusal(&workspace, ReasonCode::ResolutionsUnreadable);
        }
    }

    #[test]
    fn npm_qualifier_covers_the_range_that_yarn_3_writes_without_it() {
        let selector = Selector::new(("@acme/foo", Some("npm:^1.0.0")));
        assert!(selector.covers_descriptor(Some("^1.0.0")));
        assert!(selector.covers_descriptor(Some("npm:^1.0.0")));
        assert!(!selector.covers_descriptor(Some("^2.0.0")));
        assert!(!selector.covers_descriptor(Some("workspace:^")));
    }

    #[test]
    fn link_entry_cap_disables_links_with_limit() {
        assert_eq!(MAX_LINK_ENTRIES, 65_536);
        let mut workspace = Workspace::new();
        let count = entry_count(workspace.build().links.as_ref().unwrap());
        workspace.ignore = vec![(
            String::new(),
            vec!["dist/".to_owned(); MAX_LINK_ENTRIES - count - 1],
        )];
        let built = workspace.build();
        assert_eq!(entry_count(built.links.as_ref().unwrap()), MAX_LINK_ENTRIES);
        workspace.ignore[0].1.push("dist/".to_owned());
        checkout_refusal(&workspace, ReasonCode::Limit);
    }

    #[test]
    fn nested_lockfile_boundary_blocks_descendants() {
        let mut workspace = Workspace::new();
        workspace.put("app/yarn.lock", "");
        pair_refusal(&workspace, ReasonCode::Boundary);
        assert_eq!(workspace.build().links.unwrap().boundaries, ["app"]);
    }

    #[test]
    fn nested_yarn_settings_boundary_blocks_descendants() {
        let mut workspace = Workspace::new();
        workspace.put("app/.yarnrc.yml", "nodeLinker: pnp\n");
        pair_refusal(&workspace, ReasonCode::Boundary);
    }

    #[test]
    fn next_plan_observes_nested_markers_that_are_not_captured() {
        let workspace = Workspace::new();
        app_is_linked(&workspace);
        let path = workspace.checkout.path().join("app/.yarnrc.yml");
        std::fs::write(&path, "npmAuthToken: unreported-sentinel\n").unwrap();
        pair_refusal(&workspace, ReasonCode::Boundary);
        assert!(
            !serde_json::to_string(&workspace.build().settings)
                .unwrap()
                .contains("unreported")
        );
        std::fs::remove_file(path).unwrap();
        app_is_linked(&workspace);
    }

    #[test]
    fn nested_workspaces_boundary_blocks_descendants() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("app/package.json", |app| {
            app["workspaces"] = serde_json::json!([]);
        });
        pair_refusal(&workspace, ReasonCode::Boundary);
    }

    fn nested_boundary(bytes: &str) -> Vec<String> {
        let mut workspace = Workspace::new();
        workspace.put("app/nested/package.json", bytes);
        let before = workspace.packages.members.clone();
        let links = workspace.build().links.unwrap();
        assert_eq!(workspace.packages.members, before);
        assert_eq!(links.declared["app"][NAME], MEMBER);
        links.boundaries
    }

    #[test]
    fn nested_nonmember_dependency_manifest_blocks_links() {
        for field in DEPENDENCIES {
            assert_eq!(
                nested_boundary(&format!(r#"{{"{field}":{{}}}}"#)),
                ["app/nested"]
            );
        }
    }

    #[test]
    fn nested_nonmember_peer_manifest_blocks_links() {
        assert_eq!(
            nested_boundary(r#"{"peerDependencies":{}}"#),
            ["app/nested"]
        );
    }

    #[test]
    fn nested_nonmember_unreadable_manifest_blocks_links() {
        assert_eq!(nested_boundary("{"), ["app/nested"]);
    }

    #[test]
    fn nested_symlink_manifest_is_unreadable() {
        let mut workspace = Workspace::new();
        let path = "app/nested/package.json";
        workspace.put(path, r#"{"type":"module"}"#);
        workspace.captured.remove(path);
        let absolute = workspace.checkout.path().join(path);
        std::fs::remove_file(&absolute).unwrap();
        symlink("../../package.json", absolute).unwrap();
        workspace.symlinks.push(path.to_owned());
        let links = workspace.build().links.unwrap();
        assert_eq!(links.boundaries, ["app/nested"]);
        assert_eq!(links.symlinks, [path]);
    }

    #[test]
    fn nested_dependency_free_manifest_is_passed_over() {
        assert!(nested_boundary(r#"{"type":"module"}"#).is_empty());
    }

    #[test]
    fn same_name_registry_entry_blocks_pair() {
        let mut workspace = Workspace::new();
        let lock = format!(
            "{}\n\"@acme/foo@npm:1.0.0\":\n  resolution: \"@acme/foo@npm:1.0.0\"\n",
            workspace.lock()
        );
        workspace.put("yarn.lock", &lock);
        let built = workspace.build();
        assert!(!built.links.as_ref().unwrap().single.contains_key(NAME));
        reason(&built, ReasonCode::OtherPackage, None, Some(NAME));
    }

    #[test]
    fn package_whose_name_differs_only_in_case_blocks_pair() {
        for (name, code) in [
            ("@acme/Foo", ReasonCode::OtherPackage),
            ("@types/Acme__foo", ReasonCode::TypesPackage),
        ] {
            let mut workspace = Workspace::new();
            let lock = format!(
                "{}\n\"{name}@npm:1.0.0\":\n  resolution: \"{name}@npm:1.0.0\"\n",
                workspace.lock()
            );
            workspace.put("yarn.lock", &lock);
            let built = workspace.build();
            assert!(!built.links.as_ref().unwrap().single.contains_key(NAME));
            reason(&built, code, None, Some(NAME));
        }
    }

    #[test]
    fn names_the_driver_rejects_are_left_out_of_the_table() {
        let rejected = ["#local", "@acme/node_modules", "Node_Modules", "x\u{feff}"];
        let mut workspace = Workspace::new();
        workspace.change_manifest("app/package.json", |app| {
            for name in rejected {
                app["dependencies"][name] = serde_json::json!("^1.0.0");
            }
        });
        workspace.put("packages/hash/package.json", r##"{"name":"#local"}"##);
        workspace.packages.members.push("packages/hash".to_owned());
        workspace.change_manifest("package.json", |root| {
            root["workspaces"] = serde_json::json!(["app", "packages/*"]);
        });
        let lock = format!(
            "{}\n\"#local@workspace:packages/hash\":\n  resolution: \"#local@workspace:packages/hash\"\n",
            workspace.lock()
        );
        workspace.put("yarn.lock", &lock);
        app_is_linked(&workspace);
        let links = workspace.build().links.unwrap();
        assert_eq!(links.mentions["app"], [NAME]);
        assert!(!links.single.contains_key("#local"));
    }

    #[test]
    fn same_name_alias_entry_blocks_pair() {
        ported_table_case("T18");
    }

    #[test]
    fn same_name_multiple_workspace_targets_block_pair() {
        let mut workspace = Workspace::new();
        let lock = format!(
            "{}\n\"@acme/foo@workspace:elsewhere\":\n  resolution: \"@acme/foo@workspace:elsewhere\"\n",
            workspace.lock()
        );
        workspace.put("yarn.lock", &lock);
        let built = workspace.build();
        assert!(!built.links.as_ref().unwrap().single.contains_key(NAME));
        reason(&built, ReasonCode::OtherPackage, None, Some(NAME));
    }

    #[test]
    fn renamed_member_lockfile_mismatch_blocks_pair() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("packages/foo/package.json", |member| {
            member["name"] = Value::String("@acme/renamed".to_owned());
        });
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        name_is_not_authorized(links, NAME);
        name_is_not_authorized(links, "@acme/renamed");
        assert_eq!(links.single["app"], "app");
        reason(&built, ReasonCode::MemberName, None, Some("@acme/renamed"));
    }

    #[test]
    fn reduce_dependency_redirect_has_no_pair() {
        // The importer's workspace descriptor is unchanged; only the additional key
        // reveals the plugin's redirected package.
        ported_table_case("T20");
    }

    #[test]
    fn after_all_installed_plugin_keeps_link_table() {
        let mut workspace = Workspace::new();
        workspace.settings(
            "plugins:\n  - path: .yarn/plugins/after-install.cjs\n    spec: after-install\n",
        );
        app_is_linked(&workspace);
    }

    #[test]
    fn manifest_lockfile_range_disagreement_blocks_pair() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("app/package.json", |app| {
            app["dependencies"][NAME] = Value::String("workspace:*".to_owned());
        });
        pair_refusal(&workspace, ReasonCode::RangeMismatch);
    }

    fn version_range(workspace: &mut Workspace, range: &str) {
        workspace.change_manifest("packages/foo/package.json", |member| {
            member["version"] = Value::String("1.2.3".to_owned());
        });
        workspace.change_manifest("app/package.json", |app| {
            app["dependencies"][NAME] = Value::String(range.to_owned());
        });
        let lock = workspace
            .lock()
            .replace("@acme/foo@workspace:^", &format!("@acme/foo@npm:{range}"))
            .replace("\"workspace:^\"", &format!("\"npm:{range}\""));
        workspace.put("yarn.lock", &lock);
    }

    #[test]
    fn supported_workspace_and_current_version_ranges_are_linked() {
        for range in ["1.2.3", "^1.2.3", "~1.2.3"] {
            let mut workspace = Workspace::new();
            version_range(&mut workspace, range);
            app_is_linked(&workspace);
        }
        for range in ["workspace:*", "workspace:^", "workspace:~"] {
            let mut workspace = Workspace::new();
            let lock = workspace.lock().replace("workspace:^", range);
            workspace.put("yarn.lock", &lock);
            workspace.change_manifest("app/package.json", |app| {
                app["dependencies"][NAME] = Value::String(range.to_owned());
            });
            workspace.settings("enableTransparentWorkspaces: false\n");
            app_is_linked(&workspace);
        }
    }

    #[test]
    fn unsupported_member_range_blocks_pair() {
        let mut workspace = Workspace::new();
        version_range(&mut workspace, ">=1.0.0");
        pair_refusal(&workspace, ReasonCode::Range);
    }

    #[test]
    fn transparent_workspaces_false_blocks_version_range() {
        let mut workspace = Workspace::new();
        version_range(&mut workspace, "^1.2.3");
        workspace.settings("enableTransparentWorkspaces: false\n");
        pair_refusal(&workspace, ReasonCode::Range);
    }

    #[test]
    fn conflicting_dependency_field_ranges_block_pair() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("app/package.json", |app| {
            app["devDependencies"] = serde_json::json!({(NAME): "workspace:*"});
        });
        pair_refusal(&workspace, ReasonCode::Conflict);
    }

    #[test]
    fn peer_only_name_blocks_pair_and_root_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.put(
            "app/package.json",
            r#"{"name":"app","peerDependencies":{"@acme/foo":"workspace:^"}}"#,
        );
        pair_refusal(&workspace, ReasonCode::NoDeclaration);
        let links = workspace.build().links.unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(links.mentions["app"], [NAME]);
    }

    #[test]
    fn global_resolution_blocks_pair() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("package.json", |root| {
            root["resolutions"] = serde_json::json!({(NAME): "workspace:^"});
        });
        pair_refusal(&workspace, ReasonCode::Resolution);
    }

    #[test]
    fn parent_specific_resolution_blocks_only_matching_importer() {
        let mut workspace = Workspace::new();
        workspace.change_manifest("package.json", |root| {
            root["resolutions"] = serde_json::json!({"app/@acme/foo": "workspace:^"});
        });
        pair_refusal(&workspace, ReasonCode::Resolution);
        workspace.change_manifest("package.json", |root| {
            root["resolutions"] = serde_json::json!({"outside@npm:^1/@acme/foo": "workspace:^"});
        });
        app_is_linked(&workspace);
        assert_eq!(workspace.build().links.unwrap().single[NAME], MEMBER);
    }

    fn fallback_workspace() -> Workspace {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.change_manifest("package.json", |root| {
            root["workspaces"] = serde_json::json!(["app", "other", "packages/*"]);
        });
        workspace.put("app/package.json", r#"{"name":"app","version":"1.0.0"}"#);
        workspace.put(
            "other/package.json",
            r#"{"name":"other","version":"2.0.0"}"#,
        );
        workspace.put("other/index.ts", "export {};\n");
        workspace.packages.members.push("other".to_owned());
        let lock = format!(
            "{}\n\"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n\n\"other@workspace:other\":\n  resolution: \"other@workspace:other\"\n",
            workspace.lock()
        );
        workspace.put("yarn.lock", &lock);
        workspace
    }

    fn set_resolution(workspace: &mut Workspace, selector: &str) {
        workspace.change_manifest("package.json", |root| {
            root["resolutions"] = serde_json::json!({(selector): "workspace:^"});
        });
    }

    #[test]
    fn parent_specific_resolution_denies_only_the_covered_root_fallback() {
        let mut workspace = fallback_workspace();
        let before = workspace.build();
        assert!(
            before
                .links
                .as_ref()
                .unwrap()
                .root_fallback_denied
                .is_empty()
        );
        set_resolution(&mut workspace, "app/@acme/foo");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.declared[""][NAME], MEMBER);
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(links.single["app"], "app");
        assert_eq!(
            links.root_fallback_denied,
            BTreeMap::from([("app".to_owned(), vec![NAME.to_owned()])])
        );
        assert!(!links.root_fallback_denied.contains_key("other"));
        assert!(links.mentions["app"].is_empty());
        assert!(links.mentions["other"].is_empty());
        assert_ne!(before.settings.table_sha256, built.settings.table_sha256);
        reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
        assert!(!built.settings.reasons.contains(&Reason::pair(
            ReasonCode::Resolution,
            "other",
            NAME,
        )));
    }

    #[test]
    fn qualified_parent_locator_denies_only_the_matching_importer_of_the_same_name() {
        let mut workspace = fallback_workspace();
        workspace.put("other/package.json", r#"{"name":"app","version":"2.0.0"}"#);
        let lock = workspace
            .lock()
            .replace("other@workspace:other", "app@workspace:other");
        workspace.put("yarn.lock", &lock);
        set_resolution(&mut workspace, "app@workspace:app/@acme/foo");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(
            links.root_fallback_denied,
            BTreeMap::from([("app".to_owned(), vec![NAME.to_owned()])])
        );
        assert!(links.mentions["app"].is_empty());
        assert!(links.mentions["other"].is_empty());
        reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
    }

    #[test]
    fn mismatching_qualified_parent_locators_keep_root_fallback() {
        for selector in [
            "app@workspace:elsewhere/@acme/foo",
            "app@npm:1.0.0/@acme/foo",
            "app@1.0.0/@acme/foo",
        ] {
            let mut workspace = fallback_workspace();
            set_resolution(&mut workspace, selector);
            let built = workspace.build();
            let links = built.links.as_ref().unwrap();
            assert_eq!(links.root_declared[NAME], MEMBER, "{selector}");
            assert_eq!(links.single["app"], "app", "{selector}");
            assert!(links.root_fallback_denied.is_empty(), "{selector}");
            assert!(!built.settings.reasons.contains(&Reason::pair(
                ReasonCode::Resolution,
                "app",
                NAME,
            )));
        }
    }

    #[test]
    fn undecidable_parent_qualifier_coverage_denies_root_fallback() {
        for selector in [
            "app@npm:^1.0.0/@acme/foo",
            "app@workspace:*/@acme/foo",
            "app@plugin:unknown/@acme/foo",
        ] {
            let mut workspace = fallback_workspace();
            set_resolution(&mut workspace, selector);
            let built = workspace.build();
            let links = built.links.as_ref().unwrap();
            assert_eq!(links.root_declared[NAME], MEMBER, "{selector}");
            assert_eq!(links.root_fallback_denied["app"], [NAME], "{selector}");
            assert!(!links.root_fallback_denied.contains_key("other"));
            reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
        }
    }

    #[test]
    fn missing_parent_locator_evidence_denies_qualified_root_fallback() {
        let mut workspace = fallback_workspace();
        let lock = workspace.lock().replace(
            "\n\"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n",
            "",
        );
        workspace.put("yarn.lock", &lock);
        set_resolution(&mut workspace, "app@workspace:elsewhere/@acme/foo");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(links.root_fallback_denied["app"], [NAME]);
        assert!(!links.root_fallback_denied.contains_key("other"));
        reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
    }

    #[test]
    fn disagreeing_parent_identity_evidence_cannot_authorize_root_fallback() {
        let mut workspace = fallback_workspace();
        workspace.change_manifest("app/package.json", |app| {
            app["name"] = Value::String("renamed".to_owned());
        });
        set_resolution(&mut workspace, "app@workspace:elsewhere/@acme/foo");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(links.root_fallback_denied["app"], [NAME]);
        assert!(!links.root_fallback_denied.contains_key("other"));
        reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
    }

    #[test]
    fn dependency_selector_qualifiers_use_the_root_declaration_range_for_fallback() {
        for (selector, denied) in [
            ("app/@acme/foo@workspace:^", true),
            ("app/@acme/foo@workspace:*", false),
            ("app/@acme/foo@npm:^1.0.0", false),
            ("app/@acme/foo@plugin:unknown", true),
        ] {
            let mut workspace = fallback_workspace();
            set_resolution(&mut workspace, selector);
            let links = workspace.build().links.unwrap();
            assert_eq!(links.root_declared[NAME], MEMBER, "{selector}");
            assert_eq!(
                links.root_fallback_denied.contains_key("app"),
                denied,
                "{selector}"
            );
            assert!(!links.root_fallback_denied.contains_key("other"));
        }
    }

    #[test]
    fn unparented_resolution_blocks_all_root_fallback_without_denials() {
        let mut workspace = fallback_workspace();
        set_resolution(&mut workspace, NAME);
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.single[NAME], MEMBER);
        assert_eq!(links.single["app"], "app");
        assert!(links.root_declared.is_empty());
        assert!(links.root_fallback_denied.is_empty());
        assert!(links.declared.is_empty());
        reason(&built, ReasonCode::Resolution, Some(""), Some(NAME));
    }

    fn declaring_fallback_importer() -> Workspace {
        let mut workspace = fallback_workspace();
        workspace.change_manifest("app/package.json", |app| {
            app["dependencies"] = serde_json::json!({(NAME): "workspace:^"});
        });
        let lock = workspace.lock().replace(
            "  resolution: \"app@workspace:app\"\n",
            "  resolution: \"app@workspace:app\"\n  dependencies:\n    \"@acme/foo\": \"workspace:^\"\n",
        );
        workspace.put("yarn.lock", &lock);
        workspace
    }

    #[test]
    fn covered_declaring_importer_loses_only_its_pair_not_a_fallback_denial() {
        let mut workspace = declaring_fallback_importer();
        app_is_linked(&workspace);
        set_resolution(&mut workspace, "app@workspace:app/@acme/foo@workspace:^");
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.declared[""][NAME], MEMBER);
        assert!(!links.declared.contains_key("app"));
        assert!(links.root_fallback_denied.is_empty());
        assert_eq!(links.mentions["app"], [NAME]);
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert_eq!(links.single["app"], "app");
        reason(&built, ReasonCode::Resolution, Some("app"), Some(NAME));
    }

    #[test]
    fn mismatching_qualified_resolution_keeps_a_declaring_importers_pair() {
        for selector in [
            "app@workspace:elsewhere/@acme/foo@workspace:^",
            "app@workspace:app/@acme/foo@workspace:*",
        ] {
            let mut workspace = declaring_fallback_importer();
            set_resolution(&mut workspace, selector);
            app_is_linked(&workspace);
            assert!(
                workspace
                    .build()
                    .links
                    .unwrap()
                    .root_fallback_denied
                    .is_empty()
            );
        }
    }

    #[test]
    fn mentioned_names_never_gain_root_fallback_denials() {
        for field in ["peerDependencies", "optionalDependencies"] {
            let mut workspace = fallback_workspace();
            workspace.change_manifest("app/package.json", |app| {
                app[field] = serde_json::json!({(NAME): "unsupported"});
            });
            set_resolution(&mut workspace, "app/@acme/foo");
            let links = workspace.build().links.unwrap();
            assert_eq!(links.root_declared[NAME], MEMBER);
            assert_eq!(links.mentions["app"], [NAME]);
            assert!(!links.declared.contains_key("app"));
            assert!(links.root_fallback_denied.is_empty());
        }
    }

    #[test]
    fn fallback_denials_are_sorted_distinct_and_counted_at_the_exact_table_limit() {
        let mut workspace = fallback_workspace();
        workspace.packages.members.push("packages/bar".to_owned());
        workspace.put("packages/bar/package.json", r#"{"name":"@acme/bar"}"#);
        workspace.put("packages/bar/index.ts", "export {};\n");
        workspace.change_manifest("package.json", |root| {
            root["devDependencies"]["@acme/bar"] = Value::String("workspace:^".to_owned());
            root["resolutions"] = serde_json::json!({
                "app/@acme/foo": "workspace:^",
                "app@workspace:app/@acme/foo": "workspace:^",
                "app/@acme/bar": "workspace:^",
            });
        });
        let lock = workspace.lock().replace(
            "    \"@acme/foo\": \"workspace:^\"\n",
            "    \"@acme/foo\": \"workspace:^\"\n    \"@acme/bar\": \"workspace:^\"\n",
        );
        workspace.put(
            "yarn.lock",
            &format!(
                "{lock}\n\"@acme/bar@workspace:^, @acme/bar@workspace:packages/bar\":\n  resolution: \"@acme/bar@workspace:packages/bar\"\n"
            ),
        );
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert_eq!(links.root_fallback_denied["app"], ["@acme/bar", NAME]);
        assert_eq!(links.root_fallback_denied.len(), 1);
        for (importer, names) in &links.root_fallback_denied {
            assert!(workspace.packages.members.contains(importer));
            assert!(
                names
                    .iter()
                    .all(|name| links.root_declared.contains_key(name))
            );
        }
        let count = entry_count(links);
        let mut without_denials = links.clone();
        without_denials.root_fallback_denied.clear();
        assert_eq!(count, entry_count(&without_denials) + 2);
        workspace.ignore = vec![(
            String::new(),
            vec!["out/".to_owned(); MAX_LINK_ENTRIES - count - 1],
        )];
        let links = workspace.build().links.unwrap();
        assert_eq!(entry_count(&links), MAX_LINK_ENTRIES);
        assert_eq!(links.root_fallback_denied["app"], ["@acme/bar", NAME]);
        workspace.ignore[0].1.push("out/".to_owned());
        checkout_refusal(&workspace, ReasonCode::Limit);
    }

    #[test]
    fn duplicate_captured_identity_blocks_member_import() {
        ported_table_case("T10");
    }

    #[test]
    fn duplicate_captured_identity_blocks_root_import() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.put("fixture/package.json", r#"{"name":"@acme/foo"}"#);
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert!(links.declared.is_empty());
        assert!(links.single.is_empty());
        assert!(links.root_declared.is_empty());
        reason(&built, ReasonCode::Nonunique, None, Some(NAME));
    }

    #[test]
    fn undeclared_name_without_root_declaration_has_no_pair() {
        let mut workspace = Workspace::new();
        workspace.put("app/package.json", r#"{"name":"app"}"#);
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        assert!(links.declared.is_empty());
        assert!(links.root_declared.is_empty());
        reason(&built, ReasonCode::RootDeclaration, None, Some(NAME));
    }

    #[test]
    fn another_member_declaration_does_not_enable_fallback() {
        let workspace = Workspace::new();
        let links = workspace.build().links.unwrap();
        assert_eq!(links.declared["app"][NAME], MEMBER);
        assert!(links.root_declared.is_empty());
        assert!(links.mentions[MEMBER].is_empty());
    }

    #[test]
    fn mentioned_nonqualifying_name_does_not_use_root_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.put(
            "app/package.json",
            r#"{"name":"app","optionalDependencies":{"@acme/foo":"^0.0.1"}}"#,
        );
        let links = workspace.build().links.unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert!(!links.declared.contains_key("app"));
        assert_eq!(links.mentions["app"], [NAME]);
    }

    #[test]
    fn nm_hoisting_limits_blocks_root_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.settings("nmHoistingLimits: none\n");
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn nm_self_references_blocks_root_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.settings("nmSelfReferences: true\n");
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn install_config_hoisting_limits_blocks_root_fallback() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.change_manifest("app/package.json", |app| {
            app["installConfig"] = serde_json::json!({"hoistingLimits": "none"});
        });
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn self_reference_requires_qualifying_root_fallback() {
        let mut workspace = Workspace::new();
        assert!(workspace.build().links.unwrap().root_declared.is_empty());
        workspace.root_declaration();
        let links = workspace.build().links.unwrap();
        assert_eq!(links.root_declared[NAME], MEMBER);
        assert!(links.mentions[MEMBER].is_empty());
        assert!(!links.declared.contains_key(MEMBER));
    }

    #[test]
    fn typescript_member_with_types_package_has_no_pair() {
        ported_table_case("T16");
    }

    #[test]
    fn member_types_alias_has_no_pair() {
        ported_table_case("T17");
    }

    #[test]
    fn nonmember_tsconfig_is_absent_from_table_configs() {
        let mut workspace = Workspace::new();
        workspace.put("scripts/tsconfig.json", r#"{"files":["check.ts"]}"#);
        workspace.packages.configs = vec!["app/tsconfig.json".to_owned()];
        let configs = workspace.packages.configs.clone();
        app_is_linked(&workspace);
        assert_eq!(workspace.packages.configs, configs);
    }

    #[test]
    fn settings_secret_not_reported() {
        let mut workspace = Workspace::new();
        let before = workspace_link_settings(&workspace.inputs());
        workspace.settings(
            "npmAuthToken: secret-sentinel\nnpmScopes:\n  private:\n    npmAuthToken: nested-secret\n",
        );
        let after = workspace_link_settings(&workspace.inputs());
        assert_eq!(before, after);
        assert!(!serde_json::to_string(&after).unwrap().contains("secret"));
        workspace.settings("npmAuthToken: secret-sentinel\npackageExtensions: *alias\n");
        let settings = workspace_link_settings(&workspace.inputs());
        let serialized = serde_json::to_string(&settings).unwrap();
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("alias"));
    }

    #[test]
    fn bounded_yarn_inputs_fail_without_panicking() {
        assert_eq!(MAX_LOCK_BYTES, 16 * 1024 * 1024);
        assert_eq!(MAX_MANIFEST_BYTES, 1024 * 1024);
        assert_eq!(MAX_MEMBER_BYTES, 16 * 1024 * 1024);
        let mut workspace = Workspace::new();
        workspace.put("yarn.lock", &" ".repeat(MAX_LOCK_BYTES + 1));
        checkout_refusal(&workspace, ReasonCode::LockfileUnreadable);
        let small = Workspace::new().lock();
        workspace.put("yarn.lock", &small);
        workspace.put(".yarnrc.yml", &" ".repeat(MAX_SETTINGS_BYTES + 1));
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
        workspace.settings("");
        workspace.put(
            "packages/foo/package.json",
            &" ".repeat(crate::skipped_config::CONFIG_INPUT_MAX_BYTES as usize + 1),
        );
        checkout_refusal(&workspace, ReasonCode::MemberManifestUnreadable);
        assert!(manifest(b"[[[").is_none());
        assert!(manifest(&[0xff]).is_none());
    }

    #[test]
    fn plan_time_reads_refuse_symlinks_directories_and_fifos() {
        let mut workspace = Workspace::new();
        let path = workspace.checkout.path().join(".yarnrc.yml");
        std::fs::remove_file(&path).unwrap();
        symlink("package.json", &path).unwrap();
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
        std::fs::remove_dir(&path).unwrap();
        use std::os::unix::ffi::OsStrExt;
        let fifo = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `fifo` is NUL-terminated and remains live for this call.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        checkout_refusal(&workspace, ReasonCode::YarnSettingsUnreadable);
        std::fs::remove_file(&path).unwrap();
        workspace.settings("");
        workspace.root_declaration();
        workspace.uncaptured_member("packages/doc", r#"{"name":"doc"}"#);
        let path = workspace.checkout.path().join("packages/doc/package.json");
        std::fs::remove_file(&path).unwrap();
        symlink("../../package.json", path).unwrap();
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn source_free_member_reads_share_the_total_budget() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        let mut bytes = r#"{"name":"doc","unused":""#.to_owned();
        bytes.push_str(&"x".repeat(MAX_MANIFEST_BYTES - bytes.len() - 2));
        bytes.push_str("\"}");
        assert_eq!(bytes.len(), MAX_MANIFEST_BYTES);
        for index in 0..16 {
            workspace.uncaptured_member(&format!("docs/{index}"), &bytes);
        }
        assert_eq!(workspace.build().links.unwrap().root_declared[NAME], MEMBER);
        workspace.uncaptured_member("docs/16", r#"{"name":"doc"}"#);
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn source_free_member_per_file_limit_does_not_disable_the_table() {
        let mut workspace = Workspace::new();
        workspace.root_declaration();
        workspace.uncaptured_member("packages/doc", &" ".repeat(MAX_MANIFEST_BYTES + 1));
        let built = workspace.build();
        assert!(built.links.as_ref().unwrap().root_declared.is_empty());
        assert_eq!(built.links.as_ref().unwrap().declared[""][NAME], MEMBER);
        reason(&built, ReasonCode::Hoisting, None, Some(NAME));
    }

    #[test]
    fn captured_manifest_keeps_captures_existing_size_bound() {
        let mut workspace = Workspace::new();
        let padding = " ".repeat(MAX_MANIFEST_BYTES);
        workspace.put(
            "packages/foo/package.json",
            &format!("{{\"name\":\"@acme/foo\"}}{padding}"),
        );
        app_is_linked(&workspace);
    }

    #[test]
    fn empty_and_missing_versions_keep_r8s_distinct_identities() {
        let mut workspace = Workspace::new();
        workspace.put(
            "fixture/package.json",
            r#"{"name":"@acme/foo","version":""}"#,
        );
        app_is_linked(&workspace);
        let links = workspace.build().links.unwrap();
        assert_eq!(links.single[NAME], MEMBER);
        assert_eq!(links.single["app"], "app");
        workspace.change_manifest("packages/foo/package.json", |member| {
            member["version"] = Value::String(String::new());
        });
        let built = workspace.build();
        let links = built.links.as_ref().unwrap();
        name_is_not_authorized(links, NAME);
        assert_eq!(links.single["app"], "app");
        reason(&built, ReasonCode::Nonunique, None, Some(NAME));
    }

    #[test]
    fn strict_lock_parser_accepts_generated_nested_fields_and_rejects_duplicates() {
        let workspace = Workspace::new();
        let lock = format!(
            "{}  peerDependencies:\n    peer: \"*\"\n  dependenciesMeta:\n    peer:\n      optional: true\n      built: false\n  peerDependenciesMeta:\n    peer:\n      optional: true\n  bin:\n    tool: bin/tool.js\n  conditions: os=linux & cpu=x64\n",
            workspace.lock()
        );
        assert!(parse_lock(lock.as_bytes()).is_ok());
        let duplicate = format!("{lock}  resolution: \"app@workspace:app\"\n");
        assert_eq!(
            parse_lock(duplicate.as_bytes()).err(),
            Some(ReasonCode::LockfileSyntax)
        );
        let duplicate =
            format!("{lock}\n\"app@workspace:app\":\n  resolution: \"app@workspace:app\"\n");
        assert_eq!(
            parse_lock(duplicate.as_bytes()).err(),
            Some(ReasonCode::LockfileSyntax)
        );
    }

    #[test]
    fn grouped_descriptors_share_one_long_resolution_without_allocation_amplification() {
        let mut workspace = Workspace::new();
        let keys: Vec<_> = (0..64)
            .map(|index| format!("external-{index}@npm:^1"))
            .collect();
        let resolution = format!("external@npm:{}", "x".repeat(4096));
        let lock = format!(
            "{}\n\"{}\":\n  resolution: \"{resolution}\"\n",
            workspace.lock(),
            keys.join(", "),
        );
        let parsed = parse_lock(lock.as_bytes()).unwrap();
        assert_eq!(parsed.entries.len(), 3);
        let shared = &parsed.entries[2].resolution;
        assert_eq!(shared, &resolution);
        for index in 0..64 {
            let entries = &parsed.names[&format!("external-{index}")];
            assert_eq!(entries, &BTreeSet::from([2]));
            assert!(std::ptr::eq(
                &parsed.entries[*entries.first().unwrap()].resolution,
                shared
            ));
        }
        let owned_resolution_bytes: usize = parsed
            .entries
            .iter()
            .map(|entry| entry.resolution.len())
            .sum();
        assert!(owned_resolution_bytes < lock.len());
        workspace.put("yarn.lock", &lock);
        app_is_linked(&workspace);
        assert_eq!(workspace.build().links.unwrap().single["app"], "app");
    }

    #[test]
    fn shared_settings_and_table_are_deterministic_and_keep_hint_line_order() {
        let mut workspace = Workspace::new();
        workspace.ignore = vec![
            ("packages/foo".to_owned(), vec!["dist/".to_owned()]),
            (String::new(), vec!["out/".to_owned(), "out/".to_owned()]),
        ];
        workspace.symlinks = vec!["z".to_owned(), "a".to_owned(), "z".to_owned()];
        workspace.not_captured = vec!["b.jsx".to_owned(), "a.jsx".to_owned()];
        let built = workspace.build();
        assert_eq!(built.settings, workspace_link_settings(&workspace.inputs()));
        let links = built.links.unwrap();
        assert_eq!(links.ignore[0].0, "");
        assert_eq!(links.ignore[0].1, ["out/", "out/"]);
        assert_eq!(links.symlinks, ["a", "z"]);
        assert_eq!(links.not_captured, ["a.jsx", "b.jsx"]);
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&links).unwrap()));
        assert_eq!(
            built.settings.table_sha256.as_deref(),
            Some(digest.as_str())
        );
    }

    #[test]
    fn frozen_schema_9_contract_input_is_accepted() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/producer/workspace-links/contract/tables.json"
        ))
        .unwrap();
        let mut workspace = Workspace::new();
        workspace.captured.clear();
        workspace.paths.clear();
        workspace.packages.members = vec!["packages/a".to_owned(), "packages/b".to_owned()];
        for (path, bytes) in fixture["files"].as_object().unwrap() {
            workspace.put(path, bytes.as_str().unwrap());
        }
        let built = workspace.build();
        assert_eq!(built.settings.lockfile_schema, Some(9));
        let links = built.links.unwrap();
        assert_eq!(links.declared["packages/a"]["@acme/b"], "packages/b");
        assert_eq!(links.declared[""]["@acme/b"], "packages/b");
        assert_eq!(links.root_declared["@acme/b"], "packages/b");
    }
}
