//! Span-based JSONC edits for client configuration files (#1378).
//!
//! A file is parsed into a small concrete syntax tree that records each value's byte span
//! and the comma after each member or element. An edit splices only the bytes it adds or
//! removes, so comments, key order, indentation, line endings and a byte order mark outside
//! the edit stay as they were. Inserted text takes the file's own indentation and line
//! ending. Every edit is checked by parsing the result and comparing its value with the
//! value edit it stands for, so a file that would not parse, or parse to something else, is
//! never produced.
//!
//! Parsing is bounded: the caller bounds the input size, nesting is limited to
//! [`MAX_DEPTH`], and every malformed input is a typed refusal, never a panic.
use serde_json::{Map, Value};

/// The deepest nesting the parser accepts, as `serde_json` bounds it.
pub(crate) const MAX_DEPTH: usize = 128;

/// One step of a path into a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seg<'a> {
    Key(&'a str),
    Index(usize),
}

/// A parsed value and where it is.
#[derive(Debug)]
pub(crate) struct Node {
    /// The first byte of the value: `{`, `[`, or the scalar's first byte.
    pub start: usize,
    /// One past the value's last byte.
    pub end: usize,
    pub kind: Kind,
}

#[derive(Debug)]
pub(crate) enum Kind {
    Object(Vec<Item>),
    Array(Vec<Item>),
    Scalar,
}

/// A member of an object or an element of an array.
#[derive(Debug)]
pub(crate) struct Item {
    /// The member's key; `None` for an array element.
    pub key: Option<String>,
    /// The first byte of the member's key, or of the element.
    pub start: usize,
    pub node: Node,
    /// The comma after the value, if any (the last item's is a trailing comma).
    pub comma: Option<usize>,
}

impl Node {
    fn items(&self) -> Option<&[Item]> {
        match &self.kind {
            Kind::Object(items) | Kind::Array(items) => Some(items),
            Kind::Scalar => None,
        }
    }
}

/// A parsed document: its syntax tree and its value.
pub(crate) struct Parsed {
    pub root: Node,
    pub value: Value,
}

