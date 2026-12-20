//! Method text and candidate blocks: the v1 rule of the reference `diagram_syntax`.
//!
//! [`method_text`] cuts a declaration's node span out of a source file. [`extract`] parses
//! a method alone, as `parse_body` does, and returns its candidate blocks in source order
//! with their syntax metadata and the per-header syntax the evidence builder reads.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use tree_sitter::{Node, Tree};

use super::{DeciderError, Language, MAX_BLOCKS, MAX_METHOD_BYTES, MAX_METHOD_LINES, text};
use crate::measured_parse::{self, Meter};

const FUNCTIONS: &[&str] = &[
    "method_definition",
    "method_declaration",
    "constructor_declaration",
    "function_definition",
    "function_item",
    "function_declaration",
    "generator_function_declaration",
    "function_expression",
    "generator_function",
    "arrow_function",
    "func_literal",
];
const CLAUSES: &[&str] = &[
    "elif_clause",
    "else_clause",
    "except_clause",
    "finally_clause",
    "catch_clause",
    "finally_block",
    "switch_block_statement_group",
    "switch_rule",
    "switch_case",
    "switch_default",
    "case_clause",
    "expression_case",
    "type_case",
    "default_case",
    "communication_case",
];
const CONTROL: &[&str] = &[
    "if_statement",
    "for_statement",
    "enhanced_for_statement",
    "for_in_statement",
    "while_statement",
    "do_statement",
    "try_statement",
    "try_with_resources_statement",
    "with_statement",
    "switch_statement",
    "switch_expression",
    "match_statement",
    "synchronized_statement",
    "expression_switch_statement",
    "type_switch_statement",
    "select_statement",
];
const BLOCKS: &[&str] = &[
    "block",
    "statement_block",
    "constructor_body",
    "switch_block",
    "statement_list",
    "switch_body",
];
const RUST: &[&str] = &[
    "block",
    "match_block",
    "match_arm",
    "if_expression",
    "match_expression",
    "else_clause",
    "loop_expression",
    "for_expression",
    "while_expression",
    "async_block",
    "unsafe_block",
];
const CALLBACKS: &[&str] = &[
    "lambda_expression",
    "lambda",
    "arrow_function",
    "function_expression",
    "closure_expression",
    "func_literal",
];

/// The deepest syntax tree a parsed source may have. The reference walks trees recursively
/// and fails past Python's recursion limit; this bound keeps every walk here on a small
/// stack.
pub(super) const MAX_DEPTH: usize = 256;

/// One candidate block, as `extract` records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SyntaxBlock {
    /// One-based inclusive method lines.
    pub start: usize,
    pub end: usize,
    /// The nearest emitted owner, by index.
    pub parent: Option<usize>,
    pub kind: String,
    pub syntax: String,
    pub role: &'static str,
    pub parent_kind: String,
    pub header: String,
}

/// The syntax of one block's own header (`method_evidence._symbols`): the names it writes,
/// reads and declares, and whether it holds a Rust `?`.
#[derive(Clone, Debug, Default)]
pub(super) struct Symbols {
    pub defs: BTreeSet<String>,
    pub reads: BTreeSet<String>,
    pub local: BTreeSet<String>,
    pub try_: bool,
}

/// A parsed method: its blocks, their header syntax, and the control and exit constructs
/// the structural facts are projected from.
pub(super) struct Extracted {
    pub blocks: Vec<SyntaxBlock>,
    pub symbols: Vec<Symbols>,
    /// One-based method lines of each control construct, start and end.
    pub controls: Vec<(usize, usize)>,
    /// The one-based method line on which each exit construct starts.
    pub exits: Vec<usize>,
}

fn grammar(language: Language) -> tree_sitter::Language {
    match language {
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        Language::Java => tree_sitter_java::LANGUAGE.into(),
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        Language::Go => tree_sitter_go::LANGUAGE.into(),
    }
}

