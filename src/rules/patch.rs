//! #1376 part 2: the git-format unified diff a rules check of a proposed change takes, parsed
//! and applied strictly.
//!
//! The patch is untrusted caller input (T00). Every bound is checked while it is parsed, and a
//! refusal is `invalid_request` naming the patch line, the file section or the hunk by number.
//! No message echoes the patch's text. Application needs no disk: each hunk applies at its
//! stated line, with exact context and removed lines, to bytes Trellis already holds. There is
//! no fuzz and no offset search, so a hunk that does not match is `patch_conflict`.
use anyhow::{Result, ensure};

/// The most file sections one patch may hold.
pub(crate) const PATCH_FILES: usize = 64;
/// The most hunks one patch may hold, over all of its sections.
pub(crate) const PATCH_HUNKS: usize = 2048;
/// The most bytes the proposed files may hold together, once the patch is applied.
pub(crate) const PROPOSED_BYTES: usize = 8 * 1024 * 1024;
/// The most bytes a patch may have on the MCP tool, which the 16 KiB request line bounds too.
pub const MCP_PATCH_BYTES: usize = 16_384;
/// The most bytes a patch may have from the CLI, well inside the daemon's 1 MiB frame.
pub const CLI_PATCH_BYTES: usize = 512 * 1024;
/// The marker git writes after a line that has no final newline.
const NO_NEWLINE: &str = "\\ No newline at end of file";
/// A path is at most this many bytes, as a `Path` everywhere else is.
const PATH_BYTES: usize = 4096;

/// What one path of a proposal does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileChange {
    Added,
    Modified,
    Deleted,
}

impl FileChange {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        }
    }
}

/// A parsed patch: its sections in order, and the SHA-256 of its text, which keys the
/// proposal it describes.
#[derive(Debug)]
pub(crate) struct Patch {
    pub(crate) digest: String,
    pub(crate) files: Vec<FilePatch>,
}

/// One `diff --git` section. A rename is a delete of `old` plus an add of `new` whose bytes
/// are `old`'s with the hunks applied, as the diff compares paths and detects no renames.
#[derive(Debug)]
pub(crate) struct FilePatch {
    /// The section's ordinal in the patch, from 1, for messages.
    pub(crate) section: usize,
    /// The path whose pinned bytes the hunks apply to; `None` for an added file.
    pub(crate) old: Option<String>,
    /// The path the result is proposed at; `None` for a deleted file.
    pub(crate) new: Option<String>,
    hunks: Vec<Hunk>,
}

#[derive(Debug)]
struct Hunk {
    old_start: usize,
    old_count: usize,
    lines: Vec<HunkLine>,
}

#[derive(Debug)]
struct HunkLine {
    kind: LineKind,
    text: String,
    /// The line ends in a newline; false after `\ No newline at end of file`.
    newline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineKind {
    Context,
    Removed,
    Added,
}

/// One path a proposal changes, and the section that changes it.
pub(crate) struct PathChange<'a> {
    pub(crate) path: &'a str,
    pub(crate) change: FileChange,
    pub(crate) patch: &'a FilePatch,
}

impl Patch {
    /// Every path the patch changes, in section order: a rename is its deletion, then its
    /// addition.
    pub(crate) fn changes(&self) -> Vec<PathChange<'_>> {
        let mut changes = Vec::new();
        for patch in &self.files {
            match (&patch.old, &patch.new) {
                (Some(old), Some(new)) if old == new => changes.push(PathChange {
                    path: old,
                    change: FileChange::Modified,
                    patch,
                }),
                (old, new) => {
                    if let Some(old) = old {
                        changes.push(PathChange {
                            path: old,
                            change: FileChange::Deleted,
                            patch,
                        });
                    }
                    if let Some(new) = new {
                        changes.push(PathChange {
                            path: new,
                            change: FileChange::Added,
                            patch,
                        });
                    }
                }
            }
        }
        changes
    }
}

