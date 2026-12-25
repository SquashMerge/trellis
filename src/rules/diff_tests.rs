//! #1373: the rules diff of two `rules check` evaluations.
use super::diff::{DiffSide, DocumentPath, SemanticStanding, diff};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const GENERATION: &str = "123e4567-e89b-42d3-a456-426614174000";

fn module(path: &str) -> Value {
    json!({"sourceSetId":"source-set:v1:a","language":"rust","path":path,
        "sid":format!("sid:v1:{:032x}", path.len())})
}

/// One reference site in `path`, structural unless `semantic`.
fn site(path: &str, line: u64, semantic: bool) -> Value {
    json!({"document":{"sourceSetId":"source-set:v1:a","language":"rust","path":path},
        "kind": if semantic { "semanticBinding" } else { "structuralReference" },
        "lines":{"start":line,"end":line},"spelling":"crate::high::target"})
}

/// A `$layers` instance from `source` to `destination` (null for an unknown row), with
/// `count` references of which the first `listed` are listed.
fn pair(
    source: &str,
    destination: Option<&str>,
    status: &str,
    count: u64,
    semantic: bool,
) -> Value {
    json!({"rule":"$layers","target":module(source),
        "destination":destination.map_or(Value::Null, module),
        "sourceLayer":"low","destinationLayer":destination.map(|_| "high"),
        "status":status,"excepted":false,"exceptionReason":null,"constraints":[],
        "evidence":(0..count).map(|line| site(source, line + 1, semantic)).collect::<Vec<_>>(),
        "unresolved":[],"referenceCount":count})
}

fn checked(revision: u64, instances: Vec<Value>, partial: &[&str]) -> Value {
    json!({"rulesVersion":"rules:v2","indexGeneration":GENERATION,"indexRevision":revision,
        "rulesFile":{"path":".trellis/rules.toml","source":"checkout-config","contentHash":"0".repeat(64)},
        "instances":instances,"testOnly":[],
        "partialFiles":partial.iter().map(|path| json!({"sourceSetId":"source-set:v1:a",
            "language":"rust","path":path,"reason":"syntax_error",
            "range":{"start":0,"end":1},"subtrees":1})).collect::<Vec<_>>()})
}

fn standing(documents: &[(&str, SemanticStanding)]) -> BTreeMap<DocumentPath, SemanticStanding> {
    documents
        .iter()
        .map(|(path, standing)| (("rust".to_owned(), (*path).to_owned()), *standing))
        .collect()
}

fn run(
    base: &Value,
    base_standing: &BTreeMap<DocumentPath, SemanticStanding>,
    head: &Value,
    head_standing: &BTreeMap<DocumentPath, SemanticStanding>,
) -> Value {
    diff(
        DiffSide {
            check: base,
            standing: base_standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        DiffSide {
            check: head,
            standing: head_standing,
            workspace: None,
            guards: None,
            explain: true,
        },
        &mut || Ok(()),
    )
    .unwrap()
}

fn none(paths: &[&'static str]) -> BTreeMap<DocumentPath, SemanticStanding> {
    standing(
        &paths
            .iter()
            .map(|path| (*path, SemanticStanding::None))
            .collect::<Vec<_>>(),
    )
}

fn sources(changes: &Value) -> Vec<(String, Value)> {
    changes
        .as_array()
        .unwrap()
        .iter()
        .map(|change| {
            (
                change["source"]["path"].as_str().unwrap().to_owned(),
                change["destination"]["path"].clone(),
            )
        })
        .collect()
}

#[test]
fn a_deviation_at_head_only_is_new_and_names_its_reference() {
    let docs = none(&["src/low.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "conforms",
            0,
            false,
        )],
        &[],
    );
    let head = checked(
        2,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "deviates",
            2,
            false,
        )],
        &[],
    );
    let diff = run(&base, &docs, &head, &docs);
    assert_eq!(
        diff["counts"],
        json!({"new":1,"fixed":0,"unconfirmed":0,"unchanged":0,"exceptions":0})
    );
    let new = &diff["new"][0];
    assert_eq!(
        new["source"],
        json!({"language":"rust","path":"src/low.rs"})
    );
    assert_eq!(
        new["destination"],
        json!({"language":"rust","path":"src/high.rs"})
    );
    assert_eq!(new["base"]["status"], "conforms");
    assert_eq!(
        new["head"],
        json!({"status":"deviates","excepted":false,"referenceCount":2})
    );
    assert_eq!(
        new["sample"],
        json!({"path":"src/low.rs","lines":{"start":1,"end":1},"spelling":"crate::high::target"})
    );
    assert_eq!(
        new["nextCall"]["arguments"]["expectedBasis"]["indexRevision"],
        2
    );
    assert_eq!(
        new["nextCall"]["arguments"]["instance"]["target"],
        module("src/low.rs")
    );
    assert_eq!(diff["indexRevision"], 2);
    assert_eq!(diff["base"]["indexRevision"], 1);
    assert_eq!(diff["rulesDiffVersion"], "rules-diff:v1");
}

