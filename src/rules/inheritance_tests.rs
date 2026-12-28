//! #1266: the inheritance exemption of `within` access rules. Producer evidence is added to
//! indexed snapshots by hand: call bindings, `extends`/`implements` relationships and the
//! Rust type-role bindings of impl and trait headers.
use super::access_tests::{check, rows, snapshot};
use crate::references::{
    SemanticAnchor, SemanticMetadata, SemanticOutcome, SemanticRelationship, Snapshot,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) fn document(snapshot: &Snapshot, path: &str) -> usize {
    snapshot
        .documents
        .iter()
        .position(|doc| doc.key.path == path)
        .unwrap_or_else(|| panic!("no document {path}"))
}

/// The internal target `name` of `path`, the first declaration with that name.
pub(crate) fn target(snapshot: &Snapshot, path: &str, name: &str) -> SemanticOutcome {
    let index = document(snapshot, path);
    let declaration = snapshot.documents[index]
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no declaration {name} in {path}"));
    SemanticOutcome::Internal(index, declaration.syntax_id.clone())
}

fn sid(snapshot: &Snapshot, path: &str, name: &str) -> String {
    match target(snapshot, path, name) {
        SemanticOutcome::Internal(_, sid) => sid,
        _ => unreachable!(),
    }
}

/// Every document has current selected producer evidence.
pub(crate) fn produce(snapshot: &mut Snapshot) {
    for doc in &mut snapshot.documents {
        doc.semantic.producer_id = Some("producer".into());
        doc.semantic.complete = true;
    }
}

fn anchor(
    range: crate::native_records::Range,
    call: Option<String>,
    outcome: SemanticOutcome,
) -> SemanticAnchor {
    SemanticAnchor {
        range,
        type_role: call.is_none(),
        call_id: call,
        direct: true,
        constructor: false,
        outcome,
        basis_site: true,
        provenance_id: "proof".into(),
        proof: crate::semantic_records::ProofIdentity::Literal("proof".into()),
        metadata: SemanticMetadata::default(),
    }
}

/// Binds the call of `path` whose callee text ends with `callee` to `outcome`, with
/// `metadata`.
fn bind_call_with(
    snapshot: &mut Snapshot,
    path: &str,
    callee: &str,
    outcome: SemanticOutcome,
    metadata: SemanticMetadata,
) {
    let index = document(snapshot, path);
    let doc = &snapshot.documents[index];
    let call = doc
        .calls
        .iter()
        .find(|call| {
            let range = call.callee_range.clone().unwrap_or(call.range.clone());
            doc.file.text[range.start..range.end].ends_with(callee)
        })
        .unwrap_or_else(|| panic!("no call {callee} in {path}"));
    let mut bound = anchor(
        call.callee_range.clone().unwrap_or(call.range.clone()),
        Some(call.id.clone()),
        outcome,
    );
    bound.metadata = metadata;
    snapshot.documents[index].semantic.anchors.push(bound);
}

pub(crate) fn bind_call(snapshot: &mut Snapshot, path: &str, callee: &str, to: (&str, &str)) {
    let outcome = target(snapshot, to.0, to.1);
    bind_call_with(snapshot, path, callee, outcome, SemanticMetadata::default());
}

/// Binds every call of `path` whose callee is `callee`.
pub(crate) fn bind_calls(snapshot: &mut Snapshot, path: &str, callee: &str, to: (&str, &str)) {
    let outcome = target(snapshot, to.0, to.1);
    let index = document(snapshot, path);
    let doc = &mut snapshot.documents[index];
    let calls = doc
        .calls
        .iter()
        .filter(|call| call.spelling.as_deref() == Some(callee));
    let bound: Vec<_> = calls
        .map(|call| {
            let range = call.callee_range.clone().unwrap_or(call.range.clone());
            anchor(range, Some(call.id.clone()), outcome.clone())
        })
        .collect();
    doc.semantic.anchors.extend(bound);
}

/// A type-role binding of the `nth` occurrence of `leaf` in `path`.
fn bind_type(snapshot: &mut Snapshot, path: &str, leaf: &str, nth: usize, to: (&str, &str)) {
    let outcome = target(snapshot, to.0, to.1);
    let index = document(snapshot, path);
    let text = &snapshot.documents[index].file.text;
    let start = text
        .match_indices(leaf)
        .nth(nth)
        .unwrap_or_else(|| panic!("no {leaf} #{nth} in {path}"))
        .0;
    let range = crate::native_records::Range {
        start,
        end: start + leaf.len(),
    };
    snapshot.documents[index]
        .semantic
        .anchors
        .push(anchor(range, None, outcome));
}