/// Parse `text` as JSONC: JSON with comments, trailing commas and a leading byte order mark.
/// Duplicate keys are refused, so a path always names one place.
pub(crate) fn parse(text: &str) -> Result<Parsed, String> {
    let bytes = text.as_bytes();
    let mut parser = Parser { bytes, at: 0 };
    if bytes.starts_with(b"\xEF\xBB\xBF") {
        parser.at = 3;
    }
    parser.trivia()?;
    let (root, value) = parser.value(0)?;
    parser.trivia()?;
    if parser.at != bytes.len() {
        return Err(format!("unexpected content at byte {}", parser.at));
    }
    Ok(Parsed { root, value })
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    /// Skip whitespace and comments.
    fn trivia(&mut self) -> Result<(), String> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.at += 1,
                Some(b'/') if self.bytes.get(self.at + 1) == Some(&b'/') => {
                    while self.peek().is_some_and(|b| b != b'\n') {
                        self.at += 1;
                    }
                }
                Some(b'/') if self.bytes.get(self.at + 1) == Some(&b'*') => {
                    let body = self.at + 2;
                    let close = self.bytes[body..]
                        .windows(2)
                        .position(|w| w == b"*/")
                        .ok_or("unterminated block comment")?;
                    self.at = body + close + 2;
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<(Node, Value), String> {
        if depth >= MAX_DEPTH {
            return Err("nesting too deep".into());
        }
        let start = self.at;
        match self.peek() {
            Some(b'{') => self.container(depth, true),
            Some(b'[') => self.container(depth, false),
            Some(b'"') => {
                let end = self.string_end()?;
                let value = scalar(&self.bytes[start..end])?;
                self.at = end;
                Ok((
                    Node {
                        start,
                        end,
                        kind: Kind::Scalar,
                    },
                    value,
                ))
            }
            Some(b) if b == b'-' || b.is_ascii_alphanumeric() => {
                let mut end = start;
                while self
                    .bytes
                    .get(end)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
                {
                    end += 1;
                }
                let value = scalar(&self.bytes[start..end])?;
                self.at = end;
                Ok((
                    Node {
                        start,
                        end,
                        kind: Kind::Scalar,
                    },
                    value,
                ))
            }
            Some(_) => Err(format!("unexpected character at byte {start}")),
            None => Err("unexpected end of input".into()),
        }
    }

    /// One past the closing quote of the string starting here.
    fn string_end(&self) -> Result<usize, String> {
        let mut at = self.at + 1;
        loop {
            match self.bytes.get(at) {
                Some(b'"') => return Ok(at + 1),
                Some(b'\\') => at += 2,
                Some(b'\n') | None => return Err("unterminated string".into()),
                Some(_) => at += 1,
            }
        }
    }

    fn container(&mut self, depth: usize, object: bool) -> Result<(Node, Value), String> {
        let start = self.at;
        let close = if object { b'}' } else { b']' };
        self.at += 1;
        let mut items: Vec<Item> = Vec::new();
        let mut map = Map::new();
        let mut array = Vec::new();
        loop {
            self.trivia()?;
            if self.peek() == Some(close) {
                self.at += 1;
                break;
            }
            if let Some(last) = items.last()
                && last.comma.is_none()
            {
                return Err(format!("expected ',' at byte {}", self.at));
            }
            let item_start = self.at;
            let key = if object {
                if self.peek() != Some(b'"') {
                    return Err(format!("expected a key at byte {}", self.at));
                }
                let end = self.string_end()?;
                let Value::String(key) = scalar(&self.bytes[item_start..end])? else {
                    return Err("invalid key".into());
                };
                self.at = end;
                self.trivia()?;
                if self.peek() != Some(b':') {
                    return Err(format!("expected ':' at byte {}", self.at));
                }
                self.at += 1;
                self.trivia()?;
                Some(key)
            } else {
                None
            };
            let (node, value) = self.value(depth + 1)?;
            self.trivia()?;
            let comma = (self.peek() == Some(b',')).then(|| {
                self.at += 1;
                self.at - 1
            });
            match &key {
                Some(key) => {
                    if map.insert(key.clone(), value).is_some() {
                        return Err(format!("duplicate key {key:?}"));
                    }
                }
                None => array.push(value),
            }
            items.push(Item {
                key,
                start: item_start,
                node,
                comma,
            });
            if comma.is_none() {
                self.trivia()?;
                if self.peek() != Some(close) {
                    return Err(format!("expected ',' at byte {}", self.at));
                }
            }
        }
        let node = Node {
            start,
            end: self.at,
            kind: if object {
                Kind::Object(items)
            } else {
                Kind::Array(items)
            },
        };
        let value = if object {
            Value::Object(map)
        } else {
            Value::Array(array)
        };
        Ok((node, value))
    }
}

fn scalar(bytes: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|_| "invalid value".to_owned())
}

/// The file's indentation unit and line ending, for inserted text.
struct Layout {
    unit: String,
    nl: &'static str,
}

impl Layout {
    fn of(text: &str) -> Self {
        let nl = match text.find('\n') {
            Some(at) if at > 0 && text.as_bytes()[at - 1] == b'\r' => "\r\n",
            _ => "\n",
        };
        let unit = text
            .lines()
            .find_map(|line| {
                let indent: String = line
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                (!indent.is_empty() && indent.len() < line.len()).then_some(indent)
            })
            .map(|indent| {
                if indent.starts_with('\t') {
                    "\t".to_owned()
                } else {
                    indent
                }
            })
            .unwrap_or_else(|| "  ".to_owned());
        Self { unit, nl }
    }
}