/// Parse `source` within measurement's parse-work budget, and refuse a tree deeper than
/// [`MAX_DEPTH`].
fn parse(language: Language, source: &[u8]) -> Result<Tree, DeciderError> {
    let mut parser = measured_parse::parser();
    parser
        .set_language(&grammar(language))
        .map_err(|_| DeciderError::Parse("grammar version"))?;
    let meter = Meter::start(source.len());
    let mut beyond = false;
    let mut progress = |_: &tree_sitter::ParseState| {
        beyond = meter.beyond();
        if beyond {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser.parse_with_options(
        &mut |offset, _| &source[offset.min(source.len())..],
        None,
        Some(tree_sitter::ParseOptions::new().progress_callback(&mut progress)),
    );
    let Some(tree) = tree else {
        return Err(if beyond {
            DeciderError::Bounds("parse work")
        } else {
            DeciderError::Parse("parser stopped")
        });
    };
    if depth(tree.root_node()) > MAX_DEPTH {
        return Err(DeciderError::Bounds("syntax depth"));
    }
    Ok(tree)
}

/// The depth of the tree under `root`, counting `root` as one.
fn depth(root: Node<'_>) -> usize {
    let mut cursor = root.walk();
    let (mut level, mut deepest) = (1, 1);
    loop {
        if cursor.goto_first_child() {
            level += 1;
            deepest = deepest.max(level);
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return deepest;
            }
            level -= 1;
        }
    }
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// The first function-like node with a body, in preorder (`parse_body`'s `walk`).
fn first_function(root: Node<'_>) -> Option<Node<'_>> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if FUNCTIONS.contains(&node.kind()) && node.child_by_field_name("body").is_some() {
            return Some(node);
        }
        let children = named_children(node);
        stack.extend(children.into_iter().rev());
    }
    None
}

/// The text of the declaration that starts at byte `start` of `source`: the UTF-8 slice of
/// its node span, with no dedent. Doc comments and attributes outside the node stay out,
/// and so do a TypeScript method's sibling decorators. For a decorated Python function,
/// `start` may name the decorator or the `def`; either way the inner definition is used,
/// from `def` or `async def`. The outermost function-like node starting there wins.
///
/// `source` is a whole file, admitted under the checkout's source-size bound
/// (`max_file_bytes`), which `admitted_bytes` repeats so the reparse stays within it. The
/// method itself must be within [`MAX_METHOD_BYTES`] and [`MAX_METHOD_LINES`].
pub fn method_text(
    language: Language,
    source: &str,
    start: usize,
    admitted_bytes: u64,
) -> Result<&str, DeciderError> {
    if u64::try_from(source.len()).map_or(true, |len| len > admitted_bytes) {
        return Err(DeciderError::Bounds("source bytes"));
    }
    let tree = parse(language, source.as_bytes())?;
    let mut stack = vec![tree.root_node()];
    let mut found = None;
    while let Some(node) = stack.pop() {
        if node.start_byte() == start {
            if FUNCTIONS.contains(&node.kind()) && node.child_by_field_name("body").is_some() {
                found = Some(node);
                break;
            }
            if node.kind() == "decorated_definition" {
                found = node
                    .child_by_field_name("definition")
                    .filter(|inner| FUNCTIONS.contains(&inner.kind()));
                break;
            }
        }
        if node.start_byte() <= start && start < node.end_byte() {
            let children = named_children(node);
            stack.extend(children.into_iter().rev());
        }
    }
    let node = found.ok_or(DeciderError::Parse("no declaration starts there"))?;
    let text = &source[node.byte_range()];
    if text.len() > MAX_METHOD_BYTES {
        return Err(DeciderError::Bounds("method bytes"));
    }
    if text::splitlines(text).len() > MAX_METHOD_LINES {
        return Err(DeciderError::Bounds("method lines"));
    }
    Ok(text)
}

/// `parse_body`: the method parsed alone or in the reference's per-language wrapper, with
/// the number of wrapper lines before it. The first wrapper under which the function the
/// reference selects spans the whole method, apart from surrounding whitespace, is used.
/// When no wrapper gives such a parse, input holding more than one method, or anything
/// around it, is refused rather than segmented in part.
fn parse_body(language: Language, method: &str) -> Result<(Vec<u8>, Tree, usize), DeciderError> {
    let wrappers: &[(&str, &str)] = match language {
        Language::Java => &[("class Snippet {\n", "\n}"), ("", "")],
        Language::TypeScript | Language::Tsx | Language::JavaScript => &[
            ("", ""),
            ("class Snippet {\n", "\n}"),
            ("const handler = ", ";"),
        ],
        Language::Go => &[("package snippet\n", "\n"), ("", "")],
        Language::Rust | Language::Python => &[("", "")],
    };
    let lead = method.len() - method.trim_start().len();
    let trail = method.trim_end().len();
    let mut partial = false;
    for (prefix, suffix) in wrappers {
        let source = [prefix.as_bytes(), method.as_bytes(), suffix.as_bytes()].concat();
        let tree = parse(language, &source)?;
        if tree.root_node().has_error() {
            continue;
        }
        let Some(function) = first_function(tree.root_node()) else {
            continue;
        };
        if function.byte_range() != (prefix.len() + lead..prefix.len() + trail) {
            // A method can parse alone as something else, such as a call holding an arrow
            // followed by a block; a later wrapper may still parse it as one method.
            partial = true;
            continue;
        }
        return Ok((source, tree, prefix.matches('\n').count()));
    }
    Err(if partial {
        DeciderError::Index("input is more than one method")
    } else {
        DeciderError::Parse("no complete function or method")
    })
}

fn shape(node: Node<'_>) -> String {
    if node.kind() == "expression_statement"
        && let Some(first) = node.named_child(0)
    {
        return first.kind().to_owned();
    }
    node.kind().to_owned()
}

/// `relation`: a block's role under its owner.
fn relation(node: Node<'_>, owner: Option<Node<'_>>) -> &'static str {
    let Some(owner) = owner else {
        return "root";
    };
    let kind = node.kind();
    match kind {
        "else_clause" | "elif_clause" => return "alternate",
        "except_clause" | "catch_clause" => return "handler",
        "finally_clause" | "finally_block" => return "cleanup",
        _ if CLAUSES.contains(&kind) || kind == "match_arm" => return "case",
        _ => {}
    }
    let mut cur = node;
    let mut branch = "body";
    while cur != owner {
        let Some(parent) = cur.parent() else {
            break;
        };
        if CALLBACKS.contains(&parent.kind()) {
            return "callback";
        }
        for (field, role) in [
            ("alternative", "alternate"),
            ("consequence", "then"),
            ("value", "value"),
            ("initializer", "value"),
        ] {
            if parent.child_by_field_name(field) == Some(cur) {
                branch = role;
            }
        }
        cur = parent;
    }
    let parent_type = shape(owner);
    if matches!(
        parent_type.as_str(),
        "if_expression" | "if_statement" | "elif_clause"
    ) && branch == "body"
    {
        return "then";
    }
    match parent_type.as_str() {
        "else_clause" => "alternate",
        "catch_clause" | "except_clause" => "handler",
        "finally_clause" | "finally_block" => "cleanup",
        _ => branch,
    }
}