impl FilePatch {
    /// The bytes this section proposes at `new`, from `base`, the pinned bytes of `old`
    /// (`None` for an added file). A hunk that does not apply exactly is `patch_conflict`; a
    /// deleted file's hunks must remove every line of it.
    pub(crate) fn apply(&self, base: Option<&str>) -> Result<String> {
        let section = self.section;
        match (&self.old, base) {
            (None, Some(_)) => anyhow::bail!(
                "patch_conflict: file section {section} adds a path that is at the pinned revision"
            ),
            (Some(_), None) => anyhow::bail!(
                "patch_conflict: file section {section} changes a path that is not at the pinned revision"
            ),
            _ => {}
        }
        let lines = split_lines(base.unwrap_or(""));
        let conflict = |hunk: usize| {
            anyhow::anyhow!(
                "patch_conflict: file section {section}, hunk {hunk} does not apply at the pinned revision"
            )
        };
        let mut out = String::with_capacity(base.map_or(0, str::len));
        let mut at = 0usize;
        for (index, hunk) in self.hunks.iter().enumerate() {
            let number = index + 1;
            let start = start_index(hunk.old_start, hunk.old_count);
            if start < at || start > lines.len() {
                return Err(conflict(number));
            }
            for (text, newline) in &lines[at..start] {
                push_line(&mut out, text, *newline);
            }
            at = start;
            for line in &hunk.lines {
                match line.kind {
                    LineKind::Context | LineKind::Removed => {
                        let Some((text, newline)) = lines.get(at) else {
                            return Err(conflict(number));
                        };
                        if *text != line.text || *newline != line.newline {
                            return Err(conflict(number));
                        }
                        if line.kind == LineKind::Context {
                            push_line(&mut out, text, *newline);
                        }
                        at += 1;
                    }
                    LineKind::Added => push_line(&mut out, &line.text, line.newline),
                }
            }
        }
        for (text, newline) in &lines[at..] {
            push_line(&mut out, text, *newline);
        }
        if self.new.is_none() && !out.is_empty() {
            return Err(conflict(self.hunks.len().max(1)));
        }
        Ok(out)
    }
}

/// The index of the first base line a hunk at `-start,count` reads: `-N,0` inserts after
/// line N, and any other hunk starts at line N.
fn start_index(start: usize, count: usize) -> usize {
    if count == 0 { start } else { start - 1 }
}

fn push_line(out: &mut String, text: &str, newline: bool) {
    out.push_str(text);
    if newline {
        out.push('\n');
    }
}

/// A text's lines without their newlines, each with whether it had one.
fn split_lines(text: &str) -> Vec<(&str, bool)> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(end) => {
                lines.push((&rest[..end], true));
                rest = &rest[end + 1..];
            }
            None => {
                lines.push((rest, false));
                rest = "";
            }
        }
    }
    lines
}

/// A refusal of the patch at line `line` (from 1). The reason is server text.
fn refuse(line: usize, reason: &str) -> anyhow::Error {
    anyhow::anyhow!("invalid_request: patch line {line}: {reason}")
}

/// The base64 length of a patch of [`CLI_PATCH_BYTES`]: the CLI sends its patch as base64, so
/// JSON escaping cannot carry a patch it accepts past the daemon's 1 MiB frame.
const CLI_PATCH_BASE64: usize = CLI_PATCH_BYTES.div_ceil(3) * 4;