#[test]
fn rust_impl_self_requires_an_exact_consistent_type_role_anchor() {
    use super::inheritance::{TypeBindings, rust_headers};
    let path = "src/lib.rs";
    let source = "struct S<'a, 'b>(&'a &'b ());\nstruct Other;\nimpl S<'_, '_> { fn item() {} }\n";
    let mut snapshot = snapshot(&[(path, source)]);
    bind_type(&mut snapshot, path, "S", 1, (path, "S"));
    let other = target(&snapshot, path, "Other");
    let doc = &mut snapshot.documents[0];
    let index: BTreeMap<_, _> = doc
        .declarations
        .iter()
        .enumerate()
        .map(|(i, d)| (d.syntax_id.as_str(), i as u32))
        .collect();
    let headers = rust_headers(doc, &index, Some("item"), &mut || Ok(())).unwrap();
    let parameters = headers
        .parameters
        .into_iter()
        .map(|(i, count)| ((0, i), count))
        .collect();
    let type_id = |document, sid: &str| Some((document as u32, *index.get(sid)?));
    let proof = |doc: &crate::references::DocumentInput| {
        TypeBindings::new(doc).impl_self(&headers.impls[0], &type_id, &parameters)
    };
    assert!(proof(doc).is_some());
    let rules_headers = rust_headers(doc, &index, None, &mut || Ok(())).unwrap();
    assert_eq!(
        TypeBindings::new(doc).impl_self(&rules_headers.impls[0], &type_id, &parameters),
        None,
        "Rules still treats impls with anonymous lifetimes as unproved"
    );

    let mut unproved = BTreeMap::new();
    doc.semantic.anchors[0].type_role = false;
    unproved.insert("not a type role", proof(doc));
    doc.semantic.anchors[0].type_role = true;
    doc.semantic.anchors[0].range.end += 1;
    unproved.insert("not the exact leaf", proof(doc));
    doc.semantic.anchors[0].range.end -= 1;
    let mut competing = doc.semantic.anchors[0].clone();
    doc.semantic.anchors.push(competing.clone());
    assert!(
        proof(doc).is_some(),
        "a duplicate agrees with the first proof"
    );
    competing.outcome = other;
    doc.semantic.anchors.push(competing);
    unproved.insert("conflicting targets", proof(doc));
    assert!(
        unproved.values().all(Option::is_none),
        "unproved anchors cannot supply an impl owner: {unproved:?}"
    );
}

/// An `extends`/`implements` relationship of `source` in `path` to `to`.
pub(crate) fn relate(
    snapshot: &mut Snapshot,
    path: &str,
    source: &str,
    kind: &str,
    to: (&str, &str),
) {
    let SemanticOutcome::Internal(document_index, target_sid) = target(snapshot, to.0, to.1) else {
        unreachable!()
    };
    let source_sid = sid(snapshot, path, source);
    let index = document(snapshot, path);
    snapshot.documents[index]
        .semantic
        .relationships
        .push(SemanticRelationship {
            kind: kind.into(),
            source_syntax_id: source_sid,
            target: Some((document_index, target_sid)),
            provenance_id: "proof".into(),
            proof: crate::semantic_records::ProofIdentity::Literal("proof".into()),
            metadata: SemanticMetadata::default(),
        });
}

const QUIET: &str =
    "[[access_rules]]\nid='quiet'\nselect=[{layer='listeners'}]\nwithin='forbid_calls'\n";

fn rules(paths: &str) -> String {
    format!("version=1\n[layers.listeners]\norder=1\npaths=[{paths}]\n{QUIET}")
}

/// The number of calls the one access limitation says were not judged. It is always the sum
/// of the per-source figures (#1475).
fn unproven(data: &Value) -> usize {
    let line = data["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|line| line.starts_with("Access rules:"))
        .unwrap();
    let words: Vec<&str> = line.split(' ').collect();
    let at = words.iter().position(|word| *word == "and").unwrap();
    let total = words[at + 1].parse().unwrap();
    let by_source: usize = unjudged(data).iter().map(|(_, calls)| calls).sum();
    assert_eq!(by_source, total, "{}", data["unjudgedCalls"]);
    // #1852: a compact answer has the same counts as codes.
    let codes = super::limitation_codes(line).unwrap();
    assert_eq!(codes[1], ("unjudgedCalls", total as u64), "{line}");
    total
}

/// The per-source unjudged calls (#1475), as (source path, calls).
fn unjudged(data: &Value) -> Vec<(String, usize)> {
    data["unjudgedCalls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let calls = entry["calls"].as_u64().unwrap() as usize;
            assert!(calls > 0, "{entry}");
            (entry["target"]["path"].as_str().unwrap().to_owned(), calls)
        })
        .collect()
}