/// Parse `method` alone and return its candidate blocks (`diagram_syntax.extract`), the
/// header syntax of each (`method_evidence._symbols`), and its control and exit constructs.
pub(super) fn extract(language: Language, method: &str) -> Result<Extracted, DeciderError> {
    let (source, tree, offset) = parse_body(language, method)?;
    let body = first_function(tree.root_node())
        .and_then(|function| function.child_by_field_name("body"))
        .ok_or(DeciderError::Parse("no body"))?;
    let rust = language == Language::Rust;
    let mut walk = Walk {
        source: &source,
        offset,
        rust,
        out: Extracted {
            blocks: Vec::new(),
            symbols: Vec::new(),
            controls: Vec::new(),
            exits: Vec::new(),
        },
    };
    walk.visit(body, None, None)?;
    constructs(language, body, offset, &mut walk.out);
    Ok(walk.out)
}

struct Walk<'s> {
    source: &'s [u8],
    offset: usize,
    rust: bool,
    out: Extracted,
}

impl Walk<'_> {
    fn container(&self, kind: &str) -> bool {
        if self.rust {
            matches!(kind, "block" | "match_block")
        } else {
            BLOCKS.contains(&kind)
        }
    }

    fn region(&self, kind: &str) -> bool {
        if self.rust {
            RUST.contains(&kind)
        } else {
            BLOCKS.contains(&kind) || CLAUSES.contains(&kind) || CONTROL.contains(&kind)
        }
    }

    /// The first nested region on each path under `node`.
    fn nested<'t>(&self, node: Node<'t>, out: &mut Vec<Node<'t>>) {
        for child in named_children(node) {
            if self.region(child.kind()) {
                out.push(child);
            } else {
                self.nested(child, out);
            }
        }
    }

    fn visit(
        &mut self,
        node: Node<'_>,
        owner: Option<Node<'_>>,
        parent: Option<usize>,
    ) -> Result<(), DeciderError> {
        let kind = node.kind();
        if self.container(kind) {
            for child in named_children(node) {
                self.visit(child, owner, parent)?;
            }
            return Ok(());
        }
        if kind.contains("comment") || kind == "attribute_item" || kind == "empty_statement" {
            return Ok(());
        }
        let mut children = Vec::new();
        self.nested(node, &mut children);
        let end = children.first().map_or(node.end_byte(), Node::start_byte);
        let header = text::rstrip_bytes(&self.source[node.start_byte()..end]);
        if header.is_empty() {
            for child in children {
                self.visit(child, owner, parent)?;
            }
            return Ok(());
        }
        let header = std::str::from_utf8(header).map_err(|_| DeciderError::Parse("UTF-8"))?;
        let first = (node.start_position().row + 1)
            .checked_sub(self.offset)
            .ok_or(DeciderError::Parse("wrapper"))?;
        if self.out.blocks.len() == MAX_BLOCKS {
            return Err(DeciderError::Bounds("candidate blocks"));
        }
        let lines = header.matches('\n').count();
        self.out.blocks.push(SyntaxBlock {
            start: first,
            end: first + lines,
            parent,
            kind: kind.to_owned(),
            syntax: shape(node),
            role: relation(node, owner),
            parent_kind: owner.map_or_else(|| "method".to_owned(), shape),
            header: text::head(&text::collapse(header), 180).to_owned(),
        });
        self.out.symbols.push(symbols(self.source, node, end));
        let id = self.out.blocks.len() - 1;
        for child in children {
            self.visit(child, Some(node), Some(id))?;
        }
        Ok(())
    }
}

