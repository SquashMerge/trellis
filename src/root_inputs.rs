//! The root's `pyproject.toml` and `setup.cfg` as Trellis reads them: the project name that
//! Pyrefly's evidence uses. The producer settings (indexing) and the comparison of external
//! names (#1982) both read it.
use anyhow::{Result, anyhow};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const CONFIG_UNRESOLVED: &str = "producer_config_unresolved";
pub(crate) const PYPROJECT: &str = "pyproject.toml";
pub(crate) const SETUP_CFG: &str = "setup.cfg";
pub(crate) const MAX_PYTHON_VALUE_BYTES: usize = 256;

/// One present root input with its retained bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootInput {
    pub path: String,
    pub bytes: Vec<u8>,
}

impl RootInput {
    pub fn sha256(&self) -> String {
        hex::encode(Sha256::digest(&self.bytes))
    }
}

pub(crate) fn unresolved(reason: impl std::fmt::Display) -> anyhow::Error {
    let reason: String = reason.to_string().chars().take(400).collect();
    anyhow!("{CONFIG_UNRESOLVED}: {reason}")
}

pub(crate) fn parse_toml(input: &RootInput) -> Result<toml::Table> {
    let path = &input.path;
    if input.bytes == crate::skipped_config::PLACEHOLDER {
        return Err(unresolved(format!(
            "{path} is over the config input cap and was not read"
        )));
    }
    let text = std::str::from_utf8(&input.bytes)
        .map_err(|_| unresolved(format!("{path} is not UTF-8")))?;
    toml::from_str(text).map_err(|_| unresolved(format!("{path} is not valid TOML")))
}

pub(crate) fn table<'a>(
    parent: &'a toml::Table,
    key: &str,
    path: &str,
) -> Result<Option<&'a toml::Table>> {
    match parent.get(key) {
        None => Ok(None),
        Some(toml::Value::Table(table)) => Ok(Some(table)),
        Some(_) => Err(unresolved(format!("{path}: {key} is not a table"))),
    }
}

/// A Python project name by the core metadata rule (PEP 508): ASCII letters, digits, `.`, `_`
/// and `-`, starting and ending with a letter or digit, at most 256 bytes.
pub fn valid_python_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let edge = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    name.len() <= MAX_PYTHON_VALUE_BYTES
        && edge(bytes.first())
        && edge(bytes.last())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// `key` of the root `pyproject.toml` as Pyrefly infers it: `[project]`'s, else
/// `[tool.poetry]`'s when `[project]` has no such key, with the section it came from. Where
/// Pyrefly silently drops a value that is not a string, this refuses it.
pub(crate) fn pyproject_value(
    manifest: &toml::Table,
    key: &str,
    valid: fn(&str) -> bool,
    what: &str,
) -> Result<Option<(String, &'static str)>> {
    for (label, path) in [
        ("[project]", &["project"][..]),
        ("[tool.poetry]", &["tool", "poetry"][..]),
    ] {
        let mut section = Some(manifest);
        for part in path {
            section = match section {
                Some(parent) => table(parent, part, PYPROJECT)?,
                None => None,
            };
        }
        match section.and_then(|section| section.get(key)) {
            None => {}
            Some(toml::Value::String(value)) if valid(value) => {
                return Ok(Some((value.clone(), label)));
            }
            Some(toml::Value::String(value)) => {
                return Err(unresolved(format!(
                    "{PYPROJECT}: {label} {key} {:?} is not {what}",
                    value.chars().take(64).collect::<String>()
                )));
            }
            Some(_) => {
                return Err(unresolved(format!(
                    "{PYPROJECT}: {label} {key} is not a string"
                )));
            }
        }
    }
    Ok(None)
}

