use super::parallel_tests::snapshot_of;
use super::*;

fn edge<'a>(data: &'a Value, source: &str, target: &str) -> &'a Value {
    data["production"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source"]["path"] == source && e["target"]["path"] == target)
        .unwrap()
}

/// R1 and R2: a structural callee path is a call, and a site names its owner.
#[test]
fn structural_callee_paths_are_calls() {
    let snapshot = snapshot_of(&[
        (
            "src/lib.rs",
            "mod high;\nuse crate::high::T;\nfn run(_: crate::high::T) { crate::high::f(); }\n",
        ),
        ("src/high.rs", "pub struct T;\npub fn f() -> u8 { 0 }\n"),
    ]);
    let data = project(&snapshot, &[], 20, &mut || Ok(())).unwrap().data;
    let pair = edge(&data, "src/lib.rs", "src/high.rs");
    let sites = pair["sites"].as_array().unwrap();
    let kind = |spelling: &str, line: u64| {
        sites
            .iter()
            .find(|s| s["spelling"] == spelling && s["lines"]["start"] == line)
            .unwrap_or_else(|| panic!("{spelling} on line {line}"))
    };
    assert_eq!(kind("crate::high::T", 2)["relationKind"], "import");
    assert_eq!(kind("crate::high::T", 3)["relationKind"], "reference");
    let call = kind("crate::high::f", 3);
    assert_eq!(call["relationKind"], "call");
    assert_eq!(call["caller"]["name"], "run");
    assert_eq!(call["owner"]["name"], "run");
    assert_eq!(call["owner"]["syntaxId"], call["ownerSyntaxId"]);
    assert_eq!(call["owner"]["stableLookupKey"], "src/lib.rs::run");
    assert_eq!(call["target"], Value::Null);
    assert_eq!(call["targetReason"], "structural_only");
    // Calls come first, and the counts add up to the edge.
    assert_eq!(sites[0]["relationKind"], "call");
    let counts = &pair["kindCounts"];
    assert_eq!(counts["call"], 1);
    assert_eq!(counts["import"], 1);
    assert_eq!(counts["reference"], 1);
    assert_eq!(counts["type"], 0);
    // A site outside any declaration is owned by the file module.
    let module = pair["source"]["sid"].clone();
    let import = kind("crate::high::T", 2);
    assert_eq!(import["owner"]["name"], Value::Null);
    assert_eq!(import["owner"]["stableLookupKey"], Value::Null);
    assert_eq!(import["owner"]["syntaxId"], module);
}

/// R3: the four reasons, and the order in which they apply.
#[test]
fn target_reason_vocabulary() {
    use SemanticOutcome::*;
    assert_eq!(target_reason(true, false, None), "structural_only");
    // No producer wins over any outcome.
    assert_eq!(
        target_reason(true, false, Some(&External(None))),
        "structural_only"
    );
    assert_eq!(target_reason(true, true, Some(&External(None))), "external");
    assert_eq!(
        target_reason(false, true, Some(&External(None))),
        "external"
    );
    assert_eq!(target_reason(true, true, Some(&Ambiguous)), "ambiguous");
    assert_eq!(target_reason(true, true, None), "unresolved");
    assert_eq!(target_reason(true, true, Some(&Unresolved)), "unresolved");
    assert_eq!(target_reason(false, true, Some(&Boundary)), "unresolved");
    assert_eq!(
        target_reason(false, true, Some(&Internal(0, "sid".into()))),
        "unresolved"
    );
    assert_eq!(target_reason(false, true, None), "unresolved");
}