#[test]
fn a_deviation_gone_with_equal_evidence_is_fixed_and_both_sides_is_unchanged() {
    let docs = none(&["src/a.rs", "src/b.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![
            pair("src/a.rs", Some("src/high.rs"), "deviates", 1, false),
            pair("src/b.rs", Some("src/high.rs"), "deviates", 1, false),
        ],
        &[],
    );
    let head = checked(
        2,
        vec![pair("src/b.rs", Some("src/high.rs"), "deviates", 3, false)],
        &[],
    );
    let diff = run(&base, &docs, &head, &docs);
    assert_eq!(
        sources(&diff["fixed"]),
        [("src/a.rs".into(), json!("src/high.rs"))]
    );
    assert_eq!(diff["fixed"][0]["head"], Value::Null);
    assert_eq!(
        diff["fixed"][0]["nextCall"]["arguments"]["expectedBasis"]["indexRevision"],
        1
    );
    assert_eq!(
        sources(&diff["unchanged"]),
        [("src/b.rs".into(), json!("src/high.rs"))]
    );
    assert_eq!(diff["unchanged"][0]["base"]["referenceCount"], 1);
    assert_eq!(diff["unchanged"][0]["head"]["referenceCount"], 3);
    assert_eq!(diff["new"], json!([]));
    // A removed source has no evidence to compare: its deviations are fixed.
    let removed = run(
        &base,
        &docs,
        &checked(2, vec![], &[]),
        &none(&["src/high.rs"]),
    );
    assert_eq!(removed["counts"]["fixed"], 2);
}

#[test]
fn a_disappearance_behind_a_partial_file_is_unconfirmed() {
    let docs = none(&["src/low.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "deviates",
            1,
            false,
        )],
        &[],
    );
    for partial in ["src/low.rs", "src/high.rs"] {
        let head = checked(2, vec![], &[partial]);
        let diff = run(&base, &docs, &head, &docs);
        assert_eq!(diff["fixed"], json!([]), "{partial}");
        assert_eq!(diff["unconfirmed"][0]["direction"], "disappeared");
        assert_eq!(diff["unconfirmed"][0]["reasons"], json!(["partialFile"]));
        assert_eq!(diff["partialFiles"], json!({"base":0,"head":1}));
    }
}

#[test]
fn a_disappearance_into_unknown_references_is_unconfirmed() {
    let docs = none(&["src/low.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "deviates",
            2,
            false,
        )],
        &[],
    );
    let head = checked(2, vec![pair("src/low.rs", None, "unknown", 2, false)], &[]);
    let diff = run(&base, &docs, &head, &docs);
    assert_eq!(diff["unconfirmed"][0]["reasons"], json!(["unknownRise"]));
    assert_eq!(
        diff["unknownReferences"],
        json!({"base":{"all":0,"firstParty":0},"head":{"all":2,"firstParty":2}})
    );
    assert_eq!(
        diff["unknownBySource"],
        json!([{"source":{"language":"rust","path":"src/low.rs"},"base":0,"head":2}])
    );
    // The reverse: a deviation that only resolved is not new.
    let reverse = run(&head, &docs, &base, &docs);
    assert_eq!(reverse["new"], json!([]));
    assert_eq!(reverse["unconfirmed"][0]["direction"], "appeared");
    assert_eq!(reverse["unconfirmed"][0]["reasons"], json!(["unknownRise"]));
}

