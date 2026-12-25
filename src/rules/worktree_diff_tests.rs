//! #1908: a diff across two worktrees pairs a declaration rule's instances, whose declarations
//! have another SID in each worktree.
use super::access_tests::{check, snapshot_in};
use super::declarations::portable_id;
use super::diff::{
    DiffFacts, DiffSide, DocumentPath, FactsSide, SemanticStanding, diff, diff_facts,
};
use super::inheritance_tests::{bind_call, produce};
use crate::references::Snapshot;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Whatever the role selects may not call `forbidden`. Each call of `bad1`, `bad2` and `bad3`
/// is bound to it.
const RULE: &str = "version=1\n[roles.from]\nselect={paths=['src/**']}\n[roles.bad]\nselect={name='forbidden'}\n\
    [[rules]]\nid='r'\nfor_each='from'\nforbid=[{calls='bad'}]\n";

/// A checkout with one file, whose source set is `root`'s own.
fn worktree(root: &tempfile::TempDir, path: &str, body: &str) -> Snapshot {
    let text = format!("function forbidden() {{}}\n{body}");
    let mut snapshot = snapshot_in(root, &[(path, &text)]);
    produce(&mut snapshot);
    for callee in ["bad1", "bad2", "bad3"] {
        if text.contains(&format!("{callee}()")) {
            bind_call(&mut snapshot, path, callee, (path, "forbidden"));
        }
    }
    snapshot
}

/// A side's facts, as a core digests them.
fn facts(snapshot: &Snapshot) -> DiffFacts {
    let base = super::evaluate::prepare(&super::parse(RULE).unwrap(), snapshot, &mut || Ok(()));
    DiffFacts::of(&check(RULE, snapshot), &mut || Ok(()))
        .unwrap()
        .with_portable(base.unwrap().portable())
}

fn standing() -> BTreeMap<DocumentPath, SemanticStanding> {
    ["src/a.ts", "src/b.ts"]
        .map(|path| {
            (
                ("typescript".to_owned(), path.to_owned()),
                SemanticStanding::Complete,
            )
        })
        .into_iter()
        .collect()
}

fn compared(base: &Snapshot, head: &Snapshot, worktrees: bool) -> Value {
    let (base, head, standing) = (facts(base), facts(head), standing());
    let side = |facts, workspace: &'static str| FactsSide {
        facts,
        standing: &standing,
        workspace: worktrees.then_some(workspace),
        guards: None,
        explain: true,
    };
    diff_facts(side(&base, "/base"), side(&head, "/head"), &mut || Ok(())).unwrap()
}

/// The answer across two worktrees whose one file has `base` and `head` in it.
fn across(base: &str, head: &str) -> Value {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = "src/a.ts";
    let (base, head) = (worktree(&one, path, base), worktree(&two, path, head));
    // The premise: no declaration has one SID in both.
    let ids = |snapshot: &Snapshot| {
        let declarations = snapshot.documents[0].declarations.iter();
        declarations
            .map(|d| d.syntax_id.clone())
            .collect::<BTreeSet<_>>()
    };
    assert!(ids(&base).is_disjoint(&ids(&head)));
    compared(&base, &head, true)
}

fn counts(new: u64, fixed: u64, unchanged: u64) -> Value {
    json!({"new":new,"fixed":fixed,"unconfirmed":0,"unchanged":unchanged,"exceptions":0})
}

#[test]
fn a_standing_deviation_is_unchanged_across_worktrees() {
    for (body, standing) in [
        ("function run() { bad1(); }\n", 1),
        // In a closure, which counts for `run`.
        ("function run() { return () => bad1(); }\n", 1),
        // Two methods with one name, and one signature.
        (
            "class A { run() { bad1(); } }\nclass B { run() { bad2(); } }\n",
            2,
        ),
        (
            "function run() { bad1(); }\nfunction run() { bad2(); }\n",
            2,
        ),
    ] {
        let answer = across(body, &format!("const added = 1;\n{body}"));
        assert_eq!(answer["counts"], counts(0, 0, standing), "{body}{answer}");
        for change in answer["unchanged"].as_array().unwrap() {
            // The row and its hint are the later side's.
            let hint = &change["nextCall"]["arguments"];
            assert_eq!(hint["workspace"], "/head", "{answer}");
            assert_eq!(hint["target"]["sid"], change["sid"], "{answer}");
        }
    }
}