/// The whitespace that starts the line holding `at`.
fn line_indent(text: &str, at: usize) -> &str {
    let start = text[..at].rfind('\n').map_or(0, |nl| nl + 1);
    let line = &text[start..];
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

/// Where the line break before `at` begins, when only spaces and tabs stand between it and
/// `at` (so `at` starts its line).
fn break_before(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = at;
    while at > 0 && matches!(bytes[at - 1], b' ' | b'\t') {
        at -= 1;
    }
    if at == 0 || bytes[at - 1] != b'\n' {
        return None;
    }
    Some(if at >= 2 && bytes[at - 2] == b'\r' {
        at - 2
    } else {
        at - 1
    })
}

/// The end of the line that `at` is on, after spaces, tabs and comments that end on it: the
/// position of its line break. Stops early at anything else.
fn line_end(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = at;
    loop {
        match bytes.get(at) {
            Some(b' ' | b'\t') => at += 1,
            Some(b'/') if bytes.get(at + 1) == Some(&b'/') => {
                while bytes.get(at).is_some_and(|b| *b != b'\n') {
                    at += 1;
                }
            }
            Some(b'/') if bytes.get(at + 1) == Some(&b'*') => match text[at + 2..].find("*/") {
                Some(close) if !text[at..at + 2 + close].contains('\n') => at += close + 4,
                _ => return at,
            },
            Some(b'\n') => return at,
            Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => return at,
            _ => return at,
        }
    }
}

/// An object's keys in the order install writes them: `type`, `command`, `args`, then the
/// rest alphabetically, so entries read as the clients' docs show them.
pub(crate) fn ordered_keys(map: &Map<String, Value>) -> Vec<&String> {
    let rank = |key: &str| match key {
        "type" => 0,
        "command" => 1,
        "args" => 2,
        _ => 3,
    };
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.cmp(b)));
    keys
}

fn write_value(value: &Value, indent: &str, layout: &Layout, pretty: bool, out: &mut String) {
    let (open, close, items): (char, char, Vec<(Option<&String>, &Value)>) = match value {
        Value::Object(map) => (
            '{',
            '}',
            ordered_keys(map)
                .into_iter()
                .map(|key| (Some(key), &map[key]))
                .collect(),
        ),
        Value::Array(array) => ('[', ']', array.iter().map(|item| (None, item)).collect()),
        scalar => {
            out.push_str(&serde_json::to_string(scalar).unwrap_or_default());
            return;
        }
    };
    out.push(open);
    if items.is_empty() {
        out.push(close);
        return;
    }
    let inner = format!("{indent}{}", layout.unit);
    for (index, (key, item)) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        if pretty {
            out.push_str(layout.nl);
            out.push_str(&inner);
        }
        if let Some(key) = key {
            out.push_str(&serde_json::to_string(key).unwrap_or_default());
            out.push_str(if pretty { ": " } else { ":" });
        }
        write_value(item, &inner, layout, pretty, out);
    }
    if pretty {
        out.push_str(layout.nl);
        out.push_str(indent);
    }
    out.push(close);
}

/// The value rendered for insertion at `indent`: pretty, in the file's layout, or compact.
fn render(value: &Value, indent: &str, layout: &Layout, pretty: bool) -> String {
    let mut out = String::new();
    write_value(value, indent, layout, pretty, &mut out);
    out
}

fn render_item(
    key: Option<&str>,
    value: &Value,
    indent: &str,
    layout: &Layout,
    pretty: bool,
) -> String {
    let value = render(value, indent, layout, pretty);
    match key {
        Some(key) => format!(
            "{}: {value}",
            serde_json::to_string(key).unwrap_or_default()
        ),
        None => value,
    }
}

/// Splices to apply to a text, by byte range.
type Splices = Vec<(std::ops::Range<usize>, String)>;

/// Apply `splices`, which are listed in text order: two at the same position land in the
/// order listed.
fn apply(text: &str, splices: Splices) -> String {
    let mut ordered: Vec<(usize, (std::ops::Range<usize>, String))> =
        splices.into_iter().enumerate().collect();
    ordered.sort_by_key(|(index, (range, _))| std::cmp::Reverse((range.start, *index)));
    let mut out = text.to_owned();
    for (_, (range, insert)) in ordered {
        out.replace_range(range, &insert);
    }
    out
}

fn find<'n>(node: &'n Node, path: &[Seg]) -> Option<&'n Node> {
    let mut node = node;
    for seg in path {
        node = match (seg, &node.kind) {
            (Seg::Key(key), Kind::Object(items)) => {
                &items
                    .iter()
                    .find(|item| item.key.as_deref() == Some(*key))?
                    .node
            }
            (Seg::Index(index), Kind::Array(items)) => &items.get(*index)?.node,
            _ => return None,
        };
    }
    Some(node)
}

fn find_value<'v>(value: &'v Value, path: &[Seg]) -> Option<&'v Value> {
    let mut value = value;
    for seg in path {
        value = match seg {
            Seg::Key(key) => value.as_object()?.get(*key)?,
            Seg::Index(index) => value.as_array()?.get(*index)?,
        };
    }
    Some(value)
}