const NAMES: &[&str] = &[
    "identifier",
    "shorthand_property_identifier",
    "shorthand_property_identifier_pattern",
    "self",
    "this",
];
const MEMBER: &[&str] = &[
    "attribute",
    "field_expression",
    "field_access",
    "selector_expression",
    "member_expression",
];
const UPDATE: &[&str] = &[
    "augmented_assignment",
    "augmented_assignment_expression",
    "compound_assignment_expr",
    "inc_statement",
    "dec_statement",
    "update_expression",
];
const IGNORED_NAMES: &[&str] = &[
    "_", "self", "this", "nil", "null", "true", "false", "None", "Ok", "Err", "Some",
];

/// `_BIND`: the field holding the names a binding construct writes.
fn bind_field(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "let_declaration" | "let_condition" | "for_expression" | "match_arm" => "pattern",
        "variable_declarator"
        | "var_spec"
        | "const_spec"
        | "enhanced_for_statement"
        | "catch_formal_parameter" => "name",
        "assignment"
        | "augmented_assignment"
        | "assignment_expression"
        | "compound_assignment_expr"
        | "augmented_assignment_expression"
        | "assignment_statement"
        | "short_var_declaration"
        | "for_statement"
        | "for_in_statement"
        | "range_clause"
        | "for_in_clause" => "left",
        "as_pattern" => "alias",
        "catch_clause" => "parameter",
        _ => return None,
    })
}

/// `[\w$]+(?:\.[\w$]+)+` as a full match.
fn dotted(key: &str) -> bool {
    let mut parts = 0;
    for part in key.split('.') {
        if part.is_empty() || !part.chars().all(|c| c == '$' || text::is_word(c)) {
            return false;
        }
        parts += 1;
    }
    parts >= 2
}

/// `_symbols`: the names one header writes, reads and declares, skipping nested candidates.
fn symbols(source: &[u8], node: Node<'_>, end: usize) -> Symbols {
    let mut found = Symbols::default();
    visit_symbols(source, node, end, Flags::default(), &mut found);
    found.try_ = header_nodes(node, end)
        .iter()
        .any(|n| n.kind() == "try_expression");
    found
}

#[derive(Clone, Copy, Default)]
struct Flags {
    target: bool,
    declare: bool,
    read_back: bool,
}

