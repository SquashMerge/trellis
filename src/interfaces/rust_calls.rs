//! Rust client calls (#858, #1274): `reqwest`, `ureq` and `hyper` requests whose URL is a
//! literal, a `format!` with a readable path, or a same-document string constant. Anything
//! else is an unreadable path. Rules read a call only when its crate is a proved external
//! package of the document's own crate ([`proved`], [`extract`]); #788 readers show every
//! call.
use super::calls::client_segments;
use super::{CallRole, ClientCall, LineIndex, charge, comment, test_span, under_test_support};
use crate::native_evidence::Range;
use crate::references::{DocumentInput, RustCrates, callers::Callers, walk, work::Work};
use anyhow::Result;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

/// The client crates read, by the name their own Cargo package and extern prelude name share.
pub(super) const CRATES: [&str; 3] = ["reqwest", "ureq", "hyper"];
/// The methods a Rust client call can name (#1274): `TRACE` is read, `CONNECT` is not.
const METHODS: [&str; 8] = [
    "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "TRACE",
];
/// The request builders of a `reqwest` client that take only the URL.
const BUILDERS: [&str; 6] = ["get", "post", "put", "delete", "patch", "head"];
/// The `ureq` free functions and agent methods that take only the URL (ureq 2 and 3), and
/// the `hyper::Request` constructors that do. `connect` is a call with no readable method.
const URL_BUILDERS: [&str; 9] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "connect",
];
/// The free functions that send a `GET`.
const FREE: [&str; 2] = ["reqwest::get", "reqwest::blocking::get"];
/// Stands for a substitution while a URL is assembled.
pub(super) const UNKNOWN: char = '\0';

/// A client crate's type, as a document names it (#1274).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    /// `reqwest::Client` or `reqwest::blocking::Client`.
    Reqwest,
    /// `ureq::Agent`.
    Agent,
    /// `ureq::AgentBuilder` (ureq 2).
    AgentBuilder,
    /// `hyper::Request`, whose builder chains are read; never a receiver.
    Request,
}

impl Type {
    /// The crate whose proof the type needs.
    fn krate(self) -> &'static str {
        match self {
            Self::Reqwest => "reqwest",
            Self::Agent | Self::AgentBuilder => "ureq",
            Self::Request => "hyper",
        }
    }
}

/// The types a top-level import names, by crate and the imported name's last segment.
const IMPORTED: [(&str, &str, Type); 4] = [
    ("reqwest", "Client", Type::Reqwest),
    ("ureq", "Agent", Type::Agent),
    ("ureq", "AgentBuilder", Type::AgentBuilder),
    ("hyper", "Request", Type::Request),
];
/// The types written as full paths.
const PATHS: [(&str, Type); 6] = [
    ("reqwest::Client", Type::Reqwest),
    ("reqwest::blocking::Client", Type::Reqwest),
    ("ureq::Agent", Type::Agent),
    ("ureq::AgentBuilder", Type::AgentBuilder),
    ("hyper::Request", Type::Request),
    ("hyper::http::Request", Type::Request),
];

/// The proved-identity gate of rule sites (#1274), what one call decides of it (owner ruling
/// 2026-12-03: rules only, so #788 readers still show an unproved call): whether the client
/// crate `name` is, at `call` in `doc`, the external package of that name. Trellis does not
/// resolve Rust names here; it withholds the proof whenever the binding is not decided
/// (supervisor ruling 2026-12-04). The document's crate, reached through a proved module
/// chain, must be proved to be of edition 2018 or later, where a path's first segment starts
/// in its own scope and the extern prelude comes after it, and must bind the package by its
/// own manifest (#1265). No scope around the call may hold a glob import that could bring
/// another module of the name into scope ([`Scan::globs`]). [`extract`] then withholds the
/// proof from every call of a crate that spells the name anywhere it could bind it
/// ([`Scan::spelled`]).
fn proved(
    crates: &RustCrates,
    doc: &DocumentInput,
    name: &str,
    call: Node<'_>,
    globs: &BTreeSet<usize>,
) -> bool {
    crates.root(&doc.key).is_some_and(|(_, modern)| modern)
        && crates.binds(&doc.key, name)
        && !std::iter::successors(call.parent(), Node::parent)
            .any(|scope| globs.contains(&scope.id()))
}

/// A method as a builder names it, after uppercasing: `None` for `connect`.
fn builder_method(name: &str) -> Option<&'static str> {
    let upper = name.to_ascii_uppercase();
    METHODS.iter().copied().find(|method| *method == upper)
}

