//! #1273 (#1500 review): a rules diff scoped to some sources still guards every co-owner of a
//! resource, through the diff entry point that `trellis_rules_diff` and `rules diff` use.
use super::*;
use crate::indexer::{IndexOptions, index_workspace_bundle};
use crate::store::Store;
use std::{fs, sync::atomic::AtomicBool};

const RULES: &str = "version = 1\n[layers.srv]\norder = 1\npaths = [\"srv/**\"]\n[layers.web]\norder = 2\npaths = [\"web/**\"]\n[[centralize]]\nid = \"one-owner\"\nresources = [\"endpoint\"]\nowner = \"file\"\n";
const SERVER: &str = "const express = require(\"express\");\nconst app = express();\napp.get(\"/api/items/:id\", h);\nfunction h() {}\n";
const GET_ITEM: &str = "export function load(id) { return fetch(\"/api/items/\" + id); }\n";

/// The same layers with no resource rule.
const PLAIN: &str = "version = 1\n[layers.srv]\norder = 1\npaths = [\"srv/**\"]\n[layers.web]\norder = 2\npaths = [\"web/**\"]\n";

/// A published checkout of `files` and the rules, with its architecture core.
fn side(files: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files.iter().chain([&(".trellis/rules.toml", RULES)]) {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let store =
        crate::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(root.path().into()),
        store.root_id(),
        &cancel,
        |_| {},
    )
    .unwrap();
    store
        .publish_native(
            &graph,
            &capture,
            &native,
            &store.writer().unwrap(),
            store.index_baseline().unwrap(),
            &cancel,
        )
        .unwrap();
    (state, root, store)
}

/// The diff of `base` and `head`, scoped to `paths`, as the diff entry point evaluates it.
fn scoped_diff(base: &Store, head: &Store, paths: &[&str]) -> serde_json::Value {
    diff_under(RULES, base, head, paths)
}

/// [`scoped_diff`] under the rules `text`.
fn diff_under(text: &str, base: &Store, head: &Store, paths: &[&str]) -> serde_json::Value {
    diff_between(text, base, head, paths, false)
}

/// [`diff_under`], of two worktrees when `worktrees`.
fn diff_between(
    text: &str,
    base: &Store,
    head: &Store,
    paths: &[&str],
    worktrees: bool,
) -> serde_json::Value {
    let config = crate::rules::parse(text).unwrap();
    let (base, head) = (
        base.evidence_response().unwrap(),
        head.evidence_response().unwrap(),
    );
    let core = |response: &EvidenceResponse| {
        let pin = response.selected_pin(None).unwrap();
        response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap()
    };
    let (base_core, head_core) = (core(&base), core(&head));
    let parsed =
        EvidenceResponse::architecture_arguments("check", &serde_json::json!({"paths": paths}))
            .unwrap();
    let input = |response, core, workspace| DiffInput {
        response,
        config: &config,
        core,
        workspace: worktrees.then_some(workspace),
        explain: true,
    };
    EvidenceResponse::rules_diff_of(
        &parsed,
        input(&base, &base_core, "/base"),
        input(&head, &head_core, "/head"),
        &mut || Ok(()),
    )
    .unwrap()
}

fn sources(diff: &serde_json::Value, field: &str) -> Vec<(String, serde_json::Value)> {
    diff[field]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["rule"] == "one-owner")
        .map(|row| {
            (
                row["source"]["path"].as_str().unwrap().to_owned(),
                row["reasons"].clone(),
            )
        })
        .collect()
}