fn find_value_mut<'v>(value: &'v mut Value, path: &[Seg]) -> Option<&'v mut Value> {
    let mut value = value;
    for seg in path {
        value = match seg {
            Seg::Key(key) => value.as_object_mut()?.get_mut(*key)?,
            Seg::Index(index) => value.as_array_mut()?.get_mut(*index)?,
        };
    }
    Some(value)
}

/// Insert `item` (a member when `key` is given) at the end of `container`.
fn insert_splices(text: &str, container: &Node, key: Option<&str>, value: &Value) -> Splices {
    let layout = Layout::of(text);
    let items = container.items().unwrap_or(&[]);
    let close = container.end - 1;
    match items.last() {
        None => {
            // A container whose inside holds a comment on the brace's own line stays on that
            // line, so removing the entry restores it exactly.
            let inner = &text[container.start + 1..close];
            let pretty = text.contains('\n') && (inner.contains('\n') || inner.trim().is_empty());
            if pretty {
                let indent = line_indent(text, container.start).to_owned();
                let inner = format!("{indent}{}", layout.unit);
                let mut insert = format!(
                    "{}{inner}{}",
                    layout.nl,
                    render_item(key, value, &inner, &layout, true)
                );
                if !text[container.start + 1..close].contains('\n') {
                    insert.push_str(layout.nl);
                    insert.push_str(&indent);
                }
                vec![(container.start + 1..container.start + 1, insert)]
            } else {
                let insert = render_item(key, value, "", &layout, false);
                vec![(container.start + 1..container.start + 1, insert)]
            }
        }
        Some(last) => {
            let indent = line_indent(text, last.start).to_owned();
            match last.comma {
                Some(comma) if text[comma..close].contains('\n') => {
                    let at = line_end(text, comma + 1);
                    let insert = format!(
                        "{}{indent}{},",
                        layout.nl,
                        render_item(key, value, &indent, &layout, true)
                    );
                    vec![(at..at, insert)]
                }
                Some(comma) => {
                    let insert = format!(" {},", render_item(key, value, "", &layout, false));
                    vec![(comma + 1..comma + 1, insert)]
                }
                None if text[last.node.end..close].contains('\n') => {
                    let at = line_end(text, last.node.end);
                    let insert = format!(
                        "{}{indent}{}",
                        layout.nl,
                        render_item(key, value, &indent, &layout, true)
                    );
                    vec![
                        (last.node.end..last.node.end, ",".to_owned()),
                        (at..at, insert),
                    ]
                }
                None => {
                    let insert = format!(", {}", render_item(key, value, "", &layout, false));
                    vec![(last.node.end..last.node.end, insert)]
                }
            }
        }
    }
}

/// Remove item `index` of `container`, with its separating comma and its line.
fn remove_splices(text: &str, container: &Node, index: usize) -> Splices {
    let items = container.items().unwrap_or(&[]);
    let item = &items[index];
    let close = container.end - 1;
    if items.len() == 1 {
        let outside_item = format!(
            "{}{}",
            &text[container.start + 1..item.start],
            &text[item.node.end..close]
        );
        if !outside_item.contains("//") && !outside_item.contains("/*") {
            return vec![(container.start + 1..close, String::new())];
        }
        let end = item.comma.map_or(item.node.end, |comma| comma + 1);
        let start = break_before(text, item.start).unwrap_or(item.start);
        return vec![(start..end, String::new())];
    }
    let own_line = break_before(text, item.start);
    if index + 1 == items.len() {
        let previous = &items[index - 1];
        match (item.comma, own_line) {
            (Some(comma), Some(start)) => vec![(start..comma + 1, String::new())],
            (None, Some(start)) => {
                let mut splices = vec![(start..item.node.end, String::new())];
                if let Some(separator) = previous.comma {
                    splices.push((separator..separator + 1, String::new()));
                }
                splices
            }
            // On a shared line: the item, the spaces before it and one separating comma.
            // Comments around it stay.
            (comma, None) => {
                let floor = previous.comma.map_or(previous.node.end, |c| c + 1);
                let start = spaces_before(text, item.start, floor);
                match comma {
                    Some(comma) => vec![(start..comma + 1, String::new())],
                    None => {
                        let mut splices = vec![(start..item.node.end, String::new())];
                        if let Some(separator) = previous.comma {
                            splices.insert(0, (separator..separator + 1, String::new()));
                        }
                        splices
                    }
                }
            }
        }
    } else {
        let comma = item.comma.unwrap_or(item.node.end);
        match own_line {
            Some(start) => vec![(start..comma + 1, String::new())],
            None => {
                let mut end = comma + 1;
                while matches!(text.as_bytes().get(end), Some(b' ' | b'\t')) {
                    end += 1;
                }
                vec![(item.start..end, String::new())]
            }
        }
    }
}