#[test]
fn a_deviation_of_one_worktree_is_new_or_fixed() {
    let (clean, bad) = (
        "function kept() { bad1(); }\nfunction run() {}\n",
        "function kept() { bad1(); }\nfunction run() { bad2(); }\n",
    );
    let answer = across(clean, bad);
    assert_eq!(answer["counts"], counts(1, 0, 1), "{answer}");
    // The base has the declaration, which conforms there.
    assert_eq!(answer["new"][0]["base"]["status"], "conforms", "{answer}");
    let answer = across(bad, clean);
    assert_eq!(answer["counts"], counts(0, 1, 1), "{answer}");
    assert_eq!(answer["fixed"][0]["head"]["status"], "conforms", "{answer}");
    let hint = &answer["fixed"][0]["nextCall"]["arguments"];
    assert_eq!(hint["workspace"], "/base", "{answer}");

    // Of two functions with one name, the one that changed is reported and the other pairs.
    let two =
        |second: &str| format!("function run() {{ bad1(); }}\nfunction run() {{ {second} }}\n");
    let answer = across(&two("bad2();"), &two(""));
    assert_eq!(answer["counts"], counts(0, 1, 1), "{answer}");

    // A function of the base only has the base's `sid`.
    let answer = across(bad, "function kept() { bad1(); }\n");
    assert_eq!(answer["counts"], counts(0, 1, 1), "{answer}");
    let fixed = &answer["fixed"][0];
    assert_eq!(fixed["head"], Value::Null, "{answer}");
    assert_eq!(
        fixed["sid"],
        fixed["nextCall"]["arguments"]["target"]["sid"]
    );
}

#[test]
fn a_file_at_another_path_does_not_pair_across_worktrees() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let body = "function run() { bad1(); }\n";
    let base = worktree(&one, "src/a.ts", body);
    let head = worktree(&two, "src/b.ts", body);
    let answer = compared(&base, &head, true);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
}

/// Two revisions of one checkout still pair by SID: the answer is the one without any identity
/// across worktrees, byte for byte.
#[test]
fn a_diff_of_two_revisions_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let path = "src/a.ts";
    let base = worktree(
        &root,
        path,
        "function kept() { bad1(); }\nfunction gone() { bad2(); }\nfunction run() {}\n",
    );
    let head = worktree(
        &root,
        path,
        "function run() { bad1(); }\nfunction kept() { return () => bad2(); }\nfunction added() { bad3(); }\n",
    );
    let answer = compared(&base, &head, false);
    assert_eq!(answer["counts"], counts(2, 1, 1), "{answer}");
    let (base, head, standing) = (check(RULE, &base), check(RULE, &head), standing());
    let side = |check| DiffSide {
        check,
        standing: &standing,
        workspace: None,
        guards: None,
        explain: true,
    };
    let by_sid = diff(side(&base), side(&head), &mut || Ok(())).unwrap();
    assert_eq!(answer.to_string(), by_sid.to_string());
}

/// Every declaration of a file has its own identity, which is the same in each worktree, also
/// one without a name or a lookup key.
#[test]
fn every_declaration_has_an_identity_across_worktrees() {
    let body = "function run() { return () => () => bad1(); }\nfunction run() { [1].map(function () { bad2(); }); }\nclass A { run() {} static { bad3(); } }\n";
    let ids = |path: &str| {
        let root = tempfile::tempdir().unwrap();
        let snapshot = worktree(&root, path, body);
        let declarations = &snapshot.documents[0].declarations;
        assert!(declarations.iter().any(|d| d.kind == "anonymousFunction"));
        let ids: Vec<_> = declarations
            .iter()
            .map(|d| portable_id(d).unwrap())
            .collect();
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
        ids
    };
    assert_eq!(ids("src/a.ts"), ids("src/a.ts"));
    let elsewhere: BTreeSet<_> = ids("src/b.ts").into_iter().collect();
    assert!(ids("src/a.ts").iter().all(|id| !elsewhere.contains(id)));
}
