//! #1908: a diff across two worktrees pairs a declaration rule's instances, whose declarations
//! have another SID in each worktree.
use super::access_tests::{check, snapshot_in};
use super::diff::{
    DiffFacts, DiffSide, DocumentPath, FactsSide, SemanticStanding, diff, diff_facts,
};
use super::inheritance_tests::{bind_calls, produce};
use super::places::{Place, Places, places};
use crate::references::Snapshot;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Whatever the role selects may not call `forbidden`. Every call of `bad1`, `bad2` and `bad3`
/// is bound to it.
const RULE: &str = "version=1\n[roles.from]\nselect={paths=['src/**']}\n[roles.bad]\nselect={name='forbidden'}\n\
    [[rules]]\nid='r'\nfor_each='from'\nforbid=[{calls='bad'}]\n";

/// A checkout with one file, whose source set is `root`'s own.
fn worktree(root: &tempfile::TempDir, path: &str, body: &str) -> Snapshot {
    let text = if path.ends_with(".rs") {
        format!("fn forbidden() {{}}\n{body}")
    } else {
        format!("function forbidden() {{}}\n{body}")
    };
    let mut snapshot = snapshot_in(root, &[(path, &text)]);
    produce(&mut snapshot);
    for callee in ["bad1", "bad2", "bad3"] {
        bind_calls(&mut snapshot, path, callee, (path, "forbidden"));
    }
    snapshot
}

/// A side's facts under `rules`, as a core digests them, and its places.
fn facts(rules: &str, snapshot: &Snapshot) -> (DiffFacts, Vec<Arc<Places>>) {
    let config = super::parse(rules).unwrap();
    let base = super::evaluate::prepare(&config, snapshot, &mut || Ok(())).unwrap();
    let facts = DiffFacts::of(&check(rules, snapshot), &mut || Ok(())).unwrap();
    (facts, base.places(&mut || Ok(())).unwrap())
}

fn standing() -> BTreeMap<DocumentPath, SemanticStanding> {
    [
        ("typescript", "src/a.ts"),
        ("typescript", "src/b.ts"),
        ("rust", "src/lib.rs"),
    ]
    .map(|(language, path)| {
        (
            (language.to_owned(), path.to_owned()),
            SemanticStanding::Complete,
        )
    })
    .into_iter()
    .collect()
}

fn compared(base: &Snapshot, head: &Snapshot, worktrees: bool) -> Value {
    compared_under((RULE, base), (RULE, head), worktrees)
}

/// Each side under its own rules. Both sides have their places, also when no worktrees are
/// compared, so only the diff itself can leave them out.
fn compared_under(base: (&str, &Snapshot), head: (&str, &Snapshot), worktrees: bool) -> Value {
    let (base, head) = (facts(base.0, base.1), facts(head.0, head.1));
    let standing = standing();
    let side = |(facts, places), workspace: &'static str| FactsSide {
        facts,
        places,
        standing: &standing,
        workspace: worktrees.then_some(workspace),
        guards: None,
        explain: true,
    };
    let (base, head) = ((&base.0, &base.1[..]), (&head.0, &head.1[..]));
    diff_facts(side(base, "/base"), side(head, "/head"), &mut || Ok(())).unwrap()
}

/// The answer across two worktrees whose one file has `base` and `head` in it.
fn across(base: &str, head: &str) -> Value {
    across_at("src/a.ts", base, head)
}

fn across_at(path: &str, base: &str, head: &str) -> Value {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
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
        // A function in one of two closures, which has no lookup key.
        (
            "function f() { [1].map(() => { function run() { bad1(); } }); [1].map(() => 1); }\n",
            1,
        ),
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
            assert_eq!(hint["instance"]["target"]["sid"], change["sid"], "{answer}");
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
        fixed["nextCall"]["arguments"]["instance"]["target"]["sid"]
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

    // Nothing pairs two SIDs then, though each side's places would.
    let elsewhere = tempfile::tempdir().unwrap();
    let body = "function run() { bad1(); }\n";
    let (base, head) = (
        worktree(&root, path, body),
        worktree(&elsewhere, path, body),
    );
    let answer = compared(&base, &head, false);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
    let answer = compared(&base, &head, true);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
}

