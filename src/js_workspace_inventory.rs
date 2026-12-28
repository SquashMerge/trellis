//! Captured JavaScript workspace declarations and member directories.
//! Parsing and enumeration are bounded and read only borrowed inputs. Member contents are
//! left to the caller: name lookup can stop on an unreadable manifest, while a producer
//! inventory can retain that directory as an ownership boundary.

use crate::references::work::{Work, owner_step};
use anyhow::{Result, ensure};
use serde_json::Value;

/// The most workspace patterns read from one source set.
pub(crate) const MAX_PATTERNS: usize = 256;
/// The longest workspace pattern read.
const MAX_PATTERN_BYTES: usize = 512;
pub(crate) const PNPM_WORKSPACE: &str = "pnpm-workspace.yaml";
const ROOT_MANIFEST: &str = "package.json";

/// One captured input, independent of the caller's manifest or retained-input representation.
#[derive(Clone, Copy)]
pub(crate) struct Manifest<'a> {
    pub path: &'a str,
    pub bytes: Option<&'a [u8]>,
}

pub(crate) enum Declaration<'a> {
    Unreadable,
    Members(Inventory<'a>),
}

/// A matched captured manifest. Its contents have not been parsed.
pub(crate) struct Member<'a> {
    pub dir: &'a str,
    pub bytes: Option<&'a [u8]>,
}

/// A lazy inventory so the caller can consume a member before any later input is charged.
pub(crate) struct Inventory<'a> {
    manifests: std::slice::Iter<'a, Manifest<'a>>,
    include: globset::GlobSet,
    exclude: globset::GlobSet,
    patterns: usize,
}

impl<'a> Inventory<'a> {
    pub(crate) fn next(
        &mut self,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Member<'a>>> {
        for manifest in self.manifests.by_ref() {
            owner_step(work, check)?;
            let Some(dir) = manifest.path.strip_suffix("/package.json") else {
                continue;
            };
            if dir.split('/').any(|part| part == "node_modules") {
                continue;
            }
            charge(work, check, dir.len().saturating_mul(self.patterns.max(1)))?;
            if !self.include.is_match(dir) || self.exclude.is_match(dir) {
                continue;
            }
            return Ok(Some(Member {
                dir,
                bytes: manifest.bytes,
            }));
        }
        Ok(None)
    }
}

/// Read the declaration and prepare its member inventory, or `None` when no workspace is
/// declared. A malformed root `package.json` declares nothing, as for npm labels (#773).
pub(crate) fn members<'a>(
    manifests: &'a [Manifest<'a>],
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Option<Declaration<'a>>> {
    let find = |path: &str| {
        manifests
            .iter()
            .find(|manifest| manifest.path == path)
            .and_then(|manifest| manifest.bytes)
    };
    let mut patterns = Vec::new();
    let mut declared = false;
    if let Some(bytes) = find(ROOT_MANIFEST) {
        charge(work, check, bytes.len())?;
        // A root package.json that is not JSON declares nothing here, as for npm labels.
        if let Ok(Value::Object(root)) = serde_json::from_slice::<Value>(bytes) {
            match root.get("workspaces") {
                None => {}
                Some(value) => {
                    declared = true;
                    let list = match value {
                        Value::Object(object) => object.get("packages"),
                        other => Some(other),
                    };
                    match list.and_then(strings) {
                        Some(list) => patterns.extend(list),
                        None => return Ok(Some(Declaration::Unreadable)),
                    }
                }
            }
        }
    }
    if let Some(bytes) = find(PNPM_WORKSPACE) {
        charge(work, check, bytes.len())?;
        declared = true;
        let parsed = std::str::from_utf8(bytes)
            .ok()
            .filter(|_| bytes != crate::skipped_config::PLACEHOLDER)
            .and_then(|text| pnpm_packages(text).ok());
        match parsed {
            Some(list) => patterns.extend(list.unwrap_or_default()),
            None => return Ok(Some(Declaration::Unreadable)),
        }
    }
    if !declared {
        return Ok(None);
    }
    if patterns.len() > MAX_PATTERNS || patterns.iter().any(|p| p.len() > MAX_PATTERN_BYTES) {
        return Ok(Some(Declaration::Unreadable));
    }
    let mut include = globset::GlobSetBuilder::new();
    let mut exclude = globset::GlobSetBuilder::new();
    for pattern in &patterns {
        owner_step(work, check)?;
        let (set, pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (&mut exclude, rest),
            None => (&mut include, pattern.as_str()),
        };
        // Absolute or traversing patterns name no captured member.
        let Some(pattern) = member_pattern(pattern) else {
            continue;
        };
        let Ok(glob) = globset::GlobBuilder::new(&pattern)
            .literal_separator(true)
            .build()
        else {
            return Ok(Some(Declaration::Unreadable));
        };
        set.add(glob);
    }
    let (Ok(include), Ok(exclude)) = (include.build(), exclude.build()) else {
        return Ok(Some(Declaration::Unreadable));
    };
    Ok(Some(Declaration::Members(Inventory {
        manifests: manifests.iter(),
        include,
        exclude,
        patterns: patterns.len(),
    })))
}