/// The start of the spaces and tabs just before `at`, not before `floor`.
fn spaces_before(text: &str, at: usize, floor: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = at;
    while at > floor && matches!(bytes[at - 1], b' ' | b'\t') {
        at -= 1;
    }
    at
}

/// A refusal to edit: the document does not have the shape the edit needs.
fn shape(path: &[Seg]) -> String {
    let names: Vec<String> = path
        .iter()
        .map(|seg| match seg {
            Seg::Key(key) => (*key).to_owned(),
            Seg::Index(index) => index.to_string(),
        })
        .collect();
    format!(
        "`{}` is not an object or array as expected",
        names.join(".")
    )
}

/// Parse `text` and check that its value is `expected`.
fn checked(text: String, expected: &Value) -> Result<String, String> {
    let parsed = parse(&text).map_err(|error| format!("edit self-check failed: {error}"))?;
    if &parsed.value != expected {
        return Err("edit self-check failed: the value changed outside the entry".into());
    }
    Ok(text)
}

/// Set `container_path`'s member `key` (an object member) to `value`, or append `value` to
/// the array at `container_path` when `key` is `None`. Missing objects and arrays along the
/// path are created at the end of their parent; only the last path segment may be missing
/// when appending to an array, and it becomes a new array.
fn insert(
    text: &str,
    container_path: &[Seg],
    key: Option<&str>,
    value: Value,
) -> Result<String, String> {
    let parsed = parse(text)?;
    // The deepest existing container on the path, and the value to insert into it.
    let mut depth = container_path.len();
    while find(&parsed.root, &container_path[..depth]).is_none() {
        depth -= 1;
    }
    let mut nested = value.clone();
    if let Some(key) = key {
        let mut map = Map::new();
        map.insert(key.to_owned(), nested);
        nested = Value::Object(map);
    } else {
        nested = Value::Array(vec![nested]);
    }
    let mut insert_key = key;
    if depth < container_path.len() {
        for seg in container_path[depth + 1..].iter().rev() {
            let Seg::Key(key) = seg else {
                return Err(shape(container_path));
            };
            let mut map = Map::new();
            map.insert((*key).to_owned(), nested);
            nested = Value::Object(map);
        }
        let Seg::Key(first) = container_path[depth] else {
            return Err(shape(container_path));
        };
        insert_key = Some(first);
    } else {
        nested = value;
    }
    let container =
        find(&parsed.root, &container_path[..depth]).ok_or_else(|| shape(container_path))?;
    let is_object = matches!(container.kind, Kind::Object(_));
    if is_object != insert_key.is_some() {
        return Err(shape(&container_path[..depth]));
    }
    let splices = insert_splices(text, container, insert_key, &nested);
    let mut expected = parsed.value.clone();
    let target = find_value_mut(&mut expected, &container_path[..depth])
        .ok_or_else(|| shape(container_path))?;
    match (target, insert_key) {
        (Value::Object(map), Some(key)) => {
            map.insert(key.to_owned(), nested);
        }
        (Value::Array(array), None) => array.push(nested),
        _ => return Err(shape(container_path)),
    }
    checked(apply(text, splices), &expected)
}

/// Set the object member `path` (its last segment a key) to `value`: replace it in place
/// when present, else insert it, creating missing parent objects.
pub(crate) fn set(text: &str, path: &[Seg], value: Value) -> Result<String, String> {
    let (Some(Seg::Key(key)), parent) = (path.last(), &path[..path.len().saturating_sub(1)]) else {
        return Err(shape(path));
    };
    replace_or(text, path, value, |text, value| {
        insert(text, parent, Some(key), value)
    })
}