/// The `[metadata]` keys of a `setup.cfg` as setuptools' `configparser` reads them: `=` or `:`
/// delimits a key, keys are lower-cased, full-line `#` and `;` comments are skipped, and a
/// line indented deeper than its key continues the value. A line that is neither, a key
/// before any section, and (as `configparser`'s strict mode refuses them) a repeated section
/// or `[metadata]` key are the typed refusal.
pub(crate) fn setup_cfg_metadata(input: &RootInput) -> Result<BTreeMap<String, String>> {
    if input.bytes == crate::skipped_config::PLACEHOLDER {
        return Err(unresolved(format!(
            "{SETUP_CFG} is over the config input cap and was not read"
        )));
    }
    let text = std::str::from_utf8(&input.bytes)
        .map_err(|_| unresolved(format!("{SETUP_CFG} is not UTF-8")))?;
    let mut sections = BTreeSet::new();
    let mut section: Option<&str> = None;
    let mut metadata: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    // The key a deeper-indented line continues, with its line's indent: a `[metadata]` key
    // (`Some`), or a key of another section, whose value is skipped (`None`).
    let mut open: Option<(Option<String>, usize)> = None;
    for (number, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let indent = line.len() - line.trim_start().len();
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.is_empty() {
            if let Some((Some(key), _)) = &open {
                metadata.entry(key.clone()).or_default().push("");
            }
            continue;
        }
        if let Some((key, key_indent)) = &open
            && indent > *key_indent
        {
            if let Some(key) = key {
                metadata.entry(key.clone()).or_default().push(trimmed);
            }
            continue;
        }
        open = None;
        if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            if !sections.insert(name) {
                return Err(unresolved(format!(
                    "{SETUP_CFG}: [{}] appears twice",
                    name.chars().take(64).collect::<String>()
                )));
            }
            section = Some(name);
            continue;
        }
        let Some(at) = trimmed.find(['=', ':']) else {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} is not a section, key or comment",
                number + 1
            )));
        };
        let key = trimmed[..at].trim().to_lowercase();
        let Some(section) = section else {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} is a key before any section",
                number + 1
            )));
        };
        if key.is_empty() {
            return Err(unresolved(format!(
                "{SETUP_CFG}: line {} has an empty key",
                number + 1
            )));
        }
        if section != "metadata" {
            open = Some((None, indent));
            continue;
        }
        if metadata.contains_key(&key) {
            return Err(unresolved(format!(
                "{SETUP_CFG}: [metadata] {} appears twice",
                key.chars().take(64).collect::<String>()
            )));
        }
        metadata.insert(key.clone(), vec![trimmed[at + 1..].trim()]);
        open = Some((Some(key), indent));
    }
    Ok(metadata
        .into_iter()
        .map(|(key, lines)| (key, lines.join("\n").trim().to_owned()))
        .collect())
}

/// `key` of `setup.cfg`'s `[metadata]`, when it is a literal value. A setuptools `attr:` or
/// `file:` directive is not evaluated, so it sets nothing; a literal that is not `what` is the
/// typed refusal.
pub(crate) fn setup_cfg_value(
    metadata: &BTreeMap<String, String>,
    key: &str,
    valid: fn(&str) -> bool,
    what: &str,
) -> Result<Option<String>> {
    match metadata.get(key) {
        None => Ok(None),
        Some(value) if value.starts_with("attr:") || value.starts_with("file:") => Ok(None),
        Some(value) if valid(value) => Ok(Some(value.clone())),
        Some(value) => Err(unresolved(format!(
            "{SETUP_CFG}: [metadata] {key} {:?} is not {what}",
            value.chars().take(64).collect::<String>()
        ))),
    }
}

/// The project name that Pyrefly's evidence uses by default, from the bytes of the root's
/// `pyproject.toml` and `setup.cfg`. An error when the file that decides it can't be read.
pub(crate) fn python_project_name(
    pyproject: Option<&[u8]>,
    setup_cfg: Option<&[u8]>,
) -> Result<Option<String>> {
    let (key, what) = ("name", "a Python project name");
    let input = |path: &str, bytes: &[u8]| RootInput {
        path: path.to_owned(),
        bytes: bytes.to_vec(),
    };
    if let Some(bytes) = pyproject {
        let manifest = parse_toml(&input(PYPROJECT, bytes))?;
        if let Some((name, _)) = pyproject_value(&manifest, key, valid_python_name, what)? {
            return Ok(Some(name));
        }
    }
    let Some(bytes) = setup_cfg else {
        return Ok(None);
    };
    let metadata = setup_cfg_metadata(&input(SETUP_CFG, bytes))?;
    setup_cfg_value(&metadata, key, valid_python_name, what)
}