pub(crate) fn charge(
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
    amount: usize,
) -> Result<()> {
    ensure!(
        work.charge(amount),
        "bounded_work: reference workspace parsing"
    );
    check()
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// `pattern` as a root-relative directory glob: `./` and a trailing `/` dropped; `None` when
/// it is absolute or traverses.
fn member_pattern(pattern: &str) -> Option<String> {
    let trimmed = pattern.trim_start_matches("./").trim_end_matches('/');
    let outside = trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed
            .split('/')
            .any(|part| matches!(part, ".." | "." | ""));
    (!outside).then(|| trimmed.to_owned())
}

/// The `packages` list of a `pnpm-workspace.yaml`, read with a bounded YAML subset: top-level
/// `key:` mappings, a `packages` block sequence (at or below the key's indent) or one-line
/// flow sequence of plain, single- or double-quoted scalars, and `#` comments. Other top-level
/// keys and their indented bodies are skipped. Anything else, including tabs, anchors,
/// aliases, tags, a second document or a duplicate `packages`, is unreadable (`Err`).
/// `Ok(None)` when there is no `packages` key.
pub(crate) fn pnpm_packages(text: &str) -> std::result::Result<Option<Vec<String>>, ()> {
    #[derive(PartialEq)]
    enum State {
        Top,
        Skip,
        Packages,
    }
    let mut state = State::Top;
    let mut packages: Option<Vec<String>> = None;
    let mut started = false;
    for raw in text.lines() {
        let line = strip_comment(raw.strip_suffix('\r').unwrap_or(raw))?;
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if line[indent..].starts_with('\t') || line[..indent].contains('\t') {
            return Err(());
        }
        let content = line[indent..].trim_end();
        if indent == 0 && (content == "---" || content == "...") {
            if started || content == "..." {
                return Err(());
            }
            started = true;
            continue;
        }
        started = true;
        let item = content
            .strip_prefix("- ")
            .or((content == "-").then_some(""));
        if state == State::Packages && item.is_some() {
            let value = scalar(item.unwrap_or_default().trim())?;
            let list = packages.as_mut().ok_or(())?;
            list.push(value);
            if list.len() > MAX_PATTERNS {
                return Err(());
            }
            continue;
        }
        if indent > 0 || item.is_some() {
            if state == State::Skip {
                continue;
            }
            return Err(());
        }
        let (key, value) = mapping(content)?;
        if key != "packages" {
            state = State::Skip;
            continue;
        }
        if packages.is_some() {
            return Err(());
        }
        if value.is_empty() {
            packages = Some(Vec::new());
            state = State::Packages;
        } else {
            packages = Some(flow(value)?);
            state = State::Top;
        }
    }
    Ok(packages)
}

/// `line` without a `#` comment that starts it or follows whitespace, outside quotes.
fn strip_comment(line: &str) -> std::result::Result<&str, ()> {
    let bytes = line.as_bytes();
    let mut quote = None;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        match quote {
            Some(b'\'') if byte == b'\'' => {
                if bytes.get(at + 1) == Some(&b'\'') {
                    at += 1;
                } else {
                    quote = None;
                }
            }
            Some(b'"') if byte == b'\\' => at += 1,
            Some(b'"') if byte == b'"' => quote = None,
            Some(_) => {}
            None if byte == b'\'' || byte == b'"' => quote = Some(byte),
            None if byte == b'#' && (at == 0 || bytes[at - 1] == b' ') => {
                return Ok(&line[..at]);
            }
            None => {}
        }
        at += 1;
    }
    Ok(line)
}

