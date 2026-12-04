//! Managed blocks in agent instruction files (#1378), one grammar shared with #1371.
//!
//! A block is the lines from `<!-- trellis:NAME begin -->` to `<!-- trellis:NAME end -->`,
//! each marker a whole line. Each writer replaces only its own block: `tools` belongs to
//! `trellis install`, and `rules` holds #1371's rules summary, which the proposal prompt
//! asks the agent to propose. Markers carry no version, so a refresh always finds them. A
//! file whose markers are malformed (a marker that is not a whole line, a begin without an
//! end, an end without a begin, a duplicate or nesting) is refused and left untouched: the
//! installer never guesses.

/// The block `trellis install` owns.
pub const TOOLS: &str = "tools";
/// The block of #1371's rules summary, which the proposal prompt names. Install never
/// writes it.
pub const RULES: &str = "rules";

/// The typed refusal of a file whose markers are malformed.
pub const MALFORMED: &str = "managed_block_malformed";

pub fn begin_marker(name: &str) -> String {
    format!("<!-- trellis:{name} begin -->")
}

pub fn end_marker(name: &str) -> String {
    format!("<!-- trellis:{name} end -->")
}

/// One block's lines: from the first byte of its begin line to one past its end line's
/// line ending (or the end of the text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub name: String,
    pub start: usize,
    pub end: usize,
    /// The text between the marker lines, line endings included.
    pub body: std::ops::Range<usize>,
}

/// A marker on `line`, as `(name, is_begin)`, when the line holds one. `Err` when a marker
/// shares its line with other text.
fn marker(line: &str) -> Result<Option<(String, bool)>, String> {
    let Some(at) = line.find("<!-- trellis:") else {
        return Ok(None);
    };
    let rest = &line[at + "<!-- trellis:".len()..];
    let name_len = rest
        .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .unwrap_or(rest.len());
    let (name, tail) = rest.split_at(name_len);
    let is_begin = match tail {
        t if t.starts_with(" begin -->") => true,
        t if t.starts_with(" end -->") => false,
        // Text that merely mentions the prefix is not a marker.
        _ => return Ok(None),
    };
    if name.is_empty()
        || line
            != if is_begin {
                begin_marker(name)
            } else {
                end_marker(name)
            }
    {
        return Err(format!(
            "{MALFORMED}: a trellis:{name} marker is not on a line of its own"
        ));
    }
    Ok(Some((name.to_owned(), is_begin)))
}

/// Every block in `text`, in order, or the typed refusal of malformed markers.
pub fn blocks(text: &str) -> Result<Vec<Located>, String> {
    let mut found: Vec<Located> = Vec::new();
    let mut open: Option<(String, usize, usize)> = None;
    // A byte order mark belongs to the file, not to its first line.
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let mut at = bom;
    for raw in text[bom..].split_inclusive('\n') {
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let line_start = at;
        at += raw.len();
        let Some((name, is_begin)) = marker(line)? else {
            continue;
        };
        match (is_begin, open.take()) {
            (true, None) => {
                if found.iter().any(|block| block.name == name) {
                    return Err(format!("{MALFORMED}: trellis:{name} appears twice"));
                }
                open = Some((name, line_start, at));
            }
            (true, Some((outer, _, _))) => {
                return Err(format!(
                    "{MALFORMED}: trellis:{name} begins inside trellis:{outer}"
                ));
            }
            (false, Some((open_name, start, body))) if open_name == name => {
                found.push(Located {
                    name,
                    start,
                    end: at,
                    body: body..line_start,
                });
            }
            (false, Some((open_name, _, _))) => {
                return Err(format!(
                    "{MALFORMED}: trellis:{name} ends inside trellis:{open_name}"
                ));
            }
            (false, None) => {
                return Err(format!("{MALFORMED}: trellis:{name} ends without a begin"));
            }
        }
    }
    if let Some((name, _, _)) = open {
        return Err(format!("{MALFORMED}: trellis:{name} begins without an end"));
    }
    Ok(found)
}

/// The block `name` in `text`, if present.
pub fn find(text: &str, name: &str) -> Result<Option<Located>, String> {
    Ok(blocks(text)?.into_iter().find(|block| block.name == name))
}

/// The file's line ending: CRLF when its first line ends so, else LF.
pub fn line_ending(text: &str) -> &'static str {
    match text.find('\n') {
        Some(at) if at > 0 && text.as_bytes()[at - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

/// The whole block `name` around `content` (lines joined by LF), in `nl` line endings.
pub fn render(name: &str, content: &str, nl: &str) -> String {
    let mut out = begin_marker(name);
    out.push_str(nl);
    for line in content.lines() {
        out.push_str(line);
        out.push_str(nl);
    }
    out.push_str(&end_marker(name));
    out.push_str(nl);
    out
}

/// `text` with block `name` holding `content`: replaced in place when present, else added
/// at the end after one blank line (a missing final line ending is added first).
pub fn upsert(text: &str, name: &str, content: &str) -> Result<String, String> {
    let nl = line_ending(text);
    let block = render(name, content, nl);
    if let Some(found) = find(text, name)? {
        let mut out = String::with_capacity(text.len() + block.len());
        out.push_str(&text[..found.start]);
        out.push_str(&block);
        // A block that ended the file without a final line ending keeps that.
        if found.end == text.len() && !text.ends_with('\n') {
            out.truncate(out.len() - nl.len());
        }
        out.push_str(&text[found.end..]);
        return Ok(out);
    }
    let mut out = text.to_owned();
    if !out.is_empty() && !out.trim_start_matches('\u{feff}').is_empty() {
        if !out.ends_with('\n') {
            out.push_str(nl);
        }
        out.push_str(nl);
    }
    out.push_str(&block);
    Ok(out)
}

/// `text` without block `name` and the one blank line before it.
pub fn remove(text: &str, name: &str) -> Result<String, String> {
    let Some(found) = find(text, name)? else {
        return Ok(text.to_owned());
    };
    let nl = line_ending(text);
    let before = &text[..found.start];
    let blank = format!("{nl}{nl}");
    let start = if before.ends_with(&blank) {
        found.start - nl.len()
    } else {
        found.start
    };
    Ok(format!("{}{}", &text[..start], &text[found.end..]))
}

/// The usage block's content. Its tool names come from the MCP catalog (checked by a test),
/// and it stays under about 1 KiB. `global` words it for a user-wide file, which applies only
/// in checkouts Trellis indexes.
pub fn tools_content(global: bool) -> String {
    let lead = if global {
        "In a checkout Trellis indexes (the `trellis` MCP server is connected), use it for structural questions about the code."
    } else {
        "Trellis indexes this checkout and serves it read-only through the `trellis` MCP server. Use it for structural questions about the code."
    };
    format!("## Trellis\n\n{lead}\n\n{}", TOOLS_BODY)
}

const TOOLS_BODY: &str = include_str!("tools_block.md");