/// A change has the later side's `sid` only where that side has an instance of the same rule.
/// Another rule's instance for the function changes nothing.
#[test]
fn a_rule_that_only_the_base_has_keeps_the_base_sid() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let body = "function run() { bad1(); }\nfunction other() { bad2(); }\n";
    let path = "src/a.ts";
    let (base, head) = (worktree(&one, path, body), worktree(&two, path, body));
    let second = "[[rules]]\nid='s'\nfor_each='from'\nrequire=[{calls='bad'}]\n";
    let both = format!("{RULE}{second}");
    let roles = &RULE[..RULE.find("[[rules]]").unwrap()];
    let only_second = format!("{roles}{second}");
    let of = |head_rules: &str| compared_under((&both, &base), (head_rules, &head), true);
    let answer = of(&only_second);
    let fixed = answer["fixed"].as_array().unwrap();
    assert_eq!(fixed.len(), 2, "{answer}");
    for change in fixed {
        assert_eq!(change["head"], Value::Null, "{answer}");
        assert_eq!(
            change["sid"], change["nextCall"]["arguments"]["instance"]["target"]["sid"],
            "{answer}"
        );
    }
    assert!(
        fixed[0]["sid"].as_str() < fixed[1]["sid"].as_str(),
        "{answer}"
    );
    // Without any rule for the function, the same rows in the same order.
    let none = format!("{roles}{}", second.replace("from", "bad"));
    assert_eq!(of(&none)["fixed"], answer["fixed"]);
}

/// Every declaration of a file has a place of its own that is the same in each worktree, also
/// one without a name or a lookup key, in each language.
#[test]
fn every_declaration_has_a_place_in_each_worktree() {
    for (path, body, alone) in [
        (
            "src/a.ts",
            "function outer() { return () => () => bad1(); }\nfunction other() { [1].map(function () { bad2(); }); }\nclass A { only() {} run() {} run() {} static { bad3(); } }\n",
            "only",
        ),
        (
            "src/a.js",
            "class A { only() {} get run() {} set run(v) {} }\n",
            "only",
        ),
        (
            "src/lib.rs",
            "mod m { struct A; impl A { fn only() { let _f = || (); } } impl A { fn other() {} } }\nfn run() {}\n#[cfg(test)]\nfn run() {}\n",
            "only",
        ),
        (
            "src/a.py",
            "class A:\n    def only(self):\n        return lambda: 1\n    def run(self):\n        pass\n    def run(self):\n        pass\n",
            "only",
        ),
        (
            "src/A.java",
            "class A { void only() { Runnable r = () -> {}; } void run(int a) {} void run(String a) {} }\n",
            "only",
        ),
    ] {
        let of = |path: &str| {
            let root = tempfile::tempdir().unwrap();
            let snapshot = snapshot_in(&root, &[(path, body)]);
            let doc = &snapshot.documents[0];
            let all = doc.declarations.iter().map(|d| d.syntax_id.as_str());
            let places = places(doc, &all.collect(), &mut || Ok(())).unwrap();
            let place = |d: &crate::native_records::Declaration| places[&d.syntax_id].clone();
            doc.declarations
                .iter()
                .map(|d| (d.name.clone(), place(d)))
                .collect::<Vec<(Option<String>, Place)>>()
        };
        let here = of(path);
        assert_eq!(here, of(path));
        let texts: BTreeSet<_> = here.iter().map(|(_, place)| &place.text).collect();
        assert_eq!(texts.len(), here.len(), "{path}");
        for (name, place) in &here {
            match name.as_deref() {
                Some(name) if name == alone => assert!(place.alone, "{path}: {name}"),
                // Java's two have a signature each.
                Some("run") if path != "src/A.java" => assert!(!place.alone, "{path}"),
                _ => {}
            }
        }
        let extension = path.rsplit_once('.').unwrap().1;
        let elsewhere = of(&format!("src/other.{extension}"));
        for ((_, one), (_, other)) in here.iter().zip(&elsewhere) {
            assert!(one.place != other.place && one.text != other.text, "{path}");
        }
    }
}