#[test]
fn explore_context_policy_resource_rows_keep_checkout_owners_and_test_separation() {
    let (_state, _root, store) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
        ("web/a.test.js", GET_ITEM),
    ]);
    let response = store.evidence_response().unwrap();
    let configuration = response.capture_architecture_configuration(true).unwrap();
    let core = Arc::new(
        response
            .architecture_core_at(
                response.selected_pin(None).unwrap(),
                configuration.config.as_ref(),
                false,
                &mut || Ok(()),
                &|_| {},
            )
            .unwrap(),
    );
    EvidenceResponse::app_assignment_at(configuration.config.as_ref(), &core, &mut || Ok(()))
        .unwrap();
    let parsed = EvidenceResponse::architecture_arguments(
        "check",
        &serde_json::json!({
            "paths":["web/a.js","web/a.test.js"],"limit":1
        }),
    )
    .unwrap();
    let expected = response
        .architecture_response_at(
            "check",
            &serde_json::Value::Null,
            &parsed,
            configuration.config.as_ref(),
            &core,
            &mut || Ok(()),
        )
        .unwrap();
    let context = ArchitectureContext::from_published(configuration, core, &mut || Ok(())).unwrap();
    let actual = context
        .rules(
            &BTreeSet::from(["web/a.js".into(), "web/a.test.js".into()]),
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(actual, expected);
    let instances = actual["instances"].as_array().unwrap();
    let resource = instances
        .iter()
        .find(|row| row["rule"] == "one-owner")
        .unwrap();
    assert_eq!(
        resource["status"], "deviates",
        "out-of-scope production co-owner still counts"
    );
    assert_eq!(resource["target"]["path"], "web/a.js");
    assert!(
        !instances
            .iter()
            .any(|row| row["target"]["path"] == "web/b.js")
    );
    assert!(
        actual["testOnly"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["rule"] == "one-owner"),
        "{actual}"
    );
    let destination = resource["destination"].clone();
    let selected = context
        .rules_matching(
            &BTreeSet::from(["web/a.js".into(), "web/a.test.js".into()]),
            &mut |row| row["rule"] == "one-owner" && row["destination"] == destination,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(selected["counts"]["comparable"], 1);
    assert_eq!(selected["testCounts"]["comparable"], 1);
    assert_eq!(selected["noApp"]["counts"], selected["counts"]);
    assert_eq!(
        selected["unassignedFileCount"],
        actual["unassignedFileCount"]
    );
    let empty = context
        .rules_matching(
            &BTreeSet::from(["web/a.js".into()]),
            &mut |_| false,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(empty["counts"]["comparable"], 0);
    assert_eq!(empty["noApp"]["counts"]["comparable"], 0);
}

#[test]
fn a_scoped_diff_keeps_the_guards_of_co_owners_outside_its_scope() {
    let (_s, _r, base) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    for (partner, reason) in [
        // b.js's call became unresolved.
        (
            "export function load(url) { return fetch(url); }\n",
            "unknownRise",
        ),
        // b.js became partial.
        ("function broken( {\n", "partialFile"),
    ] {
        let (_s, _r, head) = side(&[
            ("srv/app.js", SERVER),
            ("web/a.js", GET_ITEM),
            ("web/b.js", partner),
        ]);
        let diff = scoped_diff(&base, &head, &["web/a.js"]);
        assert!(sources(&diff, "fixed").is_empty(), "{diff}");
        let unconfirmed = sources(&diff, "unconfirmed");
        assert_eq!(unconfirmed.len(), 1, "{diff}");
        assert_eq!(unconfirmed[0].0, "web/a.js");
        assert!(
            unconfirmed[0]
                .1
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(reason)),
            "{diff}"
        );
        // The unscoped diff says the same of a.js, and also reports b.js.
        let whole = scoped_diff(&base, &head, &[]);
        assert!(sources(&whole, "fixed").is_empty(), "{whole}");
        assert!(
            sources(&whole, "unconfirmed")
                .iter()
                .any(|(path, _)| path == "web/b.js"),
            "{whole}"
        );
    }
    // A real fix in scope is still confirmed: b.js now calls through a.js.
    let (_s, _r, head) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        (
            "web/b.js",
            "import { load } from \"./a\";\nexport const show = load;\n",
        ),
    ]);
    let diff = scoped_diff(&base, &head, &["web/a.js"]);
    assert_eq!(
        sources(&diff, "fixed"),
        vec![("web/a.js".to_owned(), serde_json::json!([]))],
        "{diff}"
    );
}

/// #1500 review: only a resource rule makes a scoped diff evaluate each side checkout-wide.
#[test]
fn a_scoped_diff_without_a_resource_rule_evaluates_its_sources_only() {
    let (_s, _r, base) = side(&[("srv/app.js", SERVER), ("web/a.js", GET_ITEM)]);
    let (_s, _r, head) = side(&[
        ("srv/app.js", SERVER),
        ("web/a.js", GET_ITEM),
        ("web/b.js", GET_ITEM),
    ]);
    let wide = || super::WIDE_DIFF_CHECKS.with(std::cell::Cell::get);
    let before = wide();
    diff_under(PLAIN, &base, &head, &["web/a.js"]);
    diff_under(PLAIN, &base, &head, &[]);
    assert_eq!(wide(), before, "no resource rule: scoped sources only");
    // With one, each side of a scoped diff is evaluated checkout-wide once; an unscoped diff
    // needs no second pass.
    scoped_diff(&base, &head, &[]);
    assert_eq!(wide(), before);
    scoped_diff(&base, &head, &["web/a.js"]);
    assert_eq!(wide(), before + 2);
}