/// Append `value` to the array at `path`, creating it and missing parent objects.
pub(crate) fn append(text: &str, path: &[Seg], value: Value) -> Result<String, String> {
    insert(text, path, None, value)
}

/// Replace the value at `path` (which must exist) with `value`.
pub(crate) fn replace(text: &str, path: &[Seg], value: Value) -> Result<String, String> {
    replace_or(text, path, value, |_, _| Err("nothing to replace".into()))
}

fn replace_or(
    text: &str,
    path: &[Seg],
    value: Value,
    missing: impl FnOnce(&str, Value) -> Result<String, String>,
) -> Result<String, String> {
    let parsed = parse(text)?;
    let Some(node) = find(&parsed.root, path) else {
        return missing(text, value);
    };
    if find_value(&parsed.value, path) == Some(&value) {
        return Ok(text.to_owned());
    }
    let layout = Layout::of(text);
    // A value written on several lines is replaced on several lines; a compact one stays
    // compact.
    let pretty = text[node.start..node.end].contains('\n');
    let indent = line_indent(text, node.start).to_owned();
    let rendered = render(&value, &indent, &layout, pretty);
    let mut expected = parsed.value.clone();
    *find_value_mut(&mut expected, path).ok_or_else(|| shape(path))? = value;
    checked(
        apply(text, vec![(node.start..node.end, rendered)]),
        &expected,
    )
}

/// Remove the member or element at `path`, then each now-empty container above it, up to
/// but not including the first `keep` segments of the path (`keep` 0 keeps only the root).
pub(crate) fn remove(text: &str, path: &[Seg], keep: usize) -> Result<String, String> {
    let mut text = text.to_owned();
    let mut path = path;
    loop {
        let Some((last, parent)) = path.split_last() else {
            return Ok(text);
        };
        let parsed = parse(&text)?;
        let Some(container) = find(&parsed.root, parent) else {
            return Ok(text);
        };
        let items = container.items().ok_or_else(|| shape(parent))?;
        let index = match last {
            Seg::Key(key) => items
                .iter()
                .position(|item| item.key.as_deref() == Some(*key)),
            Seg::Index(index) => (*index < items.len()).then_some(*index),
        };
        let Some(index) = index else {
            return Ok(text);
        };
        let splices = remove_splices(&text, container, index);
        let mut expected = parsed.value.clone();
        match (find_value_mut(&mut expected, parent), last) {
            (Some(Value::Object(map)), Seg::Key(key)) => {
                map.remove(*key);
            }
            (Some(Value::Array(array)), Seg::Index(index)) => {
                array.remove(*index);
            }
            _ => return Err(shape(parent)),
        }
        text = checked(apply(&text, splices), &expected)?;
        let now_empty = find_value(&expected, parent).is_some_and(|value| match value {
            Value::Object(map) => map.is_empty(),
            Value::Array(array) => array.is_empty(),
            _ => false,
        });
        // An empty container that holds a comment is the user's: it stays.
        let commented = parse(&text)
            .ok()
            .and_then(|parsed| {
                find(&parsed.root, parent).map(|node| has_comments(&text[node.start..node.end]))
            })
            .unwrap_or(true);
        if !now_empty || commented || parent.len() <= keep {
            return Ok(text);
        }
        path = parent;
    }
}

/// Whether the value at `path` holds a comment.
pub(crate) fn has_comments_at(text: &str, path: &[Seg]) -> bool {
    parse(text)
        .ok()
        .and_then(|parsed| {
            find(&parsed.root, path).map(|node| has_comments(&text[node.start..node.end]))
        })
        .unwrap_or(false)
}

/// The value of `text` (JSONC), for planning.
pub(crate) fn value(text: &str) -> Result<Value, String> {
    parse(text).map(|parsed| parsed.value)
}

/// Whether `text` has a comment anywhere outside strings.
pub(crate) fn has_comments(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut string = false;
    while at < bytes.len() {
        match (string, bytes[at]) {
            (true, b'\\') => at += 1,
            (true, b'"') | (false, b'"') => string = !string,
            (false, b'/') if matches!(bytes.get(at + 1), Some(b'/' | b'*')) => return true,
            _ => {}
        }
        at += 1;
    }
    false
}