/// A diff call's patch: the MCP tool's `patch` text, or the CLI's `patchBase64`, decoded under
/// the CLI's bound and as UTF-8.
pub(crate) fn patch_argument(arguments: &serde_json::Value) -> Result<std::borrow::Cow<'_, str>> {
    use base64::Engine;
    if let Some(text) = arguments.get("patch").and_then(serde_json::Value::as_str) {
        return Ok(std::borrow::Cow::Borrowed(text));
    }
    let encoded = arguments
        .get("patchBase64")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("invalid_request: patch"))?;
    ensure!(
        encoded.len() <= CLI_PATCH_BASE64,
        "invalid_request: patch: larger than {CLI_PATCH_BYTES} bytes"
    );
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| anyhow::anyhow!("invalid_request: patch: invalid base64"))?;
    ensure!(
        bytes.len() <= CLI_PATCH_BYTES,
        "invalid_request: patch: larger than {CLI_PATCH_BYTES} bytes"
    );
    String::from_utf8(bytes)
        .map(std::borrow::Cow::Owned)
        .map_err(|_| anyhow::anyhow!("invalid_request: patch: not UTF-8"))
}

/// Parses `text` as a git-format unified diff of at most `max_bytes` bytes, with at most
/// [`PATCH_FILES`] file sections and [`PATCH_HUNKS`] hunks.
pub(crate) fn parse_patch(text: &str, max_bytes: usize) -> Result<Patch> {
    ensure!(
        text.len() <= max_bytes,
        "invalid_request: patch: larger than {max_bytes} bytes"
    );
    let digest = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(text.as_bytes()))
    };
    let lines: Vec<&str> = text
        .split_inclusive('\n')
        .map(|line| line.strip_suffix('\n').unwrap_or(line))
        .collect();
    let mut files: Vec<FilePatch> = Vec::new();
    let mut touched = std::collections::BTreeSet::new();
    let mut hunks = 0usize;
    let mut i = 0usize;
    ensure!(!lines.is_empty(), "invalid_request: patch: empty");
    while i < lines.len() {
        let number = i + 1;
        let header = lines[i]
            .strip_prefix("diff --git ")
            .ok_or_else(|| refuse(number, "expected a `diff --git` line"))?;
        ensure!(
            files.len() < PATCH_FILES,
            "invalid_request: patch: more than {PATCH_FILES} file sections"
        );
        let section = files.len() + 1;
        let git_paths = git_header_paths(header);
        i += 1;
        let mut new_file = false;
        let mut deleted = false;
        let mut mode = false;
        let mut rename_from = None;
        let mut rename_to = None;
        // Extended headers.
        while i < lines.len() && !lines[i].starts_with("--- ") && !lines[i].starts_with("@@") {
            let line = lines[i];
            let number = i + 1;
            if line.starts_with("diff --git ") {
                break;
            } else if line.starts_with("old mode ") || line.starts_with("new mode ") {
                mode = true;
            } else if line.starts_with("new file mode ") {
                new_file = true;
            } else if line.starts_with("deleted file mode ") {
                deleted = true;
            } else if line.starts_with("index ")
                || line.starts_with("similarity index ")
                || line.starts_with("dissimilarity index ")
            {
            } else if let Some(path) = line.strip_prefix("rename from ") {
                rename_from =
                    Some(decode_path(path).ok_or_else(|| refuse(number, "invalid path"))?);
            } else if let Some(path) = line.strip_prefix("rename to ") {
                rename_to = Some(decode_path(path).ok_or_else(|| refuse(number, "invalid path"))?);
            } else if line.starts_with("copy from ") || line.starts_with("copy to ") {
                return Err(refuse(number, "copies are not supported"));
            } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
                return Err(refuse(number, "binary patches are not supported"));
            } else {
                return Err(refuse(number, "unexpected header line"));
            }
            i += 1;
        }
        // The `---`/`+++` pair, when the section has hunks.
        let mut sides = None;
        if i < lines.len() && lines[i].starts_with("--- ") {
            let number = i + 1;
            let old =
                side_path(&lines[i][4..], "a/").ok_or_else(|| refuse(number, "invalid path"))?;
            i += 1;
            let plus = lines
                .get(i)
                .and_then(|line| line.strip_prefix("+++ "))
                .ok_or_else(|| refuse(i + 1, "expected a `+++` line"))?;
            let new = side_path(plus, "b/").ok_or_else(|| refuse(i + 1, "invalid path"))?;
            i += 1;
            sides = Some((old, new));
        }
        // Hunks.
        let mut parsed = Vec::new();
        // Lines added minus lines removed by this section's earlier hunks: where each hunk's
        // new side must start, given where its old side does.
        let mut delta: i64 = 0;
        while i < lines.len() && lines[i].starts_with("@@") {
            let number = i + 1;
            ensure!(
                sides.is_some(),
                refuse(number, "a hunk needs `---` and `+++` lines")
            );
            hunks += 1;
            ensure!(
                hunks <= PATCH_HUNKS,
                "invalid_request: patch: more than {PATCH_HUNKS} hunks"
            );
            let (old_start, old_count, new_start, new_count) =
                hunk_header(lines[i]).ok_or_else(|| refuse(number, "invalid hunk header"))?;
            ensure!(
                (old_count == 0 || old_start > 0) && (new_count == 0 || new_start > 0),
                refuse(number, "invalid hunk header")
            );
            i += 1;
            let (mut old_seen, mut new_seen) = (0usize, 0usize);
            let mut body: Vec<HunkLine> = Vec::new();
            while old_seen < old_count || new_seen < new_count {
                let Some(&line) = lines.get(i) else {
                    return Err(refuse(i, "hunk ends before its line counts"));
                };
                let (kind, text) = match line.as_bytes().first() {
                    Some(b' ') => (LineKind::Context, &line[1..]),
                    // An empty line is an empty context line, as `git apply` reads one whose
                    // trailing space was stripped.
                    None => (LineKind::Context, ""),
                    Some(b'-') => (LineKind::Removed, &line[1..]),
                    Some(b'+') => (LineKind::Added, &line[1..]),
                    _ => return Err(refuse(i + 1, "hunk line counts disagree with its body")),
                };
                match kind {
                    LineKind::Context => {
                        old_seen += 1;
                        new_seen += 1;
                    }
                    LineKind::Removed => old_seen += 1,
                    LineKind::Added => new_seen += 1,
                }
                ensure!(
                    old_seen <= old_count && new_seen <= new_count,
                    refuse(i + 1, "hunk line counts disagree with its body")
                );
                body.push(HunkLine {
                    kind,
                    text: text.to_owned(),
                    newline: true,
                });
                i += 1;
                if lines.get(i).is_some_and(|line| line.starts_with('\\')) {
                    // Exactly `\ No newline at end of file` ends the line before it; any other
                    // backslash line is refused.
                    if lines[i] != NO_NEWLINE {
                        return Err(refuse(
                            i + 1,
                            "invalid `\\ No newline at end of file` marker",
                        ));
                    }
                    body.last_mut().expect("a hunk line").newline = false;
                    i += 1;
                }
            }
            // A marker after a line the counts completed is handled above; another is not.
            if let Some(last) = parsed.last() {
                let last: &Hunk = last;
                ensure!(
                    start_index(old_start, old_count)
                        >= start_index(last.old_start, last.old_count) + last.old_count,
                    refuse(number, "hunks overlap or are out of order")
                );
            }
            // The new side starts where the old side does, moved by the earlier hunks, with
            // git's convention for an empty side (`-0,0` or `+0,0`, and `-N,0` or `+N,0`
            // after line N).
            ensure!(
                start_index(new_start, new_count) as i64
                    == start_index(old_start, old_count) as i64 + delta,
                refuse(
                    number,
                    "hunk new-side position disagrees with its old side and the earlier hunks"
                )
            );
            delta += new_count as i64 - old_count as i64;
            parsed.push(Hunk {
                old_start,
                old_count,
                lines: body,
            });
        }
        if i < lines.len() && !lines[i].starts_with("diff --git ") {
            return Err(refuse(i + 1, "expected a hunk or a `diff --git` line"));
        }
        // The section's paths.
        let (old, new) = match (rename_from, rename_to, sides) {
            (Some(from), Some(to), sides) => {
                ensure!(
                    !new_file && !deleted,
                    refuse(number, "a rename cannot add or delete")
                );
                if let Some((old, new)) = &sides {
                    ensure!(
                        old.as_deref() == Some(from.as_str())
                            && new.as_deref() == Some(to.as_str()),
                        refuse(number, "paths disagree with the rename")
                    );
                }
                (Some(from), Some(to))
            }
            (None, None, Some((old, new))) => (old, new),
            (None, None, None) => {
                let path =
                    git_paths.ok_or_else(|| refuse(number, "cannot read the section's paths"))?;
                match (new_file, deleted) {
                    (true, false) => (None, Some(path)),
                    (false, true) => (Some(path), None),
                    _ if mode => return Err(refuse(number, "mode-only changes are not supported")),
                    _ => return Err(refuse(number, "the section changes nothing")),
                }
            }
            _ => {
                return Err(refuse(
                    number,
                    "a rename needs `rename from` and `rename to`",
                ));
            }
        };
        ensure!(
            old.is_some() || new.is_some(),
            refuse(number, "the section changes nothing")
        );
        ensure!(
            new_file == old.is_none() && deleted == new.is_none(),
            refuse(number, "file mode headers disagree with the paths")
        );
        let paths: std::collections::BTreeSet<&String> = old.iter().chain(new.iter()).collect();
        for path in paths {
            ensure!(
                touched.insert(path.clone()),
                refuse(number, "two sections change one path")
            );
        }
        if old == new && parsed.is_empty() {
            return Err(if mode {
                refuse(number, "mode-only changes are not supported")
            } else {
                refuse(number, "the section changes nothing")
            });
        }
        files.push(FilePatch {
            section,
            old,
            new,
            hunks: parsed,
        });
    }
    Ok(Patch { digest, files })
}