/// #1536: the owner's app assignment evaluates the whole checkout at a rules diff's evidence
/// bound, and the core keeps that evaluation as the diff's: it is exactly a diff side's fresh
/// evaluation. The bound changes the samples only, never an assigned layer or module.
/// Two layers, and one upward edge of 8 sites: more than the app assignment's 5 samples.
const LAYERS: &str = "version = 1\n[layers.low]\norder = 2\npaths = [\"src/low.rs\"]\n\
                      [layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n";

fn layered() -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let calls: String = (0..8)
        .map(|i| format!("fn f{i}() {{ crate::high::hook(); }}\n"))
        .collect();
    side(&[
        ("Cargo.toml", "[package]\nname = \"one\"\n"),
        ("src/lib.rs", "mod high;\nmod low;\n"),
        ("src/high.rs", "pub fn hook() {}\n"),
        ("src/low.rs", &calls),
    ])
}

/// The whole checkout's evaluation of `core` with `samples` per edge: each module's layer.
fn evaluated(
    config: &crate::rules::Config,
    core: &ArchitectureCore,
    samples: usize,
) -> Result<BTreeMap<String, Option<String>>> {
    let whole = core.references(&[], config.test_features(), samples, &mut || Ok(()))?;
    let evaluation = crate::rules::evaluate_prepared(
        config,
        core.rules(config)?,
        &whole,
        core.rules_interfaces(config)?,
        &[],
        &mut || Ok(()),
    )?;
    Ok(evaluation
        .layers
        .iter()
        .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
        .collect())
}

/// Set `core`'s rules allowance to the smallest at which the whole checkout's evaluation fits
/// at 5 samples per edge.
fn only_five_fit(config: &crate::rules::Config, core: &mut ArchitectureCore) {
    let (mut low, mut high) = (0, crate::references::work::rules_limit(1 << 20, 1 << 30));
    core.set_rules_limit_for_tests(high);
    assert!(evaluated(config, core, 5).is_ok());
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        core.set_rules_limit_for_tests(middle);
        if evaluated(config, core, 5).is_ok() {
            high = middle;
        } else {
            low = middle;
        }
    }
    core.set_rules_limit_for_tests(high);
}