/// #1493: a `path as _` import binds no name and no producer names its `_`, so the site is
/// bound by the anchor where its path ends: an external trait reads `external`, an in-repo
/// one resolves to the trait. An import with a name is still bound only where it ends.
#[test]
fn underscore_imports_are_bound_where_their_path_ends() {
    let lib = "mod t;\nuse std::io::Write as _;\nuse crate::t::Local as _;\nuse crate::t::Local as Named;\n";
    let mut snapshot = snapshot_of(&[("src/lib.rs", lib), ("src/t.rs", "pub trait Local {}\n")]);
    let source = snapshot
        .documents
        .iter()
        .position(|doc| doc.key.path == "src/lib.rs")
        .unwrap();
    let target = snapshot
        .documents
        .iter()
        .position(|doc| doc.key.path == "src/t.rs")
        .unwrap();
    let trait_sid = snapshot.documents[target]
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("Local"))
        .unwrap()
        .syntax_id
        .clone();
    let anchor = |at: usize, len: usize, outcome: SemanticOutcome| SemanticAnchor {
        range: crate::native_evidence::Range {
            start: at,
            end: at + len,
        },
        call_id: None,
        type_role: false,
        direct: false,
        constructor: false,
        outcome,
        basis_site: false,
        provenance_id: format!("proof-{at}"),
        proof: crate::semantic_records::ProofIdentity::Literal(format!("proof-{at}")),
        metadata: SemanticMetadata::default(),
    };
    let write = lib.find("Write").unwrap();
    let local = lib.find("Local as _").unwrap();
    let named = lib.find("Local as Named").unwrap();
    let semantic = &mut snapshot.documents[source].semantic;
    semantic.producer_id = Some("rust-analyzer".into());
    semantic.complete = true;
    semantic.anchors = vec![
        anchor(write, 5, SemanticOutcome::External(None)),
        anchor(
            local,
            5,
            SemanticOutcome::Internal(target, trait_sid.clone()),
        ),
        anchor(named, 5, SemanticOutcome::Internal(target, trait_sid)),
    ];
    let data = project(&snapshot, &[], 20, &mut || Ok(())).unwrap().data;
    let sites: Vec<&Value> = ["production", "tests"]
        .iter()
        .flat_map(|role| data[role].as_array().unwrap())
        .flat_map(|edge| edge["sites"].as_array().unwrap())
        .chain(
            data["unresolved"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| &row["site"]),
        )
        .collect();
    let site = |spelling: &str| {
        let found: Vec<_> = sites.iter().filter(|s| s["spelling"] == spelling).collect();
        assert_eq!(found.len(), 1, "{spelling}: {data}");
        *found[0]
    };
    let external = site("std::io::Write as _");
    assert_eq!(external["target"], Value::Null);
    assert_eq!(external["targetReason"], "external");
    let internal = site("crate::t::Local as _");
    assert_eq!(internal["target"]["displayKey"], "src/t.rs#Local");
    assert_eq!(internal["mapping"], "semantic");
    // `Named` is the site's own name; nothing joined it, so the site stays unresolved.
    let aliased = site("crate::t::Local as Named");
    assert_eq!(aliased["target"], Value::Null);
    assert_eq!(aliased["targetReason"], "unresolved");
}

/// A semantic anchor of `len` bytes at `at` with `outcome`.
fn semantic_anchor(at: usize, len: usize, outcome: SemanticOutcome) -> SemanticAnchor {
    SemanticAnchor {
        range: crate::native_evidence::Range {
            start: at,
            end: at + len,
        },
        call_id: None,
        type_role: false,
        direct: false,
        constructor: false,
        outcome,
        basis_site: false,
        provenance_id: format!("proof-{at}"),
        proof: crate::semantic_records::ProofIdentity::Literal(format!("proof-{at}")),
        metadata: SemanticMetadata::default(),
    }
}

/// Every site of a projection, the unresolved ones included.
fn all_sites(data: &Value) -> Vec<Value> {
    ["production", "tests"]
        .iter()
        .flat_map(|role| data[role].as_array().unwrap())
        .flat_map(|edge| edge["sites"].as_array().unwrap())
        .chain(
            data["unresolved"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| &row["site"]),
        )
        .cloned()
        .collect()
}