/// `@@ -a[,b] +c[,d] @@ ...` as `(a, b, c, d)`; an omitted count is 1.
fn hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |range: &str| -> Option<(usize, usize)> {
        let number = |text: &str| -> Option<usize> {
            (!text.is_empty() && text.len() <= 9 && text.bytes().all(|b| b.is_ascii_digit()))
                .then(|| text.parse().ok())?
        };
        Some(match range.split_once(',') {
            Some((start, count)) => (number(start)?, number(count)?),
            None => (number(range)?, 1),
        })
    };
    let (a, b) = range(old)?;
    let (c, d) = range(new)?;
    Some((a, b, c, d))
}

/// A `---`/`+++` name: `/dev/null` is `None`; any other must carry `prefix`.
fn side_path(name: &str, prefix: &str) -> Option<Option<String>> {
    // An unquoted name ends at a tab: git quotes any name with one.
    let name = if name.starts_with('"') {
        name
    } else {
        name.split('\t').next()?
    };
    if name == "/dev/null" {
        return Some(None);
    }
    let path = decode_name(name)?;
    let path = path.strip_prefix(prefix)?;
    valid_path(path).then(|| Some(path.to_owned()))
}

/// The path of a `rename from`/`rename to` line, which has no prefix.
fn decode_path(name: &str) -> Option<String> {
    let path = decode_name(name)?;
    valid_path(&path).then_some(path)
}