#[test]
fn the_app_assignment_keeps_the_diff_evaluation_and_its_bound_moves_no_assignment() {
    let (_state, _root, store) = layered();
    let config = crate::rules::parse(LAYERS).unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    let parsed =
        EvidenceResponse::architecture_arguments("diff", &serde_json::json!({ "base": pin }))
            .unwrap();
    let diff_side = EvidenceResponse::rules_diff_side(&parsed, pin);
    let fresh =
        EvidenceResponse::rules_diff_check_at(&diff_side, &config, &core, &mut || Ok(())).unwrap();
    assert_eq!(fresh["counts"]["deviates"], 1, "{fresh}");

    let (_, part) =
        EvidenceResponse::owner_app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
    let kept = core
        .diff_check(&config.content_hash, &mut || Ok(()), |_| {
            unreachable!("the app assignment kept it")
        })
        .unwrap();
    assert_eq!(
        *kept,
        EvidenceResponse::rules_diff_facts(&config, &core, &fresh, &mut || Ok(())).unwrap()
    );
    assert_eq!(core.diff_check_evaluations_for_tests(), 0);

    // The assignment at the earlier bound of 5 samples is the same.
    let assigned = |limit: usize| {
        let whole = core
            .references(&[], config.test_features(), limit, &mut || Ok(()))
            .unwrap();
        let data = whole.data.clone();
        let evaluated = crate::rules::evaluate_prepared(
            &config,
            core.rules(&config).unwrap(),
            &whole,
            core.rules_interfaces(&config).unwrap(),
            &[],
            &mut || Ok(()),
        )
        .unwrap();
        let layers: BTreeMap<String, Option<String>> = evaluated
            .layers
            .iter()
            .map(|(path, layer)| ((*path).to_owned(), layer.map(str::to_owned)))
            .collect();
        let modules: Vec<(String, String)> = whole
            .modules
            .iter()
            .map(|module| {
                let identity = &module["identity"];
                (
                    identity["path"].as_str().unwrap().to_owned(),
                    identity["language"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        (layers, modules, data)
    };
    let (five_layers, five_modules, five) = assigned(5);
    let (layers, modules, fifty) = assigned(crate::rules::DIFF_EVIDENCE);
    assert_ne!(five, fifty, "the bound keeps fewer samples");
    assert_eq!(five_layers, layers);
    assert_eq!(five_modules, modules);
    assert_eq!(part.layers, layers);
    assert_eq!(part.modules, modules);
    assert!(
        part.layers.values().any(Option::is_some),
        "{:?}",
        part.layers
    );
}

/// #1536 (review): the diff's bound of 50 samples charges more of the rules budget than the
/// app assignment's 5. A checkout that fits at 5 but not at 50 keeps its app assignment
/// exactly as before, and an app-filtered check still answers; nothing is kept for a diff,
/// whose side then evaluates as before and fails as before.
#[test]
fn an_assignment_that_fits_only_at_five_samples_is_kept_as_before() {
    let (_state, _root, store) = layered();
    // An authored app, for an app-filtered read.
    let config = crate::rules::parse(&format!("{LAYERS}[apps.one]\nroots = [\"src\"]\n")).unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let mut core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    only_five_fit(&config, &mut core);
    let five = evaluated(&config, &core, 5).unwrap();
    let fifty = evaluated(&config, &core, crate::rules::DIFF_EVIDENCE).unwrap_err();
    assert!(fifty.to_string().starts_with("bounded_work"), "{fifty:#}");

    let (_, part) =
        EvidenceResponse::owner_app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
    assert_eq!(part.layers, five);
    assert!(
        part.layers.values().any(Option::is_some),
        "{:?}",
        part.layers
    );
    let arguments = serde_json::json!({ "app": part.apps[0].name });
    let parsed = EvidenceResponse::architecture_arguments("check", &arguments).unwrap();
    let filtered = response
        .architecture_response_at(
            "check",
            &arguments,
            &parsed,
            Some(&config),
            &core,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(filtered["counts"]["deviates"], 1, "{filtered}");

    let parsed =
        EvidenceResponse::architecture_arguments("diff", &serde_json::json!({ "base": pin }))
            .unwrap();
    let diff_side = EvidenceResponse::rules_diff_side(&parsed, pin);
    let diff = core.diff_check(&config.content_hash, &mut || Ok(()), |check| {
        let checked = EvidenceResponse::rules_diff_check_at(&diff_side, &config, &core, check)?;
        EvidenceResponse::rules_diff_facts(&config, &core, &checked, check)
    });
    assert!(
        diff.as_ref()
            .is_err_and(|error| error.to_string().starts_with("bounded_work")),
        "{diff:?}"
    );
    assert_eq!(
        core.diff_check_evaluations_for_tests(),
        1,
        "nothing was kept"
    );
}

/// #1536 (review): a failure of the caller's check is returned unchanged by the app
/// assignment, never taken for the diff evaluation's own failure: during the evaluation at 50
/// samples and its digest, and during the fallback at 5 where only 5 fit. A one-shot stop at
/// each of the check's calls in turn, as a yield to a publication whose intent then clears,
/// keeps nothing; the assignment then computes, and keeps the digest only where 50 fit.
#[test]
fn a_stop_during_the_diff_evaluation_is_returned_unchanged() {
    let (_state, _root, store) = layered();
    let config = crate::rules::parse(LAYERS).unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let build = || {
        response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap()
    };
    for bounded in [false, true] {
        let mut counted = build();
        let mut core = build();
        if bounded {
            only_five_fit(&config, &mut counted);
            only_five_fit(&config, &mut core);
        }
        let mut calls = 0;
        EvidenceResponse::owner_app_assignment_at(Some(&config), &counted, &mut || {
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert!(calls > 0);
        for stop in 1..=calls {
            let mut call = 0;
            let outcome =
                EvidenceResponse::owner_app_assignment_at(Some(&config), &core, &mut || {
                    call += 1;
                    anyhow::ensure!(call != stop, "cancelled: injected yield");
                    Ok(())
                });
            let error = outcome
                .err()
                .unwrap_or_else(|| panic!("stop {stop} of {calls} (bounded {bounded}) swallowed"));
            assert!(
                format!("{error:#}").contains("cancelled: injected yield"),
                "stop {stop} (bounded {bounded}): {error:#}"
            );
            assert!(core.app_part(Some(&config)).is_none(), "stop {stop}");
        }
        EvidenceResponse::owner_app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
        let kept = core.diff_check(&config.content_hash, &mut || Ok(()), |_| {
            anyhow::bail!("nothing kept")
        });
        assert_eq!(kept.is_ok(), !bounded, "{kept:?}");
    }
}

/// #1536 (review): only the owner keeps a rules diff's evaluation. A read whose core has no
/// app assignment yet computes it at 5 samples, exactly as before, inside its own check: a
/// read with only the checks that evaluation takes succeeds, and keeps no diff evaluation,
/// where the owner's assignment, which also evaluates at 50, would run out of them.
#[test]
fn a_cold_read_assigns_apps_at_five_samples_only() {
    let (_state, _root, store) = layered();
    let config = crate::rules::parse(LAYERS).unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let build = || {
        response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap()
    };
    let counted = build();
    let mut five = 0;
    let (_, expected) = EvidenceResponse::app_assignment_at(Some(&config), &counted, &mut || {
        five += 1;
        Ok(())
    })
    .unwrap();
    let budget = |calls: &mut usize| {
        *calls += 1;
        anyhow::ensure!(*calls <= five, "deadline_exceeded: injected read budget");
        Ok(())
    };
    let read = build();
    let mut calls = 0;
    let (_, part) =
        EvidenceResponse::app_assignment_at(Some(&config), &read, &mut || budget(&mut calls))
            .unwrap();
    assert_eq!(part.layers, expected.layers);
    assert_eq!(part.modules, expected.modules);
    let kept = read.diff_check(&config.content_hash, &mut || Ok(()), |_| {
        anyhow::bail!("nothing kept")
    });
    assert!(kept.is_err(), "a read keeps no diff evaluation");

    let owner = build();
    let mut calls = 0;
    let outcome = EvidenceResponse::owner_app_assignment_at(Some(&config), &owner, &mut || {
        budget(&mut calls)
    });
    assert!(outcome.is_err(), "the owner's assignment takes more checks");
}

/// #1908: the facts a core keeps for a diff have each declaration's identity across worktrees.
#[test]
fn a_kept_diff_evaluation_has_the_identities_across_worktrees() {
    let (_state, _root, store) = layered();
    let config = crate::rules::parse(
        "version=1\n[roles.any]\nselect={paths=['src/**']}\n[[rules]]\nid='r'\nfor_each='any'\nforbid=[{calls='any'}]\n",
    )
    .unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    let parsed =
        EvidenceResponse::architecture_arguments("diff", &serde_json::json!({ "base": pin }))
            .unwrap();
    let side = EvidenceResponse::rules_diff_side(&parsed, pin);
    let checked =
        EvidenceResponse::rules_diff_check_at(&side, &config, &core, &mut || Ok(())).unwrap();
    EvidenceResponse::owner_app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
    let kept = core
        .diff_check(&config.content_hash, &mut || Ok(()), |_| {
            unreachable!("the app assignment kept it")
        })
        .unwrap();
    let bare = crate::rules::DiffFacts::of(&checked, &mut || Ok(())).unwrap();
    let portable = core.rules(&config).unwrap().portable();
    assert!(!portable.is_empty());
    assert_eq!(*kept, bare.with_portable(portable));
}

/// #1908: a diff scoped to some sources pairs declarations across worktrees too. The base's
/// exception shows it: the later side has the declaration, so the answer names it there.
#[test]
fn a_scoped_diff_pairs_declarations_across_worktrees() {
    let files = [("src/a.js", "function run() {}\n")];
    let ((_a, _b, base), (_c, _d, head)) = (side(&files), side(&files));
    let rules = "version=1\n[roles.any]\nselect={name='run'}\n[[rules]]\nid='r'\nfor_each='any'\nforbid=[{calls='any'}]\n";
    let target = |store: &Store| {
        let config = crate::rules::parse(rules).unwrap();
        let response = store.evidence_response().unwrap();
        let pin = response.selected_pin(None).unwrap();
        let core = response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap();
        let portable = core.rules(&config).unwrap().portable();
        portable.into_keys().next().unwrap()
    };
    let (there, here) = (target(&base), target(&head));
    assert_ne!(there, here);
    let source_set = base.root_id();
    let rules = format!(
        "{rules}[[exceptions]]\nrule='r'\ntarget={{source_set='{source_set}',language='javascript',path='src/a.js',sid='{there}'}}\nreason='Reviewed.'\n"
    );
    for paths in [&["src/a.js"][..], &[]] {
        let diff = diff_between(&rules, &base, &head, paths, true);
        assert_eq!(diff["exceptions"][0]["sid"], here, "{paths:?}: {diff}");
    }
}