fn quiet(data: &Value) -> Vec<(String, String, String)> {
    rows(data, "instances", "quiet")
}

fn deviates(source: &str, destination: &str) -> Vec<(String, String, String)> {
    vec![(source.into(), destination.into(), "deviates".into())]
}

fn typescript(files: &[(&str, &str)]) -> Snapshot {
    let mut snapshot = snapshot(files);
    produce(&mut snapshot);
    snapshot
}

const TS_LAYER: &str = "'src/**'";

#[test]
fn a_typescript_call_to_an_inherited_member_is_exempt() {
    let mut snapshot = typescript(&[
        ("src/base.ts", "export class B {\n  m() {}\n}\n"),
        (
            "src/a.ts",
            "import { B } from './base';\nexport class A extends B {\n  run() { this.m(); }\n}\n",
        ),
    ]);
    bind_call(&mut snapshot, "src/a.ts", "m", ("src/base.ts", "m"));
    relate(
        &mut snapshot,
        "src/a.ts",
        "A",
        "extends",
        ("src/base.ts", "B"),
    );
    let data = check(&rules(TS_LAYER), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
    // Without the relationship, the base clause is unmatched: the call is not judged.
    let a = document(&snapshot, "src/a.ts");
    snapshot.documents[a].semantic.relationships.clear();
    let data = check(&rules(TS_LAYER), &snapshot);
    assert!(quiet(&data).is_empty());
    assert_eq!(unproven(&data), 1);
}

#[test]
fn a_transitive_base_member_is_exempt() {
    let mut snapshot = typescript(&[
        ("src/c.ts", "export class C {\n  m() {}\n}\n"),
        (
            "src/b.ts",
            "import { C } from './c';\nexport class B extends C {}\n",
        ),
        (
            "src/a.ts",
            "import { B } from './b';\nexport class A extends B {\n  run() { this.m(); }\n}\n",
        ),
    ]);
    bind_call(&mut snapshot, "src/a.ts", "m", ("src/c.ts", "m"));
    relate(&mut snapshot, "src/a.ts", "A", "extends", ("src/b.ts", "B"));
    relate(&mut snapshot, "src/b.ts", "B", "extends", ("src/c.ts", "C"));
    let data = check(&rules(TS_LAYER), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
}

/// A class whose method calls a sibling class's own method.
fn sibling(caller: &str) -> Snapshot {
    let mut snapshot = typescript(&[
        ("src/s.ts", "export class S {\n  s() {}\n}\n"),
        ("src/base.ts", "export class B {}\n"),
        ("src/a.ts", caller),
    ]);
    bind_call(&mut snapshot, "src/a.ts", "s", ("src/s.ts", "s"));
    snapshot
}

#[test]
fn a_call_to_a_sibling_class_member_is_judged() {
    let snapshot =
        sibling("import { S } from './s';\nexport class A {\n  run(o: S) { o.s(); }\n}\n");
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/s.ts"));
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_native_base_with_no_relationship_leaves_the_call_unproven() {
    let caller = "import { S } from './s';\nimport { B } from './base';\nexport class A extends B {\n  run(o: S) { o.s(); }\n}\n";
    let mut snapshot = sibling(caller);
    // A stale relationship never reaches the snapshot, so it is this case too.
    let data = check(&rules(TS_LAYER), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 1);
    // With the base proved, the closure is complete and the call is judged.
    relate(
        &mut snapshot,
        "src/a.ts",
        "A",
        "extends",
        ("src/base.ts", "B"),
    );
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/s.ts"));
}

#[test]
fn a_judged_call_that_loses_its_binding_is_counted_under_its_source() {
    // #1475: a deviating `within` pair whose call becomes unproven, here because its
    // binding is gone (as a stale one is), disappears from the instances; the call is
    // counted under its source module, which the rules ratchet compares per source.
    let mut snapshot = snapshot(&[
        ("src/lib.rs", "pub mod l;"),
        ("src/l/mod.rs", "pub mod x; pub mod y; pub mod f;"),
        ("src/l/x.rs", "pub struct X;\n"),
        ("src/l/f.rs", "pub fn free() {}\n"),
        (
            "src/l/y.rs",
            "use super::x::X;\nimpl X {\n    pub fn run(&self) { super::f::free(); }\n}\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_type(&mut snapshot, "src/l/y.rs", "X", 1, ("src/l/x.rs", "X"));
    bind_call(&mut snapshot, "src/l/y.rs", "free", ("src/l/f.rs", "free"));
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        quiet(&data).contains(&("src/l/y.rs".into(), "src/l/f.rs".into(), "deviates".into())),
        "{data}"
    );
    assert!(unjudged(&data).is_empty(), "{data}");
    let y = document(&snapshot, "src/l/y.rs");
    snapshot.documents[y]
        .semantic
        .anchors
        .retain(|anchor| anchor.call_id.is_none());
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unjudged(&data), vec![("src/l/y.rs".to_owned(), 1)]);
    assert_eq!(data["unjudgedCalls"][0]["target"]["language"], "rust");
    assert_eq!(unproven(&data), 1);
}

#[test]
fn a_relationship_cycle_terminates_and_is_judged() {
    let caller = "import { S } from './s';\nimport { B } from './base';\nexport class A extends B {\n  run(o: S) { o.s(); }\n}\n";
    let mut snapshot = typescript(&[
        ("src/s.ts", "export class S {\n  s() {}\n}\n"),
        (
            "src/base.ts",
            "import { A } from './a';\nexport class B extends A {}\n",
        ),
        ("src/a.ts", caller),
    ]);
    bind_call(&mut snapshot, "src/a.ts", "s", ("src/s.ts", "s"));
    relate(
        &mut snapshot,
        "src/a.ts",
        "A",
        "extends",
        ("src/base.ts", "B"),
    );
    relate(
        &mut snapshot,
        "src/base.ts",
        "B",
        "extends",
        ("src/a.ts", "A"),
    );
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/s.ts"));
}

#[test]
fn an_unbound_call_from_a_method_is_unproven_and_counted() {
    let mut snapshot = snapshot(&[
        ("src/lib.rs", "pub mod l;"),
        ("src/l/mod.rs", "pub mod x; pub mod y; pub mod f;"),
        ("src/l/x.rs", "pub struct X;\n"),
        ("src/l/f.rs", "pub fn free() {}\n"),
        (
            "src/l/y.rs",
            "use super::x::X;\nimpl X {\n    pub fn run(&self) { super::f::free(); }\n}\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_type(&mut snapshot, "src/l/y.rs", "X", 1, ("src/l/x.rs", "X"));
    // The structural call reaches f.rs with no binding (a stale binding is absent too).
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unproven(&data), 1);
    // Bound to a free function, it is judged.
    bind_call(&mut snapshot, "src/l/y.rs", "free", ("src/l/f.rs", "free"));
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        quiet(&data).contains(&("src/l/y.rs".into(), "src/l/f.rs".into(), "deviates".into())),
        "{data}"
    );
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_free_function_caller_is_never_exempt() {
    let mut snapshot = typescript(&[
        ("src/base.ts", "export class B {\n  m() {}\n}\n"),
        (
            "src/a.ts",
            "import { B } from './base';\nexport function call(b: B) { b.m(); }\n",
        ),
    ]);
    bind_call(&mut snapshot, "src/a.ts", "m", ("src/base.ts", "m"));
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/base.ts"));
}

#[test]
fn possibly_stale_evidence_counts_and_keeps_its_label() {
    let possibly_stale = || {
        SemanticMetadata::new(
            BTreeMap::from([("freshness".to_owned(), json!("possiblyStale"))]),
            Arc::new(BTreeMap::new()),
        )
    };
    // Exempt: a possibly stale binding to the inherited member.
    let mut snapshot = typescript(&[
        ("src/base.ts", "export class B {\n  m() {}\n}\n"),
        (
            "src/a.ts",
            "import { B } from './base';\nexport class A extends B {\n  run() { this.m(); }\n}\n",
        ),
    ]);
    let outcome = target(&snapshot, "src/base.ts", "m");
    bind_call_with(&mut snapshot, "src/a.ts", "m", outcome, possibly_stale());
    relate(
        &mut snapshot,
        "src/a.ts",
        "A",
        "extends",
        ("src/base.ts", "B"),
    );
    let data = check(&rules(TS_LAYER), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
    // Judged: its evidence keeps the label.
    let mut snapshot = typescript(&[
        ("src/s.ts", "export class S {\n  s() {}\n}\n"),
        (
            "src/a.ts",
            "import { S } from './s';\nexport class A {\n  run(o: S) { o.s(); }\n}\n",
        ),
    ]);
    let outcome = target(&snapshot, "src/s.ts", "s");
    bind_call_with(&mut snapshot, "src/a.ts", "s", outcome, possibly_stale());
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/s.ts"));
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "quiet")
        .unwrap();
    assert_eq!(row["evidence"][0]["freshness"], "possiblyStale", "{row}");
    assert_eq!(row["evidence"][0]["kind"], "semanticBinding");
}

#[test]
fn a_java_interface_default_method_is_exempt() {
    let mut snapshot = snapshot(&[
        ("src/I.java", "interface I {\n  default void m() {}\n}\n"),
        (
            "src/C.java",
            "class C implements I {\n  void run() { m(); }\n}\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_call(&mut snapshot, "src/C.java", "m", ("src/I.java", "m"));
    relate(
        &mut snapshot,
        "src/C.java",
        "C",
        "implements",
        ("src/I.java", "I"),
    );
    let data = check(&rules("'src/**'"), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_java_anonymous_class_body_is_a_type_whose_closure_is_unknown() {
    let mut snapshot = snapshot(&[
        ("src/S.java", "class S {\n  static void s() {}\n}\n"),
        (
            "src/C.java",
            "class C {\n  void run() {\n    new Runnable() {\n      public void run() { S.s(); }\n    };\n  }\n}\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_call(&mut snapshot, "src/C.java", "s", ("src/S.java", "s"));
    let data = check(&rules("'src/**'"), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 1);
}

#[test]
fn a_python_base_method_is_exempt() {
    let mut snapshot = snapshot(&[
        ("base.py", "class B:\n    def m(self):\n        pass\n"),
        (
            "a.py",
            "from base import B\n\nclass A(B):\n    def run(self):\n        self.m()\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_call(&mut snapshot, "a.py", "m", ("base.py", "m"));
    relate(&mut snapshot, "a.py", "A", "extends", ("base.py", "B"));
    let data = check(&rules("'*.py'"), &snapshot);
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
}

/// Rust listeners: a trait `T` with a default method, a struct `X`, `impl T for X` in its
/// own file, and an inherent `impl X` whose method calls `self.<callee>()`.
fn rust(w: &str, callee: &str) -> Snapshot {
    let caller = format!(
        "use super::x::X;\nimpl X {{\n    pub fn run(&self, y: &super::z::Y) {{ let _ = y; self.{callee}(); }}\n}}\n"
    );
    let files: Vec<(&str, &str)> = vec![
        ("src/lib.rs", "pub mod l;"),
        (
            "src/l/mod.rs",
            "pub mod t; pub mod u; pub mod x; pub mod i; pub mod y; pub mod z; pub mod w;",
        ),
        ("src/l/w.rs", w),
        ("src/l/u.rs", "pub trait U {\n    fn u(&self) {}\n}\n"),
        (
            "src/l/t.rs",
            "pub trait T: super::u::U {\n    fn d(&self) {}\n}\n",
        ),
        ("src/l/x.rs", "pub struct X;\n"),
        (
            "src/l/i.rs",
            "use super::t::T;\nuse super::x::X;\nimpl T for X {}\n",
        ),
        ("src/l/y.rs", &caller),
        (
            "src/l/z.rs",
            "use super::t::T;\npub struct Y;\nimpl T for Y {\n    fn d(&self) {}\n}\n",
        ),
    ];
    let mut snapshot = snapshot(&files);
    produce(&mut snapshot);
    // The header bindings rust-analyzer gives impl and trait headers.
    bind_type(&mut snapshot, "src/l/i.rs", "T", 1, ("src/l/t.rs", "T"));
    bind_type(&mut snapshot, "src/l/i.rs", "X", 1, ("src/l/x.rs", "X"));
    bind_type(&mut snapshot, "src/l/y.rs", "X", 1, ("src/l/x.rs", "X"));
    bind_type(&mut snapshot, "src/l/t.rs", "U", 0, ("src/l/u.rs", "U"));
    bind_type(&mut snapshot, "src/l/z.rs", "T", 1, ("src/l/t.rs", "T"));
    bind_type(&mut snapshot, "src/l/z.rs", "Y", 1, ("src/l/z.rs", "Y"));
    snapshot
}

const RUST_LAYER: &str = "'src/l/**'";
const W: &str = "pub trait W {\n    fn w(&self) {}\n}\n";

#[test]
fn a_rust_trait_default_method_through_an_impl_in_another_file_is_exempt() {
    let mut snapshot = rust(W, "d");
    bind_call(&mut snapshot, "src/l/y.rs", "d", ("src/l/t.rs", "d"));
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_rust_supertrait_default_method_is_exempt() {
    let mut snapshot = rust(W, "u");
    bind_call(&mut snapshot, "src/l/y.rs", "u", ("src/l/u.rs", "u"));
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_rust_method_of_another_types_trait_impl_is_judged() {
    // `y.d()` binds to the `d` of `impl T for Y`: it belongs to `Y`, not to `T`.
    let mut snapshot = rust(W, "d");
    let index = document(&snapshot, "src/l/z.rs");
    let y_d = snapshot.documents[index]
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("d"))
        .unwrap()
        .syntax_id
        .clone();
    bind_call_with(
        &mut snapshot,
        "src/l/y.rs",
        "d",
        SemanticOutcome::Internal(index, y_d),
        SemanticMetadata::default(),
    );
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        quiet(&data).contains(&("src/l/y.rs".into(), "src/l/z.rs".into(), "deviates".into())),
        "{data}"
    );
}

#[test]
fn a_rust_blanket_impl_leaves_its_trait_unproven() {
    // A trait implemented for every type may be inherited by any caller.
    let mut snapshot = rust(&format!("{W}impl<Q> W for Q {{}}\n"), "w");
    bind_type(&mut snapshot, "src/l/w.rs", "W", 1, ("src/l/w.rs", "W"));
    bind_call(&mut snapshot, "src/l/y.rs", "w", ("src/l/w.rs", "w"));
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unproven(&data), 1);
}

#[test]
fn a_rust_impl_with_an_unbound_trait_leaves_its_type_unproven() {
    // Without the binding of `T` in `impl T for X`, X's closure is incomplete: a call to
    // another type's method is not judged.
    let mut snapshot = rust(W, "d");
    let i = document(&snapshot, "src/l/i.rs");
    let t_start = snapshot.documents[i]
        .file
        .text
        .match_indices('T')
        .nth(1)
        .unwrap()
        .0;
    snapshot.documents[i]
        .semantic
        .anchors
        .retain(|anchor| anchor.range.start != t_start);
    let z = document(&snapshot, "src/l/z.rs");
    let y_d = snapshot.documents[z]
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("d"))
        .unwrap()
        .syntax_id
        .clone();
    bind_call_with(
        &mut snapshot,
        "src/l/y.rs",
        "d",
        SemanticOutcome::Internal(z, y_d),
        SemanticMetadata::default(),
    );
    let data = check(&rules(RUST_LAYER), &snapshot);
    assert!(
        !quiet(&data)
            .iter()
            .any(|(source, _, _)| source == "src/l/y.rs"),
        "{data}"
    );
    assert_eq!(unproven(&data), 1);
}

/// Binds every call of `path` whose callee text ends with `callee` to `to`.
fn bind_every_call(snapshot: &mut Snapshot, path: &str, callee: &str, to: (&str, &str)) {
    let outcome = target(snapshot, to.0, to.1);
    let index = document(snapshot, path);
    let doc = &snapshot.documents[index];
    let anchors: Vec<SemanticAnchor> = doc
        .calls
        .iter()
        .filter(|call| {
            let range = call.callee_range.clone().unwrap_or(call.range.clone());
            doc.file.text[range.start..range.end].ends_with(callee)
        })
        .map(|call| {
            anchor(
                call.callee_range.clone().unwrap_or(call.range.clone()),
                Some(call.id.clone()),
                outcome.clone(),
            )
        })
        .collect();
    snapshot.documents[index].semantic.anchors.extend(anchors);
}

#[test]
fn a_judged_call_after_fifty_inherited_ones_keeps_its_witness() {
    // Prime2's #1474 review: 50 exempt calls fill the edge's call sample before the one
    // judged call of the same edge; it still has its evidence, through check, explain and
    // the MCP sample.
    let mut caller =
        String::from("import { B, g } from './base';\nexport class A extends B {\n  run() {\n");
    for _ in 0..50 {
        caller.push_str("    this.m();\n");
    }
    caller.push_str("  }\n}\nexport function h() { g(); }\n");
    let mut snapshot = typescript(&[
        (
            "src/base.ts",
            "export class B {\n  m() {}\n}\nexport function g() {}\n",
        ),
        ("src/a.ts", &caller),
    ]);
    bind_every_call(&mut snapshot, "src/a.ts", "m", ("src/base.ts", "m"));
    bind_call(&mut snapshot, "src/a.ts", "g", ("src/base.ts", "g"));
    relate(
        &mut snapshot,
        "src/a.ts",
        "A",
        "extends",
        ("src/base.ts", "B"),
    );
    let data = check(&rules(TS_LAYER), &snapshot);
    assert_eq!(quiet(&data), deviates("src/a.ts", "src/base.ts"));
    let row = data["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "quiet")
        .unwrap()
        .clone();
    assert_eq!(row["referenceCount"], 1);
    assert_eq!(row["evidence"].as_array().unwrap().len(), 1, "{row}");
    assert_eq!(row["evidence"][0]["spelling"], "g");
    let explained = super::explain(
        data.clone(),
        "quiet",
        &row["target"],
        Some(&row["destination"]),
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(explained["instances"][0]["evidence"], row["evidence"]);
    // The MCP check keeps one witness and omits none.
    let mut payload = data;
    crate::mcp::architecture::sample_evidence(
        &mut payload,
        crate::mcp::architecture::CHECK_EVIDENCE_SAMPLE,
    );
    let sampled = payload["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["rule"] == "quiet")
        .unwrap();
    assert_eq!(sampled["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(sampled["omittedEvidence"], 0);
}

/// A trait `T` (with `header` as its declaration line) whose default method calls the
/// default method of a trait `U`.
fn where_clause(header: &str, bind_bound: bool) -> Snapshot {
    let t = format!("{header} {{\n    fn d(&self) {{\n        self.u();\n    }}\n}}\n");
    let mut snapshot = snapshot(&[
        ("src/lib.rs", "pub mod l;"),
        ("src/l/mod.rs", "pub mod t; pub mod u; pub mod v;"),
        ("src/l/u.rs", "pub trait U {\n    fn u(&self) {}\n}\n"),
        ("src/l/v.rs", "pub trait V {}\n"),
        ("src/l/t.rs", &t),
    ]);
    produce(&mut snapshot);
    if bind_bound {
        bind_type(&mut snapshot, "src/l/t.rs", "U", 0, ("src/l/u.rs", "U"));
        if header.contains('V') {
            bind_type(&mut snapshot, "src/l/t.rs", "V", 0, ("src/l/v.rs", "V"));
        }
    }
    bind_call(&mut snapshot, "src/l/t.rs", "u", ("src/l/u.rs", "u"));
    snapshot
}

#[test]
fn a_rust_supertrait_in_a_where_clause_is_exempt() {
    for header in [
        "pub trait T where Self: super::u::U",
        "pub trait T where Self: super::v::V + super::u::U",
    ] {
        let data = check(&rules(RUST_LAYER), &where_clause(header, true));
        assert!(quiet(&data).is_empty(), "{header}: {data}");
        assert_eq!(unproven(&data), 0, "{header}");
    }
}

#[test]
fn a_where_clause_this_read_cannot_prove_leaves_the_trait_unproven() {
    // A predicate on a type that only mentions `Self`, and a `Self` bound with no binding:
    // neither proves the supertrait, so the call is not judged either way.
    for (header, bind_bound) in [
        ("pub trait T where Box<Self>: super::u::U", true),
        ("pub trait T where Self: super::u::U", false),
    ] {
        let data = check(&rules(RUST_LAYER), &where_clause(header, bind_bound));
        assert!(quiet(&data).is_empty(), "{header}: {data}");
        assert_eq!(unproven(&data), 1, "{header}");
    }
}

/// `impl T for <impl_self>` in i.rs, and a caller in `impl<B> X<B>` calling `T`'s default
/// method on another `X<u8>`.
fn generic_impl(impl_line: &str) -> Snapshot {
    generic_impl_of("pub struct X<A>(pub A);\n", impl_line)
}

fn generic_impl_of(x: &str, impl_line: &str) -> Snapshot {
    let i = format!("use super::t::T;\nuse super::x::X;\n{impl_line}\n");
    let mut snapshot = snapshot(&[
        ("src/lib.rs", "pub mod l;"),
        (
            "src/l/mod.rs",
            "pub mod t; pub mod x; pub mod i; pub mod y;",
        ),
        ("src/l/t.rs", "pub trait T {\n    fn d(&self) {}\n}\n"),
        ("src/l/x.rs", x),
        ("src/l/i.rs", &i),
        (
            "src/l/y.rs",
            "use super::x::X;\nimpl<B> X<B> {\n    pub fn run(&self, other: &X<u8>) { other.d(); }\n}\n",
        ),
    ]);
    produce(&mut snapshot);
    bind_type(&mut snapshot, "src/l/i.rs", "T", 1, ("src/l/t.rs", "T"));
    bind_type(&mut snapshot, "src/l/i.rs", "X", 1, ("src/l/x.rs", "X"));
    bind_type(&mut snapshot, "src/l/y.rs", "X", 1, ("src/l/x.rs", "X"));
    bind_call(&mut snapshot, "src/l/y.rs", "d", ("src/l/t.rs", "d"));
    snapshot
}

#[test]
fn an_impl_for_some_instances_of_a_generic_type_proves_nothing_for_others() {
    // `impl T for X<u8>` (or a bounded parameter) does not make `T` a supertype of every
    // `X<B>`: the call is not exempt, and not judged.
    for impl_line in [
        "impl T for X<u8> {}",
        "impl<A: Clone> T for X<A> {}",
        "impl<A> T for X<A> where A: Clone {}",
    ] {
        let data = check(&rules(RUST_LAYER), &generic_impl(impl_line));
        assert!(quiet(&data).is_empty(), "{impl_line}: {data}");
        assert_eq!(unproven(&data), 1, "{impl_line}");
    }
    // An impl for every `X<A>` is inherited.
    let data = check(&rules(RUST_LAYER), &generic_impl("impl<A> T for X<A> {}"));
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 0);
}

#[test]
fn a_bare_impl_for_a_type_with_a_defaulted_parameter_is_not_every_instance() {
    // Prime2's #1474 re-review: with `struct X<T = u8>`, `impl T for X` is `impl T for
    // X<u8>` only, so it proves nothing for the caller's `X<B>`.
    let data = check(
        &rules(RUST_LAYER),
        &generic_impl_of("pub struct X<A = u8>(pub A);\n", "impl T for X {}"),
    );
    assert!(quiet(&data).is_empty(), "{data}");
    assert_eq!(unproven(&data), 1);
    // A type with no parameters is covered by a bare impl: see
    // `a_rust_trait_default_method_through_an_impl_in_another_file_is_exempt`.
}

#[test]
fn a_method_of_an_inherent_impl_on_one_instance_is_not_the_callers_own() {
    // Prime2's #1474 re-review: `special` is defined only in `impl X<u8>`; a call to it from
    // `impl X<String>` (or from `impl<B> X<B>`) is not a call to the caller's own type.
    for caller in ["impl X<String>", "impl<B> X<B>"] {
        let y = format!(
            "use super::x::X;\n{caller} {{\n    pub fn run(&self, other: &X<u8>) {{ other.special(); }}\n}}\n"
        );
        let mut snapshot = snapshot(&[
            ("src/lib.rs", "pub mod l;"),
            ("src/l/mod.rs", "pub mod x; pub mod s; pub mod y;"),
            ("src/l/x.rs", "pub struct X<A>(pub A);\n"),
            (
                "src/l/s.rs",
                "use super::x::X;\nimpl X<u8> {\n    pub fn special(&self) {}\n}\n",
            ),
            ("src/l/y.rs", &y),
        ]);
        produce(&mut snapshot);
        bind_type(&mut snapshot, "src/l/s.rs", "X", 1, ("src/l/x.rs", "X"));
        bind_type(&mut snapshot, "src/l/y.rs", "X", 1, ("src/l/x.rs", "X"));
        bind_call(
            &mut snapshot,
            "src/l/y.rs",
            "special",
            ("src/l/s.rs", "special"),
        );
        let data = check(&rules(RUST_LAYER), &snapshot);
        assert!(quiet(&data).is_empty(), "{caller}: {data}");
        assert_eq!(unproven(&data), 1, "{caller}");
    }
}