/// An `impl` block has no name, so its header tells the methods of two blocks apart, never the
/// block's position.
#[test]
fn a_method_pairs_with_the_method_of_an_impl_with_the_same_header() {
    let types = "struct A;\nstruct B;\nstruct C;\nstruct G<T>(T);\ntrait T { fn run(); }\ntrait U { fn run(); }\n";
    let bad = "{ fn run() { bad1() } }\n";
    let clean = "{ fn run() {} }\n";
    for (one, other) in [
        ("impl A", "impl B"),
        ("impl A", "impl T for A"),
        ("impl T for A", "impl U for A"),
        ("impl G<A>", "impl G<B>"),
    ] {
        // The base's deviation is gone with its block, and the other block has a new one.
        let base = format!("{types}{one} {bad}{other} {clean}");
        let head = format!("{types}{other} {bad}");
        let answer = across_at("src/lib.rs", &base, &head);
        assert_eq!(
            answer["counts"],
            counts(1, 1, 0),
            "{one}, {other}: {answer}"
        );
        // A block above it changes nothing for a standing deviation.
        let base = format!("{types}{one} {bad}");
        let head = format!("{types}{other} {clean}{one} {bad}");
        let answer = across_at("src/lib.rs", &base, &head);
        assert_eq!(
            answer["counts"],
            counts(0, 0, 1),
            "{one}, {other}: {answer}"
        );
    }
}

/// Where a file has two declarations that only their position tells apart, the position isn't
/// taken for an identity: the one with the same text pairs, and no other.
#[test]
fn equal_names_pair_only_with_the_same_text() {
    let run = |body: &str| format!("function run() {{ {body} }}\n");
    // The first is gone, the second is now the first, and it deviates only now.
    let base = run("bad1();") + &run("");
    let head = run("const added = 1; bad1();") + &run("const other = 2;");
    let answer = across(&base, &head);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
    // One more above the standing one.
    let answer = across(&run("bad1();"), &(run("") + &run("bad1();")));
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    // Two that swapped places.
    let base = run("bad1();") + &run("const kept = 1; bad2();");
    let head = run("const kept = 1; bad2();") + &run("bad1();");
    let answer = across(&base, &head);
    assert_eq!(answer["counts"], counts(0, 0, 2), "{answer}");
    // One more with another text is new.
    let answer = across(&run("bad1();"), &(run("bad1();") + &run("bad2();")));
    assert_eq!(answer["counts"], counts(1, 0, 1), "{answer}");
    // The function around it counts too: this `run` is in another `outer`.
    let outer = |body: &str| format!("function outer() {{ {body} }}\n");
    let base = outer("function run() { bad1(); }") + &outer("");
    let head = outer("") + &outer("function run() { const other = 2; bad1(); }");
    let answer = across(&base, &head);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
}

/// Methods of one type in two `impl` blocks with one header are the type's: which block one is
/// in doesn't matter.
#[test]
fn a_method_pairs_across_the_blocks_of_one_header() {
    let base = "struct A;\nimpl A { fn run() { bad1() } }\n";
    let head = "struct A;\nimpl A { fn added() {} }\nimpl A { fn run() { let _x = 1; bad1() } }\n";
    let answer = across_at("src/lib.rs", base, head);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
}

/// A position tells nothing as soon as one side has several, whether or not a rule has an
/// instance for each: a test declaration has none, and still counts.
#[test]
fn every_declaration_at_a_place_counts() {
    let run = |body: &str| format!("function run() {{ {body} }}\n");
    // One in the base, two in the head, and the other way round.
    let (one, two) = (run("bad1();"), run("") + &run("const added = 1; bad1();"));
    for (base, head) in [(&one, &two), (&two, &one)] {
        let answer = across(base, head);
        assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
    }
    let test = "#[cfg(test)]\nfn run() {}\n";
    let base = format!("fn run() {{ bad1() }}\n{test}");
    let head = format!("{test}fn run() {{ let _x = 1; bad1() }}\n");
    let answer = across_at("src/lib.rs", &base, &head);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
    // Those with one text are numbered in the same way: here the first and the second.
    let test = "#[cfg(test)]\nfn run() { bad1() }\n";
    let base = format!("{test}fn run() {{ bad2() }}\n").replace("bad1", "bad2");
    let head = format!("fn run() {{ bad2() }}\n{test}").replace("bad1", "bad2");
    let answer = across_at("src/lib.rs", &base, &head);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
}