fn visit_symbols(source: &[u8], n: Node<'_>, end: usize, flags: Flags, found: &mut Symbols) {
    if n.start_byte() >= end || n.kind().contains("comment") {
        return;
    }
    let typ = n.kind();
    if NAMES.contains(&typ) || MEMBER.contains(&typ) {
        let key = String::from_utf8_lossy(&source[n.byte_range()]).into_owned();
        if MEMBER.contains(&typ) {
            if let Some(base) = n.named_child(0) {
                visit_symbols(source, base, end, Flags::default(), found);
            }
            if !dotted(&key) {
                return;
            }
        }
        if IGNORED_NAMES.contains(&key.as_str()) {
            return;
        }
        if flags.target {
            found.defs.insert(key.clone());
            if flags.declare {
                found.local.insert(key.clone());
            }
        }
        if !flags.target || flags.read_back {
            found.reads.insert(key);
        }
        return;
    }
    if matches!(
        typ,
        "type_identifier"
            | "string_literal"
            | "string_content"
            | "scoped_identifier"
            | "integer_literal"
    ) {
        return;
    }
    let lhs = bind_field(typ).and_then(|field| n.child_by_field_name(field));
    let update = UPDATE.contains(&typ);
    for child in named_children(n) {
        if child.start_byte() >= end {
            break;
        }
        let skipped = match typ {
            "tuple_struct_pattern" | "struct_pattern" => n.child_by_field_name("type"),
            "method_invocation" => n.child_by_field_name("name"),
            "pair_pattern" => n.child_by_field_name("key"),
            _ => None,
        };
        if skipped == Some(child) {
            continue;
        }
        let is_left = Some(child) == lhs
            || matches!(typ, "inc_statement" | "dec_statement" | "update_expression");
        let declare = is_left && !update && !typ.contains("assignment");
        let next = Flags {
            target: flags.target || is_left,
            declare: flags.declare || declare,
            read_back: flags.read_back || (is_left && update),
        };
        visit_symbols(source, child, end, next, found);
    }
}

/// `_header_nodes`: every node under `n`, `n` included, that starts before `end`.
fn header_nodes(n: Node<'_>, end: usize) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        if node.start_byte() >= end {
            continue;
        }
        out.push(node);
        stack.extend(named_children(node));
    }
    out
}

