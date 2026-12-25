//! #1908: a diff across two worktrees pairs a declaration rule's instances, whose declarations
//! have another SID in each worktree.
use super::access_tests::snapshot_in;
use super::diff::{DiffSide, SemanticStanding, diff};
use super::inheritance_tests::{bind_call, produce};
use crate::references::Snapshot;
use serde_json::{Value, json};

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

fn compared(base: &Snapshot, head: &Snapshot, worktrees: bool) -> Value {
    let (base, head) = (
        super::access_tests::check(RULE, base),
        super::access_tests::check(RULE, head),
    );
    let standing = ["src/a.ts", "src/b.ts"]
        .map(|path| {
            (
                ("typescript".to_owned(), path.to_owned()),
                SemanticStanding::Complete,
            )
        })
        .into_iter()
        .collect();
    let side = |check, workspace: &'static str| DiffSide {
        check,
        standing: &standing,
        workspace: worktrees.then_some(workspace),
        guards: None,
        explain: true,
    };
    diff(side(&base, "/base"), side(&head, "/head"), &mut || Ok(())).unwrap()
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
            .collect::<std::collections::BTreeSet<_>>()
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