/// The blocks of a function aren't recorded, so equal headers in it can be of two types.
#[test]
fn impl_blocks_of_one_header_in_a_function_are_several() {
    let run = |bad: &str| format!("impl A {{ fn run() {{ {bad}() }} }}");
    let other = "impl A { fn other() {} }";
    let siblings = |one: &str, two: &str| {
        format!("fn f() {{\n {{ struct A; {one} }}\n {{ struct A; {two} }}\n}}\n")
    };
    let base = siblings(&run("bad1"), other);
    let answer = across_at("src/lib.rs", &base, &siblings(other, &run("bad2")));
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
    let answer = across_at("src/lib.rs", &base, &siblings(&run("bad1"), ""));
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");

    // So can those of two unnamed constants, which are recorded.
    let constants = |one: &str, two: &str| {
        format!("const _: () = {{ struct A; {one} }};\nconst _: () = {{ struct A; {two} }};\n")
    };
    let base = constants(&run("bad1"), other);
    let answer = across_at("src/lib.rs", &base, &constants(other, &run("bad2")));
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");

    // In a module they are of one type, also when a function has the module.
    let module = |items: &str| format!("fn f() {{\n mod m {{ struct A; {items} }}\n}}\n");
    let base = module(&run("bad1"));
    let head = module(&format!("{other} {}", run("let _x = 1; bad1")));
    let answer = across_at("src/lib.rs", &base, &head);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    // Two modules of one name in one function are two.
    let modules = |one: &str, two: &str| {
        format!(
            "fn f() {{\n {{ mod m {{ struct A; {one} }} }}\n {{ mod m {{ struct A; {two} }} }}\n}}\n"
        )
    };
    let base = modules(&run("bad1"), other);
    let answer = across_at("src/lib.rs", &base, &modules(other, &run("bad2")));
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
}

/// A plain header of an `impl` block is compared as written, but for its layout and comments.
#[test]
fn a_reformatted_impl_header_is_the_same() {
    let bad = "{ fn run() { bad1() } }\n";
    let base = format!("impl<X, F: Fn(X) -> [u8; 4]> T<X> for G<F> where X: Sized {bad}");
    let head = format!(
        "impl<\n    X,\n    F: Fn(X) -> [u8; 4],\n> T<X> /* one {{ */\n    for G<F> // {{ A\nwhere\n    X: Sized,\n{bad}"
    );
    let answer = across_at("src/lib.rs", &base, &head);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    // As written: a renamed parameter makes another header.
    let head = base.replace('X', "Y");
    let answer = across_at("src/lib.rs", &base, &head);
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
}

/// Where a brace, a bracket, a string or a macro makes the end of a header unsure, the whole
/// text of the block tells it apart, so nothing new is hidden.
#[test]
fn an_impl_block_without_a_plain_header_counts_with_its_text() {
    let run = |body: &str| format!("{{ fn run() {{ {body} }} }}\n");
    let other = "{ fn other() {} }\n";
    for (one, two) in [
        (
            "impl T for [u8; (2 > 1) as usize + { 1 }]",
            "impl T for [u8; (2 > 1) as usize + { 2 }]",
        ),
        (
            "impl T for ([u8; { const S: &str = r#\"a\"}]){\"#; 1 }], A)",
            "impl T for ([u8; { const S: &str = r#\"a\"}]){\"#; 1 }], B)",
        ),
        ("impl T for ty! { A }", "impl T for ty! { B }"),
        ("impl T<{ 1 }> for A", "impl T<{ 2 }> for A"),
    ] {
        let base = format!("{one} {}{two} {other}", run("bad1()"));
        let head = format!("{one} {other}{two} {}", run("bad2()"));
        let answer = across_at("src/lib.rs", &base, &head);
        assert_eq!(answer["counts"], counts(1, 1, 0), "{one}: {answer}");
        // The same block below another one still pairs, and an edited one doesn't.
        let base = format!("{one} {}", run("bad1()"));
        let head = format!("{two} {other}{base}");
        let answer = across_at("src/lib.rs", &base, &head);
        assert_eq!(answer["counts"], counts(0, 0, 1), "{one}: {answer}");
        let head = format!("{one} {}", run("let _x = 1; bad1()"));
        let answer = across_at("src/lib.rs", &base, &head);
        assert_eq!(answer["counts"], counts(1, 1, 0), "{one}: {answer}");
    }
}