/// A top-level `key: value` or `key:` line, with a plain or quoted key.
fn mapping(content: &str) -> std::result::Result<(String, &str), ()> {
    let (key, rest) = if content.starts_with(['\'', '"']) {
        let end = closing(content)?;
        (scalar(&content[..=end])?, &content[end + 1..])
    } else {
        let colon = content.find(':').ok_or(())?;
        let key = &content[..colon];
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return Err(());
        }
        (key.to_owned(), &content[colon..])
    };
    let rest = rest.strip_prefix(':').ok_or(())?;
    if !rest.is_empty() && !rest.starts_with(' ') {
        return Err(());
    }
    Ok((key, rest.trim()))
}

/// The offset of the quote that closes the quoted scalar starting `text`.
fn closing(text: &str) -> std::result::Result<usize, ()> {
    let bytes = text.as_bytes();
    let quote = bytes[0];
    let mut at = 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if quote == b'"' => at += 1,
            b'\'' if quote == b'\'' && bytes.get(at + 1) == Some(&b'\'') => at += 1,
            byte if byte == quote => return Ok(at),
            _ => {}
        }
        at += 1;
    }
    Err(())
}

/// One scalar: single-quoted (`''` escapes a quote), double-quoted (`\\` and `\"` only) or
/// plain. Plain scalars may not start with a YAML indicator or hold `: `.
fn scalar(text: &str) -> std::result::Result<String, ()> {
    match text.as_bytes().first() {
        None => Err(()),
        Some(b'\'') => {
            let end = closing(text)?;
            if end + 1 != text.len() {
                return Err(());
            }
            Ok(text[1..end].replace("''", "'"))
        }
        Some(b'"') => {
            let end = closing(text)?;
            if end + 1 != text.len() {
                return Err(());
            }
            let mut out = String::new();
            let mut chars = text[1..end].chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some(escaped @ ('\\' | '"')) => out.push(escaped),
                        _ => return Err(()),
                    }
                } else {
                    out.push(ch);
                }
            }
            Ok(out)
        }
        Some(first)
            if b"&*!|>%@`[]{},?-:#".contains(first)
                || text.contains(": ")
                || text.ends_with(':') =>
        {
            Err(())
        }
        Some(_) => Ok(text.to_owned()),
    }
}

/// A one-line flow sequence `[a, 'b', "c"]`.
fn flow(value: &str) -> std::result::Result<Vec<String>, ()> {
    let inner = value
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or(())?;
    let mut items = Vec::new();
    let mut rest = inner.trim();
    while !rest.is_empty() {
        let end = if rest.starts_with(['\'', '"']) {
            closing(rest)? + 1
        } else {
            rest.find(',').unwrap_or(rest.len())
        };
        let item = rest[..end].trim();
        if item.contains(['[', ']', '{', '}']) {
            return Err(());
        }
        items.push(scalar(item)?);
        if items.len() > MAX_PATTERNS {
            return Err(());
        }
        rest = rest[end..].trim_start();
        match rest.strip_prefix(',') {
            Some(after) => {
                rest = after.trim_start();
                if rest.is_empty() {
                    break;
                }
            }
            None if rest.is_empty() => {}
            None => return Err(()),
        }
    }
    Ok(items)
}