#[test]
fn a_semantic_witness_needs_semantic_evidence_on_the_other_side() {
    let base = checked(
        1,
        vec![pair("src/low.rs", Some("src/high.rs"), "deviates", 1, true)],
        &[],
    );
    let head = checked(2, vec![], &[]);
    let complete = standing(&[("src/low.rs", SemanticStanding::Complete)]);
    for weaker in [
        SemanticStanding::None,
        SemanticStanding::Projected,
        SemanticStanding::Partial,
    ] {
        let lost = standing(&[("src/low.rs", weaker)]);
        let diff = run(&base, &complete, &head, &lost);
        assert_eq!(
            diff["unconfirmed"][0]["reasons"],
            json!(["semanticEvidence"]),
            "{weaker:?}"
        );
        assert_eq!(diff["evidenceTier"], "mixed");
    }
    assert_eq!(
        run(&base, &complete, &head, &complete)["counts"]["fixed"],
        1
    );
    // A structural witness whose every site is listed cannot rest on semantic evidence.
    let structural = checked(
        1,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "deviates",
            1,
            false,
        )],
        &[],
    );
    let diff = run(&structural, &complete, &head, &none(&["src/low.rs"]));
    assert_eq!(diff["counts"]["fixed"], 1);
    assert_eq!(diff["evidenceTier"], "syntax");
    // Sites the evaluation did not list might be semantic.
    let mut sampled = pair("src/low.rs", Some("src/high.rs"), "deviates", 1, false);
    sampled["referenceCount"] = json!(60);
    let diff = run(
        &checked(1, vec![sampled], &[]),
        &complete,
        &head,
        &none(&["src/low.rs"]),
    );
    assert_eq!(
        diff["unconfirmed"][0]["reasons"],
        json!(["semanticEvidence"])
    );
}

#[test]
fn a_declaration_rule_that_turns_unknown_is_unconfirmed() {
    let declaration = |status: &str| {
        let mut target = module("src/low.rs");
        target["sid"] = json!(format!("sid:v1:{}", "b".repeat(32)));
        json!({"rule":"no-calls","target":target,"destination":null,"sourceLayer":null,
            "destinationLayer":null,"status":status,"excepted":false,"exceptionReason":null,
            "constraints":[],"evidence":[],"unresolved":[],"referenceCount":0})
    };
    let docs = none(&["src/low.rs"]);
    let base = checked(1, vec![declaration("deviates")], &[]);
    let head = checked(2, vec![declaration("unknown")], &[]);
    let diff = run(&base, &docs, &head, &docs);
    assert_eq!(diff["unconfirmed"][0]["reasons"], json!(["unknown"]));
    assert_eq!(
        diff["unconfirmed"][0]["sid"],
        json!(format!("sid:v1:{}", "b".repeat(32)))
    );
    assert_eq!(
        run(
            &base,
            &docs,
            &checked(2, vec![declaration("conforms")], &[]),
            &docs
        )["counts"]["fixed"],
        1
    );
}

#[test]
fn identities_ignore_source_sets_and_module_sids() {
    let docs = none(&["src/low.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![pair(
            "src/low.rs",
            Some("src/high.rs"),
            "deviates",
            1,
            false,
        )],
        &[],
    );
    let mut moved = pair("src/low.rs", Some("src/high.rs"), "deviates", 1, false);
    moved["target"]["sourceSetId"] = json!("source-set:v1:b");
    moved["target"]["sid"] = json!(format!("sid:v1:{}", "c".repeat(32)));
    moved["destination"]["sid"] = json!(format!("sid:v1:{}", "d".repeat(32)));
    let diff = run(&base, &docs, &checked(2, vec![moved], &[]), &docs);
    assert_eq!(diff["counts"]["unchanged"], 1);
    assert_eq!(diff["counts"]["new"], 0);
}

#[test]
fn exception_matches_that_change_are_listed() {
    let docs = none(&["src/low.rs", "src/high.rs"]);
    let mut excepted = pair("src/low.rs", Some("src/high.rs"), "deviates", 1, false);
    excepted["excepted"] = json!(true);
    let base = checked(1, vec![excepted.clone()], &[]);
    let head = checked(2, vec![], &[]);
    let diff = run(&base, &docs, &head, &docs);
    assert_eq!(diff["counts"]["exceptions"], 1);
    assert_eq!(diff["exceptions"][0]["direction"], "unmatched");
    assert_eq!(diff["counts"]["fixed"], 0);
    let diff = run(&head, &docs, &base, &docs);
    assert_eq!(diff["exceptions"][0]["direction"], "matched");
    assert_eq!(diff["counts"]["new"], 0);
}