/// What the amendment (#1908) says isn't told apart, and what one edit does.
#[test]
fn what_a_place_leaves_out_is_not_told_apart() {
    // Two variants that exchanged their bodies: each text is still there.
    let variants = |unix: &str, windows: &str| {
        format!("#[cfg(unix)]\nfn run() {{ {unix} }}\n#[cfg(windows)]\nfn run() {{ {windows} }}\n")
    };
    let base = variants("bad1()", "");
    let answer = across_at("src/lib.rs", &base, &variants("", "bad1()"));
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    // One more deviation is always new, and an edited variant is another one.
    let answer = across_at("src/lib.rs", &base, &variants("bad1()", "bad1()"));
    assert_eq!(answer["counts"], counts(1, 0, 1), "{answer}");
    let answer = across_at("src/lib.rs", &base, &variants("let _x = 1; bad1()", ""));
    assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");

    // Two `impl` blocks that differ in `#[cfg]` only are one place.
    let base = "#[cfg(unix)]\nimpl A { fn run() { bad1() } }\n#[cfg(windows)]\nimpl A {}\n";
    let head = "#[cfg(unix)]\nimpl A {}\n#[cfg(windows)]\nimpl A { fn run() { bad2() } }\n";
    let answer = across_at("src/lib.rs", base, head);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");

    // Outside Java, parameters are no part of a place.
    let base = "fn run(_a: u8) { bad1() }\n";
    let head = "fn run(_a: &str, _b: u8) -> u8 { bad1(); 1 }\n";
    let answer = across_at("src/lib.rs", base, head);
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    let answer = across(
        "function run() { bad1(); }\n",
        "function run(a: string) { bad1(); }\n",
    );
    assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
}

/// An edited TypeScript implementation is told from its overload signatures.
#[test]
fn overload_signatures_are_not_at_the_implementations_place() {
    let function = |signature: &str, body: &str| {
        format!(
            "function run(a: string){signature}\nfunction run(a: number){signature}\nfunction run(a: unknown) {{ {body} }}\n"
        )
    };
    let method = |signature: &str, body: &str| {
        format!(
            "class A {{\n run(a: string){signature}\n run(a: number){signature}\n run(a: unknown) {{ {body} }}\n}}\n"
        )
    };
    for (text, with_semicolon) in [
        (&function as &dyn Fn(&str, &str) -> String, counts(0, 0, 1)),
        (&method, counts(1, 1, 0)),
    ] {
        let base = text(": void;", "bad1();");
        let answer = across(&base, &text(": void;", "const added = 1; bad1();"));
        assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
        // One that ends as a body does counts as one more at the place, which hides nothing.
        let base = text(": { a: 1 }", "bad1();");
        let answer = across(&base, &text(": { a: 1 }", "const added = 1; bad1();"));
        assert_eq!(answer["counts"], counts(1, 1, 0), "{answer}");
        // The `;` is part of a function's signature, but not of a method's.
        let closed = text(": { a: 1 };", "bad1();");
        let answer = across(&closed, &text(": { a: 1 };", "const added = 1; bad1();"));
        assert_eq!(answer["counts"], with_semicolon, "{answer}");
        let answer = across(&base, &base);
        assert_eq!(answer["counts"], counts(0, 0, 1), "{answer}");
    }
}