/// The control and exit constructs the reference's frontends report, by their syntax
/// counterparts: control constructs with their line span and exits with their first line.
fn constructs(language: Language, body: Node<'_>, offset: usize, out: &mut Extracted) {
    let line = |row: usize| (row + 1).saturating_sub(offset);
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        let control = match language {
            Language::Rust => {
                matches!(
                    kind,
                    "if_expression"
                        | "while_expression"
                        | "match_expression"
                        | "match_arm"
                        | "for_expression"
                        | "loop_expression"
                        | "closure_expression"
                ) || (kind == "let_declaration"
                    && node.child_by_field_name("alternative").is_some())
            }
            Language::Java => matches!(
                kind,
                "if_statement"
                    | "for_statement"
                    | "enhanced_for_statement"
                    | "while_statement"
                    | "do_statement"
                    | "switch_expression"
                    | "switch_block_statement_group"
                    | "switch_rule"
                    | "try_statement"
                    | "try_with_resources_statement"
                    | "catch_clause"
                    | "synchronized_statement"
                    | "ternary_expression"
            ),
            Language::TypeScript | Language::Tsx | Language::JavaScript => matches!(
                kind,
                "if_statement"
                    | "for_statement"
                    | "for_in_statement"
                    | "while_statement"
                    | "switch_statement"
                    | "switch_case"
                    | "switch_default"
                    | "ternary_expression"
                    | "try_statement"
                    | "catch_clause"
                    | "arrow_function"
                    | "function_expression"
            ),
            Language::Python => matches!(
                kind,
                "if_statement"
                    | "elif_clause"
                    | "while_statement"
                    | "for_statement"
                    | "try_statement"
                    | "except_clause"
                    | "with_statement"
                    | "match_statement"
                    | "conditional_expression"
                    | "lambda"
            ),
            Language::Go => matches!(
                kind,
                "if_statement"
                    | "expression_switch_statement"
                    | "type_switch_statement"
                    | "expression_case"
                    | "type_case"
                    | "default_case"
                    | "for_statement"
                    | "select_statement"
                    | "communication_case"
            ),
        };
        let exit = match language {
            Language::Rust => matches!(
                kind,
                "return_expression" | "break_expression" | "continue_expression" | "try_expression"
            ),
            Language::Java => matches!(
                kind,
                "return_statement"
                    | "break_statement"
                    | "continue_statement"
                    | "throw_statement"
                    | "yield_statement"
            ),
            Language::TypeScript | Language::Tsx | Language::JavaScript => matches!(
                kind,
                "return_statement" | "break_statement" | "continue_statement" | "throw_statement"
            ),
            Language::Python => {
                matches!(kind, "return_statement" | "raise_statement" | "yield")
            }
            Language::Go => matches!(
                kind,
                "return_statement"
                    | "break_statement"
                    | "continue_statement"
                    | "goto_statement"
                    | "fallthrough_statement"
            ),
        };
        if control {
            out.controls.push((
                line(node.start_position().row),
                line(node.end_position().row),
            ));
        }
        if exit {
            out.exits.push(line(node.start_position().row));
        }
        stack.extend(named_children(node));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(language: Language, method: &str) -> Vec<(usize, usize, Option<usize>, String)> {
        extract(language, method)
            .unwrap()
            .blocks
            .into_iter()
            .map(|b| (b.start, b.end, b.parent, b.header))
            .collect()
    }

    #[test]
    fn rust_blocks_follow_the_v1_rule() {
        let method = "fn run(x: u32) -> u32 {\n    // note\n    let y = x + 1;\n    if y > 2 {\n        return y;\n    }\n    match y {\n        0 => 1,\n        _ => {\n            y\n        }\n    }\n}";
        let found = blocks(Language::Rust, method);
        assert_eq!(
            found,
            vec![
                (3, 3, None, "let y = x + 1;".to_owned()),
                (4, 4, None, "if y > 2".to_owned()),
                (5, 5, Some(1), "return y;".to_owned()),
                (7, 7, None, "match y".to_owned()),
                (8, 8, Some(3), "0 => 1,".to_owned()),
                (9, 9, Some(3), "_ =>".to_owned()),
                (10, 10, Some(5), "y".to_owned()),
            ]
        );
        let extracted = extract(Language::Rust, method).unwrap();
        let roles: Vec<_> = extracted.blocks.iter().map(|b| b.role).collect();
        assert_eq!(
            roles,
            ["root", "root", "then", "root", "case", "case", "value"]
        );
        assert_eq!(extracted.blocks[4].parent_kind, "match_expression");
    }

    #[test]
    fn java_methods_parse_inside_a_class_wrapper() {
        let method = "public int run(int x) {\n  if (x > 0) {\n    return x;\n  } else {\n    throw new IllegalStateException();\n  }\n}";
        let extracted = extract(Language::Java, method).unwrap();
        let found: Vec<_> = extracted
            .blocks
            .iter()
            .map(|b| (b.start, b.syntax.as_str(), b.role, b.parent))
            .collect();
        assert_eq!(
            found,
            vec![
                (2, "if_statement", "root", None),
                (3, "return_statement", "then", Some(0)),
                (5, "throw_statement", "alternate", Some(0)),
            ]
        );
    }

    #[test]
    fn headers_collapse_whitespace_and_truncate_to_180_characters() {
        let long = "x".repeat(200);
        let method = format!("def f():\n    call(   a,\n        b)\n    y = '{long}'\n");
        let extracted = extract(Language::Python, &method).unwrap();
        assert_eq!(extracted.blocks[0].header, "call( a, b)");
        assert_eq!((extracted.blocks[0].start, extracted.blocks[0].end), (2, 3));
        assert_eq!(extracted.blocks[1].header.chars().count(), 180);
    }

    #[test]
    fn method_text_is_the_declaration_node_span() {
        let at = |source: &str, needle: &str| source.find(needle).unwrap();
        let admitted = 2 * 1024 * 1024;
        let source = "impl A {\n    /// Docs.\n    #[inline]\n    pub fn run(&self) -> u32 {\n        1\n    }\n}\n";
        assert_eq!(
            method_text(Language::Rust, source, at(source, "pub fn"), admitted).unwrap(),
            "pub fn run(&self) -> u32 {\n        1\n    }"
        );
        let python = "class A:\n    @cached\n    async def run(self):\n        return 1\n";
        let inner = "async def run(self):\n        return 1";
        assert_eq!(
            method_text(Language::Python, python, at(python, "async"), admitted).unwrap(),
            inner
        );
        assert_eq!(
            method_text(Language::Python, python, at(python, "@cached"), admitted).unwrap(),
            inner
        );
        let ts = "class A {\n  @Get()\n  run(): number {\n    return 1;\n  }\n}\n";
        assert_eq!(
            method_text(Language::TypeScript, ts, at(ts, "run()"), admitted).unwrap(),
            "run(): number {\n    return 1;\n  }"
        );
        assert!(method_text(Language::Rust, source, at(source, "#[inline]"), admitted).is_err());
    }

    #[test]
    fn method_text_selects_the_declaration_by_its_start_byte() {
        let line = "fn first() { a(); } fn second() { b(); }";
        let second = line.find("fn second").unwrap();
        assert_eq!(
            method_text(Language::Rust, line, second, 1024).unwrap(),
            "fn second() { b(); }"
        );
        assert_eq!(
            method_text(Language::Rust, line, 0, 1024).unwrap(),
            "fn first() { a(); }"
        );
    }

    #[test]
    fn input_holding_more_than_one_method_is_refused() {
        let line = "fn first() { a(); } fn second() { b(); }";
        assert_eq!(
            extract(Language::Rust, line).err(),
            Some(DeciderError::Index("input is more than one method"))
        );
        assert_eq!(
            extract(Language::Python, "x = 1\ndef f():\n    return x\n").err(),
            Some(DeciderError::Index("input is more than one method"))
        );
        // Surrounding whitespace is not more than the method.
        assert!(extract(Language::Rust, "\n  fn only() { a(); }\n\n").is_ok());
    }

    #[test]
    fn a_method_whose_body_starts_on_the_next_line_parses_in_a_later_wrapper() {
        let class = "class Demo {\n  run(cb = () => 1)\n  { return cb(); }\n}\n";
        let start = class.find("run(").unwrap();
        for language in [Language::TypeScript, Language::JavaScript] {
            let method = method_text(language, class, start, 1024).unwrap();
            assert_eq!(method, "run(cb = () => 1)\n  { return cb(); }");
            let extracted = extract(language, method).unwrap();
            let found: Vec<_> = extracted
                .blocks
                .iter()
                .map(|b| (b.start, b.header.as_str()))
                .collect();
            assert_eq!(found, [(2, "return cb();")], "{language:?}");
        }
    }

    #[test]
    fn method_text_holds_spans_and_sources_to_their_bounds() {
        let body = "    let a = 1;\n".repeat(2300);
        let source = format!("fn big() {{\n{body}}}\n");
        assert!(source.len() > MAX_METHOD_BYTES);
        assert_eq!(
            method_text(Language::Rust, &source, 0, 1 << 20).err(),
            Some(DeciderError::Bounds("method bytes"))
        );
        let tall = format!("fn tall() {{\n{}}}\n", "a();\n".repeat(MAX_METHOD_LINES));
        assert_eq!(
            method_text(Language::Rust, &tall, 0, 1 << 20).err(),
            Some(DeciderError::Bounds("method lines"))
        );
        let small = "fn f() { a(); }";
        assert_eq!(
            method_text(Language::Rust, small, 0, 8).err(),
            Some(DeciderError::Bounds("source bytes"))
        );
    }

    #[test]
    fn segmentation_stops_at_the_first_block_past_the_bound() {
        let at_bound = format!("fn f() {{\n{}}}", "a();\n".repeat(MAX_BLOCKS));
        assert_eq!(
            extract(Language::Rust, &at_bound).unwrap().blocks.len(),
            MAX_BLOCKS
        );
        let over = format!("fn f() {{\n{}}}", "a();\n".repeat(MAX_BLOCKS + 1));
        assert_eq!(
            extract(Language::Rust, &over).err(),
            Some(DeciderError::Bounds("candidate blocks"))
        );
    }

    #[test]
    fn tsx_methods_parse_with_the_tsx_grammar() {
        let method = "function render() {\n  return <div />;\n}";
        assert!(extract(Language::TypeScript, method).is_err());
        let extracted = extract(Language::Tsx, method).unwrap();
        assert_eq!(extracted.blocks.len(), 1);
        let file = "export function render() {\n  return <div />;\n}\n";
        let start = file.find("function").unwrap();
        assert_eq!(
            method_text(Language::Tsx, file, start, 1024).unwrap(),
            method
        );
    }

    #[test]
    fn unparsable_methods_are_typed_failures() {
        assert!(matches!(
            extract(Language::Rust, "fn broken( {"),
            Err(DeciderError::Parse(_))
        ));
        let deep = format!("fn f() {{ {}1{} }}", "(".repeat(400), ")".repeat(400));
        assert!(matches!(
            extract(Language::Rust, &deep),
            Err(DeciderError::Bounds("syntax depth"))
        ));
    }
}