/// #1741: a glob import binds no name and no producer names its `*`, so its site is bound by
/// the anchor where its path ends, the module the glob reads: at the top of a `use`, as a
/// leaf of a use-tree group, and beside a named leaf in a mixed group. A glob whose path's
/// anchor is unresolved stays unresolved.
#[test]
fn glob_imports_are_bound_where_their_path_ends() {
    use SemanticOutcome::*;
    let top = "use crate::model::*;\n";
    let nested = "use crate::{model::*};\n";
    let mixed = "use crate::{t::Local, other::*};\n";
    let unproved = "use crate::{gone::*};\n";
    let mut snapshot = snapshot_of(&[
        (
            "src/lib.rs",
            "mod model;\nmod other;\nmod t;\nmod top;\nmod nested;\nmod mixed;\nmod unproved;\n",
        ),
        ("src/model.rs", "pub struct Item;\n"),
        ("src/other.rs", "pub struct Thing;\n"),
        ("src/t.rs", "pub trait Local {}\n"),
        ("src/top.rs", top),
        ("src/nested.rs", nested),
        ("src/mixed.rs", mixed),
        ("src/unproved.rs", unproved),
    ]);
    let position = |snapshot: &Snapshot, path: &str| {
        snapshot
            .documents
            .iter()
            .position(|doc| doc.key.path == path)
            .unwrap()
    };
    let declaration = |document: usize, kind: Option<&str>, name: Option<&str>| {
        snapshot.documents[document]
            .declarations
            .iter()
            .find(|d| {
                kind.is_none_or(|kind| d.kind == kind)
                    && name.is_none_or(|name| d.name.as_deref() == Some(name))
            })
            .unwrap()
            .syntax_id
            .clone()
    };
    let (model, other, t) = (
        position(&snapshot, "src/model.rs"),
        position(&snapshot, "src/other.rs"),
        position(&snapshot, "src/t.rs"),
    );
    let module = |document| Internal(document, declaration(document, Some("module"), None));
    let local = Internal(t, declaration(t, None, Some("Local")));
    for (path, text, anchors) in [
        ("src/top.rs", top, vec![("model", module(model))]),
        ("src/nested.rs", nested, vec![("model", module(model))]),
        (
            "src/mixed.rs",
            mixed,
            vec![("other", module(other)), ("Local", local.clone())],
        ),
        ("src/unproved.rs", unproved, vec![("gone", Unresolved)]),
    ] {
        let source = position(&snapshot, path);
        let semantic = &mut snapshot.documents[source].semantic;
        semantic.producer_id = Some("rust-analyzer".into());
        semantic.complete = true;
        semantic.anchors = anchors
            .into_iter()
            .map(|(name, outcome)| semantic_anchor(text.find(name).unwrap(), name.len(), outcome))
            .collect();
    }
    let data = project(&snapshot, &[], 20, &mut || Ok(())).unwrap().data;
    let sites = all_sites(&data);
    let site = |spelling: &str| {
        let found: Vec<_> = sites.iter().filter(|s| s["spelling"] == spelling).collect();
        assert_eq!(found.len(), 1, "{spelling}: {data}");
        found[0].clone()
    };
    for (path, spelling, target) in [
        ("src/top.rs", "crate::model::*", "src/model.rs"),
        ("src/nested.rs", "model::*", "src/model.rs"),
        ("src/mixed.rs", "other::*", "src/other.rs"),
    ] {
        let glob = site(spelling);
        assert_eq!(glob["mapping"], "semantic", "{spelling}: {glob}");
        assert_eq!(glob["target"]["document"]["path"], target, "{glob}");
        assert_eq!(
            edge(&data, path, target)["kindCounts"]["import"],
            1,
            "{data}"
        );
    }
    let named = site("t::Local");
    assert_eq!(named["target"]["displayKey"], "src/t.rs#Local", "{named}");
    let gone = site("gone::*");
    assert_eq!(gone["target"], Value::Null, "{gone}");
    assert_eq!(gone["targetReason"], "unresolved", "{gone}");
}