/// The client calls of every production Rust document, and with `keep_tests` (#1273) the
/// test calls too, each with its role. `crates` proves each call's crate ([`proved`]). A
/// crate-wide part of that proof (#1274) reads every document of the crate that spells a
/// client crate's name, read for its calls or not: a call is not proved when any of them
/// spells its crate's name where the name could bind something else ([`Scan::spelled`]).
pub(super) fn extract(
    snapshot: &crate::references::Snapshot,
    crates: &RustCrates,
    keep_tests: bool,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<ClientCall>> {
    let mut found = Vec::new();
    // The client crate names each crate may bind otherwise, by source set and crate root.
    let mut spelled: BTreeMap<(&str, &str), BTreeSet<&'static str>> = BTreeMap::new();
    for doc in &snapshot.documents {
        check()?;
        if !candidate(doc) {
            continue;
        }
        let read = reads(snapshot, doc, keep_tests);
        let root = crates
            .root(&doc.key)
            .map(|(root, _)| (doc.key.source_set_id.as_str(), root));
        if !read && root.is_none() {
            continue;
        }
        if snapshot.evidence_gaps.contains_key(&doc.key) {
            // Never read: every client crate name it spells may bind something else.
            if let Some(root) = root {
                spelled.entry(root).or_default().extend(
                    CRATES
                        .into_iter()
                        .filter(|name| doc.file.text.contains(name)),
                );
            }
            continue;
        }
        charge(work, doc.file.text.len())?;
        let tree = super::parse(doc, &tree_sitter_rust::LANGUAGE.into(), check)?;
        let scan = scan(&doc.file.text, tree.root_node(), check)?;
        if let Some(root) = root {
            spelled.entry(root).or_default().extend(&scan.spelled);
        }
        if read {
            collect(
                doc,
                tree.root_node(),
                crates,
                &scan.globs,
                keep_tests,
                &mut found,
                work,
                check,
            )?;
        }
    }
    Ok(found
        .into_iter()
        .map(|(mut call, name)| {
            let source_set = call.document.source_set_id.as_str();
            call.proved &= crates.root(&call.document).is_some_and(|(root, _)| {
                !spelled
                    .get(&(source_set, root))
                    .is_some_and(|names| names.contains(name))
            });
            call
        })
        .collect())
}

/// What `extract` reads of `crates` (#1315, #1274): the crate root, edition proof and bound
/// client crates of each document it may scan ([`candidate`]).
pub(super) fn proof_inputs(snapshot: &crate::references::Snapshot, crates: &RustCrates) -> String {
    let mut inputs = String::new();
    for doc in snapshot.documents.iter().filter(|doc| candidate(doc)) {
        if let Some((root, modern)) = crates.root(&doc.key) {
            inputs.push_str(&format!(
                "{}\0{}\0{root}\0{modern}",
                doc.key.source_set_id, doc.key.path
            ));
            for name in CRATES {
                if crates.binds(&doc.key, name) {
                    inputs.push_str(&format!("\0{name}"));
                }
            }
            inputs.push('\n');
        }
    }
    inputs
}

/// What one document's syntax does to the client crates' names (#1274), read over its whole
/// tree, parse errors included, without the walk's bounds.
#[derive(Default)]
struct Scan {
    /// The client crate names the document spells anywhere but as the first segment of a
    /// path ([`path_root`]) or the crate of an `extern crate`, or inside a parse error: an
    /// item, an import or alias, a grouped `self`, a parameter or anything else that may
    /// bind the name. Raw identifiers count by their name.
    spelled: BTreeSet<&'static str>,
    /// The scopes, by node id, that hold a glob import which could bring a module of a
    /// client crate's name into scope: any glob but one into `std`, `core` or `alloc`, or an
    /// inline module's `use super::*`, whose source is the module around it, itself read.
    globs: BTreeSet<usize>,
}

/// Reads one document's [`Scan`].
fn scan(source: &str, root: Node<'_>, check: &mut impl FnMut() -> Result<()>) -> Result<Scan> {
    let mut scan = Scan::default();
    let mut cursor = root.walk();
    loop {
        check()?;
        let node = cursor.node();
        let mut descend = true;
        if node.is_error() {
            let text = source.get(node.byte_range()).unwrap_or(source);
            scan.spelled
                .extend(CRATES.into_iter().filter(|name| text.contains(name)));
            descend = false;
        } else {
            match node.kind() {
                "identifier" | "type_identifier" => {
                    let text = source.get(node.byte_range()).unwrap_or("");
                    let text = text.strip_prefix("r#").unwrap_or(text);
                    if let Some(name) = CRATES.into_iter().find(|name| *name == text)
                        && !path_root(node, source)
                    {
                        scan.spelled.insert(name);
                    }
                }
                "use_declaration" if !standard_glob(node, source) && has_glob(node) => {
                    scan.globs.extend(node.parent().map(|scope| scope.id()));
                }
                _ => {}
            }
        }
        if descend && cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok(scan);
            }
        }
    }
}

/// Whether an identifier is where a client crate's name names the crate and binds nothing:
/// the first segment of a `use` path followed by `::`, the first segment of any other path
/// (`ureq::get`, `::ureq::get`), a name followed by `::` in a macro's tokens, or the crate of
/// an `extern crate`.
fn path_root(node: Node<'_>, source: &str) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let mut tree = parent;
    while matches!(
        tree.kind(),
        "scoped_identifier" | "scoped_use_list" | "use_list" | "use_as_clause" | "use_wildcard"
    ) {
        match tree.parent() {
            Some(up) => tree = up,
            None => break,
        }
    }
    if tree.kind() == "use_declaration" {
        let Some(argument) = tree.child_by_field_name("argument") else {
            return false;
        };
        let written = source.get(argument.byte_range()).unwrap_or("");
        let lead = written.len()
            - written
                .trim_start_matches(|c: char| c == ':' || c.is_whitespace())
                .len();
        return node.start_byte() == argument.start_byte() + lead
            && source
                .get(node.end_byte()..)
                .is_some_and(|rest| rest.trim_start().starts_with("::"));
    }
    match parent.kind() {
        "scoped_identifier" | "scoped_type_identifier" => parent
            .child_by_field_name("path")
            .is_none_or(|path| path.id() == node.id()),
        "token_tree" | "token_tree_pattern" => {
            node.next_sibling().is_some_and(|next| next.kind() == "::")
                && node.prev_sibling().is_none_or(|prev| prev.kind() != "::")
        }
        "extern_crate_declaration" => parent
            .child_by_field_name("name")
            .is_some_and(|name| name.id() == node.id()),
        _ => false,
    }
}