#[test]
fn the_diff_matches_comparing_the_two_checks_and_is_deterministic() {
    let docs = none(&[
        "src/a.rs",
        "src/b.rs",
        "src/c.rs",
        "src/d.rs",
        "src/high.rs",
    ]);
    let base = checked(
        1,
        vec![
            pair("src/d.rs", Some("src/high.rs"), "deviates", 1, false),
            pair("src/a.rs", Some("src/high.rs"), "deviates", 1, false),
            pair("src/b.rs", Some("src/high.rs"), "conforms", 1, false),
        ],
        &[],
    );
    let head = checked(
        2,
        vec![
            pair("src/c.rs", Some("src/high.rs"), "deviates", 1, false),
            pair("src/b.rs", Some("src/high.rs"), "deviates", 1, false),
            pair("src/a.rs", Some("src/high.rs"), "deviates", 1, false),
        ],
        &[],
    );
    let diff = run(&base, &docs, &head, &docs);
    // The oracle: the deviating sets of each check, compared.
    let deviating = |check: &Value| -> std::collections::BTreeSet<String> {
        check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["status"] == "deviates")
            .map(|i| i["target"]["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let (before, after) = (deviating(&base), deviating(&head));
    let paths = |field: &str| -> Vec<String> {
        sources(&diff[field])
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    };
    assert_eq!(
        paths("new"),
        after.difference(&before).cloned().collect::<Vec<_>>()
    );
    assert_eq!(
        paths("fixed"),
        before.difference(&after).cloned().collect::<Vec<_>>()
    );
    assert_eq!(
        paths("unchanged"),
        before.intersection(&after).cloned().collect::<Vec<_>>()
    );
    let mut shuffled = head.clone();
    shuffled["instances"].as_array_mut().unwrap().reverse();
    assert_eq!(run(&base, &docs, &shuffled, &docs), diff);
}

/// #1459: across two worktrees, each side's hints name its own worktree, the answer reports the
/// base's rules file beside the head's, and its first limitation says each side has its own.
/// Identity and classification are the one-checkout diff's.
#[test]
fn a_diff_across_worktrees_names_each_side_and_the_base_rules_file() {
    let docs = none(&["src/a.rs", "src/b.rs", "src/high.rs"]);
    let base = checked(
        1,
        vec![pair("src/a.rs", Some("src/high.rs"), "deviates", 1, false)],
        &[],
    );
    let mut head = checked(
        2,
        vec![pair("src/b.rs", Some("src/high.rs"), "deviates", 1, false)],
        &[],
    );
    head["rulesFile"]["contentHash"] = json!("1".repeat(64));
    let side = |check, workspace| DiffSide {
        check,
        standing: &docs,
        workspace,
        guards: None,
        explain: true,
    };
    let across = diff(
        side(&base, Some("/work/base")),
        side(&head, Some("/work/head")),
        &mut || Ok(()),
    )
    .unwrap();
    let within = run(&base, &docs, &head, &docs);
    assert_eq!(across["counts"], within["counts"]);
    assert_eq!(sources(&across["new"]), sources(&within["new"]));
    assert_eq!(sources(&across["fixed"]), sources(&within["fixed"]));
    assert_eq!(
        across["new"][0]["nextCall"]["arguments"]["workspace"],
        "/work/head"
    );
    assert_eq!(
        across["fixed"][0]["nextCall"]["arguments"]["workspace"],
        "/work/base"
    );
    assert_eq!(
        across["fixed"][0]["nextCall"]["arguments"]["expectedBasis"]["indexRevision"],
        1
    );
    assert_eq!(
        across["baseWorkspace"],
        json!({"root":"/work/base","rulesFile":base["rulesFile"]})
    );
    assert_eq!(across["rulesFile"], head["rulesFile"]);
    let limitation = across["limitations"][0].as_str().unwrap();
    assert!(limitation.contains("own .trellis/rules.toml"));
    assert!(limitation.contains("unchanged can mean another declaration"));
    // One checkout: no hint names a workspace, and no base worktree is reported.
    assert!(within.get("baseWorkspace").is_none());
    assert!(
        within["new"][0]["nextCall"]["arguments"]
            .get("workspace")
            .is_none()
    );
}

/// #1744: a fixed change describes the base's instance. When the base is an older revision,
/// which Explore cannot read, it has no pointer, even with the instance conforming at the head.
#[test]
fn a_fixed_change_against_an_older_base_has_no_hint() {
    let status = |revision, status| {
        checked(
            revision,
            vec![pair("src/low.rs", Some("src/high.rs"), status, 1, false)],
            &[],
        )
    };
    let (base, head) = (status(1, "deviates"), status(2, "conforms"));
    let documents = standing(&[("src/low.rs", SemanticStanding::None)]);
    let side = |check, explain| DiffSide {
        check,
        standing: &documents,
        workspace: None,
        guards: None,
        explain,
    };
    let answer = diff(side(&base, false), side(&head, true), &mut || Ok(())).unwrap();
    assert_eq!(answer["counts"]["fixed"], 1, "{answer}");
    let fixed = &answer["fixed"][0];
    assert_eq!(fixed["head"]["status"], "conforms");
    assert!(fixed.get("nextCall").is_none(), "{answer}");
}

/// #1376 part 2: against a proposal, which explain cannot read, a change points at the base's
/// instance when there is one and has no pointer otherwise; a semantic deviation whose source
/// lost a binding (standing `projected`) is unconfirmed, never fixed; and the answer names the
/// proposal.
#[test]
fn a_proposal_side_is_conservative_and_its_hints_point_at_the_base() {
    let base = checked(
        1,
        vec![
            pair("src/low.rs", Some("src/high.rs"), "deviates", 1, true),
            pair("src/gone.rs", Some("src/high.rs"), "deviates", 1, false),
        ],
        &[],
    );
    let head = checked(
        1,
        vec![pair(
            "src/new.rs",
            Some("src/high.rs"),
            "deviates",
            1,
            false,
        )],
        &[],
    );
    let complete = standing(&[
        ("src/low.rs", SemanticStanding::Complete),
        ("src/gone.rs", SemanticStanding::None),
        ("src/new.rs", SemanticStanding::None),
    ]);
    let lost = standing(&[
        ("src/low.rs", SemanticStanding::Projected),
        ("src/new.rs", SemanticStanding::None),
    ]);
    let mut answer = diff(
        DiffSide {
            check: &base,
            standing: &complete,
            workspace: None,
            guards: None,
            explain: true,
        },
        DiffSide {
            check: &head,
            standing: &lost,
            workspace: None,
            guards: None,
            explain: false,
        },
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(answer["counts"]["new"], 1);
    assert!(answer["new"][0].get("nextCall").is_none(), "{answer}");
    assert_eq!(answer["counts"]["fixed"], 1);
    assert_eq!(answer["fixed"][0]["source"]["path"], "src/gone.rs");
    assert_eq!(
        answer["fixed"][0]["nextCall"]["arguments"]["instance"]["target"]["path"],
        "src/gone.rs"
    );
    assert_eq!(answer["counts"]["unconfirmed"], 1);
    let unconfirmed = &answer["unconfirmed"][0];
    assert_eq!(unconfirmed["source"]["path"], "src/low.rs");
    assert_eq!(unconfirmed["direction"], "disappeared");
    assert_eq!(unconfirmed["reasons"], json!(["semanticEvidence"]));
    let limitations = answer["limitations"].as_array().unwrap().len();
    super::diff::proposal_answer(
        &mut answer,
        json!({"path":".trellis/rules.toml"}),
        json!({"digest":"0".repeat(64),"files":[]}),
    );
    assert_eq!(answer["rulesFile"], json!({"path":".trellis/rules.toml"}));
    assert_eq!(answer["proposal"]["files"], json!([]));
    assert!(
        answer["limitations"][0]
            .as_str()
            .unwrap()
            .starts_with("The later side is the head with the patch applied")
    );
    assert_eq!(
        answer["limitations"].as_array().unwrap().len(),
        limitations + 1
    );
}