/// The path of `diff --git a/P b/P` when both names are the same, for a section with no
/// `---`/`+++` or rename lines: an empty added or deleted file, or a mode change.
fn git_header_paths(header: &str) -> Option<String> {
    let (a, b) = if header.starts_with('"') {
        let end = quoted_end(header)?;
        let (a, rest) = header.split_at(end);
        (decode_name(a)?, decode_name(rest.strip_prefix(' ')?)?)
    } else {
        // `a/P b/P`: the two halves are the same path.
        let length = header.len().checked_sub(5)?;
        if length % 2 != 0 {
            return None;
        }
        let n = length / 2;
        let (a, b) = (header.get(..2 + n)?, header.get(3 + n..)?);
        (header.get(2 + n..3 + n)? == " ").then_some(())?;
        (a.to_owned(), b.to_owned())
    };
    let (a, b) = (a.strip_prefix("a/")?, b.strip_prefix("b/")?);
    (a == b && valid_path(a)).then(|| a.to_owned())
}

/// The byte index just after the closing quote of the quoted name `text` starts with.
fn quoted_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// A git name: as it is, or a C-quoted name decoded strictly to UTF-8.
fn decode_name(name: &str) -> Option<String> {
    let Some(inner) = name.strip_prefix('"') else {
        return Some(name.to_owned());
    };
    let inner = inner.strip_suffix('"')?;
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        i += 1;
        match byte {
            b'"' => return None,
            b'\\' => {
                let escape = *bytes.get(i)?;
                i += 1;
                out.push(match escape {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => b'\r',
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'0'..=b'3' => {
                        let digits = bytes.get(i..i + 2)?;
                        if !digits.iter().all(|d| (b'0'..=b'7').contains(d)) {
                            return None;
                        }
                        i += 2;
                        (escape - b'0') * 64 + (digits[0] - b'0') * 8 + (digits[1] - b'0')
                    }
                    _ => return None,
                });
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8(out).ok()
}

/// A checkout-relative path, as the `Path` schema admits it: not empty, at most 4,096 bytes,
/// no leading `/`, no empty, `.` or `..` segment, no backslash, NUL or control character.
pub(crate) fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= PATH_BYTES
        && !path.contains(['\\', '\0'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// The rules file a proposal is evaluated under (#1459's "each side under its own file"):
/// `live`'s text with the patch's hunks for `.trellis/rules.toml` applied, parsed as `rules
/// check` parses it, or `None` when the patch leaves it alone. Removing or renaming it is
/// not supported; adding it where it exists is `patch_conflict`.
pub(crate) fn proposed_rules(patch: &Patch, live: &super::Config) -> Result<Option<super::Config>> {
    // #1569, slice 4: a nested app's own rules file is not yet applied in memory, so a patch
    // that touches one is refused, alone or mixed with source hunks; never ignored.
    for change in patch.changes() {
        let nested = change
            .path
            .strip_suffix(super::RULES_PATH)
            .and_then(|dir| dir.strip_suffix('/'))
            .is_some_and(|dir| live.nested_scope_of(&format!("{dir}/-")) == Some(dir));
        ensure!(
            !nested,
            "invalid_request: proposal_unsupported: a patch may not change a nested app's rules file ({}) yet",
            change.path
        );
    }
    let path = super::RULES_PATH;
    let Some(change) = patch
        .changes()
        .into_iter()
        .find(|change| change.path == path)
    else {
        return Ok(None);
    };
    ensure!(
        change.change == FileChange::Modified || change.patch.old.is_none(),
        "invalid_request: proposal_unsupported: a patch may not remove or rename {path}"
    );
    // #1569: with no root file (only nested apps' own files), a patch adds it.
    let text = change.patch.apply(live.root_text())?;
    if text.len() > super::CONFIG_BYTES {
        return Err(super::error(
            "",
            0..0,
            "too_large",
            "file",
            format!("rules file is larger than {} bytes", super::CONFIG_BYTES),
        ));
    }
    super::parse(&text)
        .and_then(|proposed| proposed.with_nested_of(live))
        .map(Some)
        .map_err(|error| {
            // The diagnostic keeps its typed kind and coordinates; its message is the server's,
            // since a parser's message can quote the patch's text.
            match error.downcast::<super::RuleError>() {
                Ok(mut rule) => {
                    rule.message = format!(
                        "the proposed rules file is invalid here ({}); its text is not repeated",
                        rule.kind
                    );
                    rule.into()
                }
                Err(error) => error,
            }
        })
}

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;