/// Whether a `use` declaration imports a glob.
fn has_glob(declaration: Node<'_>) -> bool {
    let mut stack = vec![declaration];
    while let Some(node) = stack.pop() {
        if node.kind() == "use_wildcard" {
            return true;
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    false
}

/// Whether every glob a `use` declaration imports leaves the client crates' names alone: a
/// path into `std`, `core` or `alloc`, or an inline module's `use super::*`, which reads the
/// module around it, whose own globs are then around the same calls.
fn standard_glob(declaration: Node<'_>, source: &str) -> bool {
    let Some(argument) = declaration.child_by_field_name("argument") else {
        return false;
    };
    let written: String = source
        .get(argument.byte_range())
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let written = written.trim_start_matches("::");
    ["std::", "core::", "alloc::"]
        .iter()
        .any(|standard| written.starts_with(standard))
        || (written == "super::*"
            && declaration
                .parent()
                .filter(|list| list.kind() == "declaration_list")
                .and_then(|list| list.parent())
                .is_some_and(|module| module.kind() == "mod_item"))
}

/// Whether `extract` reads this document.
pub(super) fn reads(
    snapshot: &crate::references::Snapshot,
    doc: &DocumentInput,
    keep_tests: bool,
) -> bool {
    candidate(doc)
        && !snapshot.evidence_gaps.contains_key(&doc.key)
        && (keep_tests || !super::test_file(doc))
}

/// Whether a Rust document can make client calls, or bind a client crate's name: it spells
/// one.
pub(super) fn candidate(doc: &DocumentInput) -> bool {
    doc.key.language == "rust" && CRATES.iter().any(|name| doc.file.text.contains(name))
}

/// The client calls of one document, in source order, each with its crate. `undecided` are
/// the document's [`Scan::globs`].
#[allow(clippy::too_many_arguments)]
fn collect(
    doc: &DocumentInput,
    root: Node<'_>,
    crates: &RustCrates,
    undecided: &BTreeSet<usize>,
    keep_tests: bool,
    found: &mut Vec<(ClientCall, &'static str)>,
    work: &mut Work,
    check: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let document = Document {
        source: &doc.file.text,
        constants: BTreeMap::new(),
        clients: BTreeMap::new(),
        fields: BTreeMap::new(),
        bindings: BTreeMap::new(),
        globs: Vec::new(),
    };
    // A name declared more than once anywhere may be shadowed, so it is never read. Only a
    // top-level declaration is read, and only from outside every inline module. Every
    // identifier under an import or a binding pattern counts as another declaration
    // (#867 review): a local `use .. as NAME` hides the outer item.
    let mut constants: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut bound: BTreeSet<&str> = BTreeSet::new();
    let mut local_glob = false;
    let mut modules = Vec::new();
    let mut sites = Vec::new();
    // How often each type-namespace name is declared anywhere in the document, and the
    // names a top-level `use reqwest::..` gives the client (#910, precision over recall).
    let mut declared: BTreeMap<&str, usize> = BTreeMap::new();
    let mut imported = BTreeMap::new();
    let mut fields: BTreeMap<&str, (usize, Option<Type>, Option<&str>)> = BTreeMap::new();
    let mut globs = Vec::new();
    let mut top_glob = false;
    let mut field_nodes = Vec::new();
    let mut bindings: BTreeMap<&str, Vec<Node<'_>>> = BTreeMap::new();
    walk(root, check, &mut |node, check| {
        let binding = match node.kind() {
            "use_declaration" | "closure_parameters" => Some(node),
            "parameter" | "let_declaration" | "match_arm" | "for_expression" | "let_condition" => {
                node.child_by_field_name("pattern")
            }
            _ => None,
        };
        if let Some(binding) = binding {
            // A glob below the top level may bind any name. A top-level glob is shadowed by
            // the top-level constant itself, as an item shadows a glob import.
            let local = node.kind() == "use_declaration"
                && node.parent().is_some_and(|parent| parent.id() != root.id());
            walk(binding, check, &mut |inner, _| {
                match inner.kind() {
                    // Every name the pattern binds, a shorthand field (`Slot { c }`) too.
                    "identifier" | "shorthand_field_identifier" => {
                        bound.insert(document.text(inner));
                        bindings
                            .entry(document.text(inner))
                            .or_default()
                            .push(binding);
                    }
                    "use_wildcard" if local => {
                        local_glob = true;
                        globs.push(binding.byte_range());
                    }
                    "use_wildcard" => top_glob = true,
                    _ => {}
                }
                Ok(false)
            })?;
        }
        let kind = node.kind();
        // An item also binds its name for the locals of a function that holds it: a block's
        // `const c` hides a parameter `c`.
        if kind.ends_with("_item")
            && let Some(name) = node.child_by_field_name("name")
        {
            *declared.entry(document.text(name)).or_default() += 1;
            bindings.entry(document.text(name)).or_default().push(node);
        }
        match kind {
            "mod_item" => modules.push(node.byte_range()),
            "use_declaration" => {
                let top = node.parent().is_some_and(|parent| parent.id() == root.id());
                for (name, client) in document.imports(node) {
                    *declared.entry(name).or_default() += 1;
                    if let (Some(client), true) = (client, top) {
                        imported.insert(name, client);
                    }
                }
            }
            // `extern crate a as b;` binds `b` (#1274); `extern crate a;` binds `a` to itself.
            "extern_crate_declaration" => {
                let name = node.child_by_field_name("name").map(|n| document.text(n));
                if let Some(alias) = node.child_by_field_name("alias").map(|n| document.text(n))
                    && name != Some(alias)
                {
                    *declared.entry(alias).or_default() += 1;
                }
            }
            // Every name anywhere in a generic parameter list, bounds included.
            "type_parameters" => {
                walk(node, check, &mut |inner, _| {
                    if matches!(inner.kind(), "identifier" | "type_identifier") {
                        *declared.entry(document.text(inner)).or_default() += 1;
                    }
                    Ok(false)
                })?;
            }
            "field_declaration" => field_nodes.push(node),
            "const_item" | "static_item" => {
                let name = node.child_by_field_name("name").map(|n| document.text(n));
                let value = node
                    .child_by_field_name("value")
                    .filter(|_| node.parent().is_some_and(|parent| parent.id() == root.id()))
                    .and_then(|value| document.literal(value));
                if let Some(name) = name {
                    constants
                        .entry(name.to_owned())
                        .and_modify(|seen| *seen = None)
                        .or_insert(value);
                }
            }
            "call_expression" => sites.push(node),
            _ => {}
        }
        Ok(false)
    })?;
    // An imported client name counts only when nothing else in the document declares it,
    // and no glob below the top level may bring in another type of that name.
    let document = Document {
        clients: imported
            .into_iter()
            .filter(|(name, _)| !local_glob && declared.get(name) == Some(&1))
            .collect(),
        ..document
    };
    // A field counts only when it is the one field of that name in the document, declared
    // with the client type by a top-level struct whose name the document declares once and
    // never imports, in a document with no top-level glob import (#921 review): a top-level
    // glob or a module could make the impl's name another type. A glob inside a nested
    // module cannot, since names never resolve outward from a child module.
    for field in field_nodes {
        if let Some(name) = field.child_by_field_name("name") {
            let client = field
                .child_by_field_name("type")
                .and_then(|ty| document.client_type(ty));
            let owner = field
                .parent()
                .and_then(|list| list.parent())
                .filter(|item| item.kind() == "struct_item" && top_level(*item))
                .and_then(|item| item.child_by_field_name("name"))
                .map(|owner| document.text(owner));
            let entry = fields
                .entry(document.text(name))
                .or_insert((0, client, owner));
            entry.0 += 1;
        }
    }
    let document = Document {
        fields: fields
            .into_iter()
            .filter_map(|(name, (count, client, owner))| {
                let owner = owner.filter(|owner| !top_glob && declared.get(owner) == Some(&1))?;
                let client = client.filter(|client| *client != Type::Request)?;
                (count == 1).then_some((name, (owner, client)))
            })
            .collect(),
        bindings,
        globs,
        constants: constants
            .into_iter()
            .filter(|(name, _)| !local_glob && !bound.contains(name.as_str()))
            .filter_map(|(name, value)| Some((name, value?)))
            .collect(),
        ..document
    };
    let lines = LineIndex::new(document.source);
    let test_doc = super::test_file(doc);
    let callers = Callers::new(doc, check)?;
    let mut calls = Vec::new();
    for node in sites {
        check()?;
        let range = Range {
            start: node.start_byte(),
            end: node.end_byte(),
        };
        if node.has_error() {
            continue;
        }
        let role = if test_doc || test_span(doc, &range) {
            CallRole::Test
        } else if under_test_support(node, document.source) {
            CallRole::TestSupport
        } else {
            CallRole::Production
        };
        if role != CallRole::Production && !keep_tests {
            continue;
        }
        let request = match document.request(node) {
            Some(request) => Some(request),
            None => document.hyper(node, check)?,
        };
        let Some((krate, method, url)) = request else {
            continue;
        };
        let visible = !modules
            .iter()
            .any(|module| module.start <= range.start && range.end <= module.end);
        let template = document.url(url, visible, work, check)?;
        let call_id = doc
            .calls
            .iter()
            .find(|call| call.range == range)
            .map(|call| call.id.clone());
        let (caller, caller_reason) = callers.get(call_id.as_deref(), &range);
        calls.push((
            ClientCall {
                prefix: super::ClientPrefix::Written,
                method: method.map(str::to_owned),
                segments: template.as_deref().map(client_segments),
                path_template: template,
                document: doc.key.clone(),
                lines: lines.lines(&range),
                caller,
                caller_reason,
                other_method: None,
                proved: proved(crates, doc, krate, node, undecided),
                role,
                call_id,
                range,
            },
            krate,
        ));
    }
    calls.sort_by_key(|(call, _)| (call.range.start, call.range.end));
    found.extend(calls);
    Ok(())
}

struct Document<'a> {
    source: &'a str,
    /// Same-document `const` and `static` strings, each name declared once.
    constants: BTreeMap<String, String>,
    /// The names a top-level import of a client crate gives a client type that nothing else
    /// in the document declares, with that type.
    clients: BTreeMap<&'a str, Type>,
    /// The field names declared once in the document, with a client type, each with the
    /// struct that declares it and that type.
    fields: BTreeMap<&'a str, (&'a str, Type)>,
    /// Every pattern that binds each name: a parameter, `let`, closure parameter, `match`,
    /// `if let`, `while let` or `for` pattern, an import, or a named item.
    bindings: BTreeMap<&'a str, Vec<Node<'a>>>,
    /// The byte ranges of the glob imports below the top level.
    globs: Vec<std::ops::Range<usize>>,
}

impl<'a> Document<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn named_children(node: Node<'a>) -> Vec<Node<'a>> {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|child| !comment(*child))
            .collect()
    }

    fn arguments(call: Node<'a>) -> Vec<Node<'a>> {
        call.child_by_field_name("arguments")
            .map(Self::named_children)
            .unwrap_or_default()
    }

    /// A string literal with no escapes.
    fn literal(&self, node: Node<'a>) -> Option<String> {
        if !matches!(node.kind(), "string_literal" | "raw_string_literal") {
            return None;
        }
        let mut text = String::new();
        for child in Self::named_children(node) {
            if child.kind() != "string_content" {
                return None;
            }
            text.push_str(self.text(child));
        }
        (!text.contains(UNKNOWN)).then_some(text)
    }

    /// The crate, method and URL argument of a `reqwest` or `ureq` request. The method is
    /// `None` when it cannot be read.
    fn request(&self, call: Node<'a>) -> Option<(&'static str, Option<&'static str>, Node<'a>)> {
        let function = call.child_by_field_name("function")?;
        let arguments = Self::arguments(call);
        match function.kind() {
            "scoped_identifier" => {
                let path: String = self.text(function).split_whitespace().collect();
                let path = path.trim_start_matches("::");
                if FREE.contains(&path)
                    && let [url] = arguments[..]
                {
                    return Some(("reqwest", Some("GET"), url));
                }
                match (path.strip_prefix("ureq::")?, &arguments[..]) {
                    (builder, [url]) if URL_BUILDERS.contains(&builder) => {
                        Some(("ureq", builder_method(builder), *url))
                    }
                    ("request", [method, url]) => Some(("ureq", self.method(*method), *url)),
                    _ => None,
                }
            }
            "field_expression" => {
                let field = self.text(function.child_by_field_name("field")?);
                let client = self.client(function.child_by_field_name("value")?)?;
                let builders: &[&str] = match client {
                    Type::Reqwest => &BUILDERS,
                    Type::Agent => &URL_BUILDERS,
                    Type::AgentBuilder | Type::Request => return None,
                };
                match (field, &arguments[..]) {
                    (builder, [url]) if builders.contains(&builder) => {
                        Some((client.krate(), builder_method(builder), *url))
                    }
                    ("request", [method, url]) => {
                        Some((client.krate(), self.method(*method), *url))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A method argument (#1274): a path ending in `Method::M`, looked through `&`, or a string
    /// literal that is exactly one of the methods, uppercase as HTTP spells them. Anything
    /// else (`Method::from_bytes(..)`, `.parse()`, a variable) is `None`.
    fn method(&self, argument: Node<'a>) -> Option<&'static str> {
        if let Some(text) = self.literal(argument) {
            return METHODS.iter().copied().find(|method| *method == text);
        }
        let text: String = self.text(argument).split_whitespace().collect();
        let mut parts = text.trim_start_matches('&').rsplit("::");
        let last = parts.next()?;
        let method = METHODS.iter().copied().find(|method| *method == last)?;
        (parts.next() == Some("Method")).then_some(method)
    }

    /// The method and URI of a `hyper::Request` builder chain (#1274), read at the chain's
    /// outermost call: `Request::builder()` with its `.method(..)`, `GET` without one, and
    /// its `.uri(..)`; or `Request::get(uri)` and the other constructors, each a method. The
    /// last `.method(..)` or `.uri(..)` of the chain wins. A chain without a URI, such as a
    /// builder bound to a name and finished later, is not read.
    #[allow(clippy::type_complexity)]
    fn hyper(
        &self,
        call: Node<'a>,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<(&'static str, Option<&'static str>, Node<'a>)>> {
        if !outermost(call) {
            return Ok(None);
        }
        let mut method = None;
        let mut uri = None;
        let mut node = call;
        loop {
            check()?;
            match node.kind() {
                "call_expression" => {
                    let Some(function) = node.child_by_field_name("function") else {
                        return Ok(None);
                    };
                    let arguments = Self::arguments(node);
                    match function.kind() {
                        "field_expression" => {
                            let (Some(field), Some(value)) = (
                                function.child_by_field_name("field"),
                                function.child_by_field_name("value"),
                            ) else {
                                return Ok(None);
                            };
                            match (self.text(field), &arguments[..]) {
                                ("method", [argument]) if method.is_none() => {
                                    method = Some(self.method(*argument));
                                }
                                ("uri", [argument]) if uri.is_none() => uri = Some(*argument),
                                _ => {}
                            }
                            node = value;
                        }
                        "scoped_identifier" => {
                            let (Some(path), Some(name)) = (
                                function.child_by_field_name("path"),
                                function.child_by_field_name("name"),
                            ) else {
                                return Ok(None);
                            };
                            if self.client_type(path) != Some(Type::Request) {
                                return Ok(None);
                            }
                            let (made, written) = match (self.text(name), &arguments[..]) {
                                ("builder", []) => (Some("GET"), None),
                                (builder, [argument]) if URL_BUILDERS.contains(&builder) => {
                                    (builder_method(builder), Some(*argument))
                                }
                                _ => return Ok(None),
                            };
                            return Ok(uri
                                .or(written)
                                .map(|uri| ("hyper", method.unwrap_or(made), uri)));
                        }
                        _ => return Ok(None),
                    }
                }
                "try_expression" | "parenthesized_expression" => match node.named_child(0) {
                    Some(inner) => node = inner,
                    None => return Ok(None),
                },
                _ => return Ok(None),
            }
        }
    }

    /// Every name a `use` declaration binds, and the client type it names: a name rooted at
    /// a client crate whose imported item is that crate's client type (`Client`, or the
    /// alias of `Client as Http`, from `reqwest`). A glob binds no name it can be known by.
    fn imports(&self, declaration: Node<'a>) -> Vec<(&'a str, Option<Type>)> {
        let Some(argument) = declaration.child_by_field_name("argument") else {
            return Vec::new();
        };
        let path: String = self.text(argument).split_whitespace().collect();
        let path = path.trim_start_matches("::");
        let root = path.split("::").next().filter(|_| path.contains("::"));
        let client = |original: &str| {
            let last = original.rsplit("::").next().unwrap_or(original);
            IMPORTED
                .iter()
                .find(|(krate, name, _)| root == Some(*krate) && *name == last)
                .map(|(.., client)| *client)
        };
        let mut names = Vec::new();
        let mut stack = vec![argument];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "use_as_clause" => {
                    let original = node.child_by_field_name("path").map(|p| self.text(p));
                    if let Some(alias) = node.child_by_field_name("alias") {
                        names.push((self.text(alias), original.and_then(client)));
                    }
                }
                "scoped_identifier" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        let name = self.text(name);
                        names.push((name, client(name)));
                    }
                }
                "identifier" => {
                    let name = self.text(node);
                    names.push((name, client(name)));
                }
                // The path of `a::{..}` is a prefix; only its list binds.
                "scoped_use_list" => stack.extend(node.child_by_field_name("list")),
                _ => stack.extend(Self::named_children(node)),
            }
        }
        names
    }

    /// The client type a written type is, seen through references: a full path
    /// ([`PATHS`]), or a name a top-level import gives a client type and nothing else in the
    /// document declares.
    fn client_type(&self, ty: Node<'_>) -> Option<Type> {
        let mut ty = ty;
        while ty.kind() == "reference_type" {
            ty = ty.child_by_field_name("type")?;
        }
        let text: String = self.text(ty).split_whitespace().collect();
        let text = text.trim_start_matches("::");
        PATHS
            .iter()
            .find(|(path, _)| *path == text)
            .map(|(_, client)| *client)
            .or_else(|| self.clients.get(text).copied())
    }

    /// The client a receiver unambiguously is (#910): a `reqwest` client or a `ureq` agent.
    /// Precision wins over recall: a missed call is acceptable, a false one is not. The
    /// receiver is a constructor chain ([`Self::constructed`]); `self.<field>` inside a
    /// top-level `impl` of the top-level struct that declares the field, when that is the
    /// one field of its name in the document, has a client type, the struct's name is
    /// declared once and imported nowhere, and the document has no top-level glob import; or
    /// a name bound once in its function, by a parameter or `let` written with a client type,
    /// before the call. Its name says nothing.
    fn client(&self, receiver: Node<'a>) -> Option<Type> {
        match receiver.kind() {
            "identifier" => self.bound_client(receiver),
            "field_expression" => {
                let (owner, client) = *receiver
                    .child_by_field_name("field")
                    .and_then(|field| self.fields.get(self.text(field)))?;
                let value = receiver.child_by_field_name("value")?;
                (value.kind() == "self" && self.impl_type(receiver) == Some(owner))
                    .then_some(client)
            }
            _ => self.constructed(receiver),
        }
    }

    /// The type an enclosing top-level `impl` is for, as written, without its generic
    /// arguments (`impl Source<'_>` is for `Source`). An `impl` inside a module has none.
    fn impl_type(&self, node: Node<'a>) -> Option<&'a str> {
        let mut current = node.parent();
        while let Some(ancestor) = current {
            if ancestor.kind() == "impl_item" {
                if !top_level(ancestor) {
                    return None;
                }
                let mut ty = ancestor.child_by_field_name("type")?;
                if ty.kind() == "generic_type" {
                    ty = ty.child_by_field_name("type")?;
                }
                return Some(self.text(ty).trim());
            }
            current = ancestor.parent();
        }
        None
    }

    /// The client type of a name bound exactly once in its enclosing function, before the
    /// use, by a parameter or `let` written with that type. Any other binding of the name in
    /// the function (a rebinding, pattern, closure parameter, import or named item such as a
    /// block's `const`), or any glob import in the function, makes it ambiguous.
    fn bound_client(&self, name: Node<'a>) -> Option<Type> {
        let mut function = name.parent();
        while let Some(node) = function {
            if node.kind() == "function_item" {
                break;
            }
            function = node.parent();
        }
        let function = function?;
        let inside: Vec<_> = self
            .bindings
            .get(self.text(name))
            .into_iter()
            .flatten()
            .filter(|pattern| {
                function.start_byte() <= pattern.start_byte()
                    && pattern.end_byte() <= function.end_byte()
            })
            .collect();
        let glob = self
            .globs
            .iter()
            .any(|glob| function.start_byte() <= glob.start && glob.end <= function.end_byte());
        let [pattern] = inside[..] else {
            return None;
        };
        if glob {
            return None;
        }
        let binding = pattern.parent().filter(|_| {
            pattern.kind() == "identifier" && pattern.end_byte() <= name.start_byte()
        })?;
        if !matches!(binding.kind(), "parameter" | "let_declaration") {
            return None;
        }
        self.client_type(binding.child_by_field_name("type")?)
            .filter(|client| *client != Type::Request)
    }

    /// The client an expression yields by construction, from a client type
    /// ([`Self::client_type`]):
    /// - `reqwest`: `Client::new()`, or `Client::builder()`, any builder methods, `.build()`
    ///   and then `?`, `.unwrap()` or `.expect(..)`;
    /// - `ureq` (#1274): `ureq::agent()`, `Agent::new()`, `Agent::new_with_defaults()`,
    ///   `Agent::new_with_config(..)`, or `AgentBuilder::new()`, any builder methods and
    ///   `.build()`;
    ///
    /// each optionally followed by `.clone()`. Any other method may change the type, so the
    /// chain is then not a client.
    fn constructed(&self, expression: Node<'a>) -> Option<Type> {
        // The steps from the receiver back to the constructor.
        let mut steps = Vec::new();
        let mut node = expression;
        let (client, root) = loop {
            match node.kind() {
                "call_expression" => {
                    let function = node.child_by_field_name("function")?;
                    match function.kind() {
                        "field_expression" => {
                            steps.push(self.text(function.child_by_field_name("field")?));
                            node = function.child_by_field_name("value")?;
                        }
                        "scoped_identifier" => {
                            let path = function.child_by_field_name("path")?;
                            let name = self.text(function.child_by_field_name("name")?);
                            let written: String = self.text(path).split_whitespace().collect();
                            if written.trim_start_matches("::") == "ureq" && name == "agent" {
                                break (Type::Agent, "new");
                            }
                            break (self.client_type(path)?, name);
                        }
                        _ => return None,
                    }
                }
                "try_expression" => {
                    steps.push("?");
                    node = node.named_child(0)?;
                }
                "parenthesized_expression" => node = node.named_child(0)?,
                _ => return None,
            }
        };
        #[derive(PartialEq)]
        enum Made {
            Client,
            Builder,
            Built,
        }
        let (mut made, made_type) = match (client, root) {
            (Type::Reqwest, "new") => (Made::Client, Type::Reqwest),
            (Type::Reqwest, "builder") => (Made::Builder, Type::Reqwest),
            (Type::Agent, "new" | "new_with_defaults" | "new_with_config") => {
                (Made::Client, Type::Agent)
            }
            (Type::AgentBuilder, "new") => (Made::Builder, Type::Agent),
            _ => return None,
        };
        for step in steps.into_iter().rev() {
            made = match (made, step) {
                // A ureq 2 `AgentBuilder::build` returns the agent itself.
                (Made::Builder, "build") if made_type == Type::Agent => Made::Client,
                (Made::Builder, "build") => Made::Built,
                (Made::Builder, step) if step != "?" => Made::Builder,
                (Made::Built, "?" | "unwrap" | "expect") => Made::Client,
                (Made::Client, "clone") => Made::Client,
                _ => return None,
            };
        }
        (made == Made::Client).then_some(made_type)
    }

    /// A string constant declared once at the top of the document, when the call is outside
    /// every inline module and so sees it. Anything else is not read.
    fn constant(&self, name: &str, visible: bool) -> Option<&str> {
        visible
            .then(|| self.constants.get(name))
            .flatten()
            .map(String::as_str)
    }

    /// The path template of a URL argument, with `{}` for each substitution. `None` when it
    /// cannot be read. `visible` says whether the call sees the top-level constants. Each
    /// substituted value is charged before it is copied.
    fn url(
        &self,
        node: Node<'a>,
        visible: bool,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<String>> {
        let mut node = node;
        while node.kind() == "reference_expression" {
            let Some(value) = node.child_by_field_name("value") else {
                return Ok(None);
            };
            node = value;
        }
        let text = match node.kind() {
            "string_literal" | "raw_string_literal" => self.literal(node),
            "identifier" => match self.constant(self.text(node), visible) {
                Some(text) => {
                    charge(work, text.len())?;
                    Some(text.to_owned())
                }
                None => None,
            },
            "macro_invocation" => self.format(node, visible, work, check)?,
            _ => None,
        };
        Ok(text.as_deref().and_then(path))
    }

    /// A `format!` call with substitutions read where they are string literals or visible
    /// constants without a format specification, and [`UNKNOWN`] elsewhere.
    fn format(
        &self,
        invocation: Node<'a>,
        visible: bool,
        work: &mut Work,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<String>> {
        let name: String = invocation
            .child_by_field_name("macro")
            .map(|name| self.text(name))
            .unwrap_or("")
            .split_whitespace()
            .collect();
        if !matches!(name.as_str(), "format" | "std::format" | "alloc::format") {
            return Ok(None);
        }
        let Some(tree) = Self::named_children(invocation)
            .into_iter()
            .find(|child| child.kind() == "token_tree")
        else {
            return Ok(None);
        };
        let mut cursor = tree.walk();
        let tokens: Vec<_> = tree
            .children(&mut cursor)
            .filter(|token| !comment(*token))
            .collect();
        let Some(inner) = tokens.get(1..tokens.len().saturating_sub(1)) else {
            return Ok(None);
        };
        let mut groups = inner.split(|token| token.kind() == ",");
        let Some([template]) = groups.next() else {
            return Ok(None);
        };
        let Some(template) = self.literal(*template) else {
            return Ok(None);
        };
        let mut positional = Vec::new();
        let mut named = BTreeMap::new();
        for group in groups {
            match group {
                [] => {}
                [name, equals, value] if name.kind() == "identifier" && equals.kind() == "=" => {
                    named.insert(self.text(*name), self.value(&[*value], visible));
                }
                value => positional.push(self.value(value, visible)),
            }
        }
        let mut out = String::new();
        let mut next = 0;
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.next_if_eq(&'{').is_some() => out.push('{'),
                '}' if chars.next_if_eq(&'}').is_some() => out.push('}'),
                '}' => return Ok(None),
                '{' => {
                    check()?;
                    let mut spec = String::new();
                    loop {
                        match chars.next() {
                            None => return Ok(None),
                            Some('}') => break,
                            Some(c) => spec.push(c),
                        }
                    }
                    let (argument, format) = spec.split_once(':').unwrap_or((&spec, ""));
                    let argument = argument.trim();
                    let value = if argument.is_empty() {
                        next += 1;
                        positional.get(next - 1).cloned().flatten()
                    } else if let Ok(index) = argument.parse::<usize>() {
                        positional.get(index).cloned().flatten()
                    } else {
                        match named.get(&argument) {
                            Some(value) => value.clone(),
                            None => self.constant(argument, visible).map(Cow::Borrowed),
                        }
                    };
                    // A fill, width, precision or other mode changes the text, so the value
                    // is a substitution, never its raw text.
                    match value.filter(|_| format.is_empty()) {
                        Some(text) => {
                            charge(work, text.len())?;
                            out.push_str(&text);
                        }
                        None => out.push(UNKNOWN),
                    }
                }
                c => out.push(c),
            }
        }
        Ok(Some(out))
    }

    /// A format argument that is one string literal or visible constant.
    fn value(&self, tokens: &[Node<'a>], visible: bool) -> Option<Cow<'_, str>> {
        match tokens {
            [token] if token.kind() == "identifier" => {
                self.constant(self.text(*token), visible).map(Cow::Borrowed)
            }
            [token] => self.literal(*token).map(Cow::Owned),
            _ => None,
        }
    }
}

/// Whether an item is at the top level of its document, outside every inline module.
fn top_level(item: Node<'_>) -> bool {
    item.parent()
        .is_some_and(|parent| parent.kind() == "source_file")
}

/// Whether a call is the outermost of its method chain: no method is called on its result,
/// through `?` or parentheses.
fn outermost(call: Node<'_>) -> bool {
    let mut current = call;
    while let Some(parent) = current.parent() {
        match parent.kind() {
            "try_expression" | "parenthesized_expression" => current = parent,
            "field_expression" => {
                return !(parent
                    .child_by_field_name("value")
                    .is_some_and(|value| value.id() == current.id())
                    && parent.parent().is_some_and(|call| {
                        call.kind() == "call_expression"
                            && call
                                .child_by_field_name("function")
                                .is_some_and(|function| function.id() == parent.id())
                    }));
            }
            _ => return true,
        }
    }
    true
}

/// The path of an absolute URL or a rooted path, cut at `?` or `#`, with `{}` for each
/// substitution. A URL that starts with a substitution is unreadable, since that may carry
/// its own path.
pub(super) fn path(url: &str) -> Option<String> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("http://") {
        &url[7..]
    } else if lower.starts_with("https://") {
        &url[8..]
    } else {
        ""
    };
    let path = if lower.starts_with("http://") || lower.starts_with("https://") {
        match rest.find(['/', '?', '#']) {
            Some(at) if rest[at..].starts_with('/') => &rest[at..],
            Some(_) => "/",
            None if rest.contains(UNKNOWN) => return None,
            None => "/",
        }
    } else if url.starts_with('/') {
        url
    } else {
        return None;
    };
    let end = path.find(['?', '#']).unwrap_or(path.len());
    Some(path[..end].replace(UNKNOWN, "{}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_read_as_their_path() {
        let unknown = UNKNOWN.to_string();
        for (url, read) in [
            (
                "http://localhost:8080/api/users".to_owned(),
                Some("/api/users"),
            ),
            ("HTTPS://example.test".to_owned(), Some("/")),
            ("https://example.test?q=1".to_owned(), Some("/")),
            ("/users/1?page=2#top".to_owned(), Some("/users/1")),
            (
                format!("http://{unknown}:{unknown}/users/{unknown}"),
                Some("/users/{}"),
            ),
            (format!("http://{unknown}"), None),
            (format!("{unknown}/users"), None),
            ("users".to_owned(), None),
            ("ftp://example.test/x".to_owned(), None),
        ] {
            assert_eq!(path(&url).as_deref(), read, "{url:?}");
        }
    }
}
