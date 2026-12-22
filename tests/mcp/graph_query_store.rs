#![cfg(feature = "test-support")]
//! Store-backed call-graph reads: one admitted snapshot, trusted published evidence.
use anyhow::Result;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use trellis::{
    graph_query::{
        BoundaryReason, FrontierReason, GraphAnswer, GraphQuery, GraphResult, GraphSource, Visit,
        WarningCode,
    },
    semantic_evidence::{self as s, CoverageState, Dispatch},
    store::Store,
};

use crate::graph_fixtures;
use crate::semantic_batch_support;
use graph_fixtures::{Bind, Publisher, Spec, bind, fanout_source, syntax_id};
use semantic_batch_support::{BatchFixture, DocSpec};

const CHAIN: &str = "fn a() { b(); }\nfn b() { c(); }\nfn c() {}\n";

fn query(root: &str, producer: bool) -> GraphQuery {
    GraphQuery {
        root_syntax_id: root.into(),
        semantic_producer_id: producer.then(|| graph_fixtures::PRODUCER.into()),
        depth: 2,
        max_nodes: 150,
        max_calls: 500,
        include_external: true,
        include_tests: true,
        app_paths: None,
    }
}

fn run(store: &Store, query: &GraphQuery) -> Result<GraphAnswer> {
    store
        .evidence_response()?
        .graph_query(query, None, &mut || Ok(()))
}

fn result(answer: GraphAnswer) -> GraphResult {
    answer.outcome.expect("contract success")
}

fn index_db(state: &Path) -> PathBuf {
    std::fs::read_dir(state.join("cache/indexes"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap()
        .join("index.db")
}

fn sql(state: &Path, statements: &str) {
    let db = rusqlite::Connection::open(index_db(state)).unwrap();
    db.execute_batch(statements).unwrap();
}

fn workspace() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

fn warning_keys(result: &GraphResult) -> Vec<(WarningCode, Option<String>)> {
    result
        .warnings
        .iter()
        .map(|w| (w.code, w.provenance_id.clone()))
        .collect()
}

#[test]
fn graph_answer_is_single_revision_at_head() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); }\nfn b() {}\nfn c() {}\n")]);
    spec.bindings = vec![bind("a", 0, "b")];
    let r1 = publisher.publish(&spec);
    let mut spec = Spec::new(&[("a.rs", "fn a() { c(); }\nfn b() {}\nfn c() {}\n")]);
    spec.bindings = vec![bind("a", 0, "c")];
    let r2 = publisher.publish(&spec);
    assert_ne!(r1, r2);
    let native = publisher.native();
    let revision = native.revision.id.clone();
    let answer = run(&publisher.store, &query(&syntax_id(native, "a"), true)).unwrap();
    assert_eq!(answer.basis, r2);
    assert_eq!(answer.requested.revision_id, revision);
    assert_eq!(
        answer.requested.source_set_id,
        native.revision.source_set_id
    );
    let result = result(answer);
    assert_eq!(result.resolved_revision_id, revision);
    let ids: Vec<_> = result
        .nodes
        .iter()
        .map(|n| n.declaration.syntax_id.clone())
        .collect();
    assert_eq!(ids, vec![syntax_id(native, "a"), syntax_id(native, "c")]);
    assert_eq!(result.edges.len(), 1);
    assert_eq!(result.edges[0].visit, Visit::New);
    assert_eq!(result.edges[0].to, Some(syntax_id(native, "c")));
    for node in &result.nodes {
        assert_eq!(*node.declaration.revision_id, *revision);
    }
    for edge in &result.edges {
        assert_eq!(*edge.call.revision_id, *revision);
        let binding = edge.binding.as_ref().unwrap();
        assert_eq!(binding.join.anchor.revision_id, revision);
    }
    assert!(!result.coverage.is_empty() && !result.provenance.is_empty());
    assert!(result.coverage.iter().all(|c| c.revision_id == revision));
    assert!(result.provenance.iter().all(|p| p.revision_id == revision));
    assert!(
        result
            .provenance
            .iter()
            .all(|p| p.freshness == s::Freshness::Fresh)
    );
}

#[test]
fn stale_expected_basis_conflicts() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let spec = Spec::new(&[("a.rs", CHAIN)]);
    let r1 = publisher.publish(&spec);
    let r2 = publisher.publish(&Spec::new(&[(
        "a.rs",
        "fn a() { b(); }\nfn b() {}\nfn c() {}\n",
    )]));
    let root_id = syntax_id(publisher.native(), "a");
    let response = publisher.store.evidence_response().unwrap();
    let error = response
        .graph_query(&query(&root_id, true), Some(r1), &mut || Ok(()))
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("revision conflict: expected basis differs from admitted head")
    );
    let answer = response
        .graph_query(&query(&root_id, true), Some(r2), &mut || Ok(()))
        .unwrap();
    assert_eq!(answer.basis, r2);
}

#[test]
fn direct_and_constructor_expand_virtual_does_not() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn a() { b(); c(); d(); }\nfn b() {}\nfn c() {}\nfn d() {}\nfn e() {}\n",
    )]);
    let constructor = Bind {
        dispatch: Dispatch::Constructor,
        ..bind("a", 1, "c")
    };
    let virtual_call = Bind {
        dispatch: Dispatch::Virtual,
        possible: vec!["e".into()],
        ..bind("a", 2, "d")
    };
    spec.bindings = vec![bind("a", 0, "b"), constructor, virtual_call];
    publisher.publish(&spec);
    let native = publisher.native();
    let result = result(run(&publisher.store, &query(&syntax_id(native, "a"), true)).unwrap());
    let reasons: Vec<_> = result
        .edges
        .iter()
        .map(|e| (e.visit, e.boundary_reason))
        .collect();
    assert_eq!(
        reasons,
        vec![
            (Visit::New, BoundaryReason::None),
            (Visit::New, BoundaryReason::None),
            (Visit::Boundary, BoundaryReason::Dispatch),
        ]
    );
    let ids: Vec<_> = result
        .nodes
        .iter()
        .map(|n| n.declaration.syntax_id.clone())
        .collect();
    assert_eq!(
        ids,
        vec![
            syntax_id(native, "a"),
            syntax_id(native, "b"),
            syntax_id(native, "c"),
            syntax_id(native, "d")
        ]
    );
    // The boundary shows the declaration it reached (#557), not a possible target.
    assert_eq!(result.edges[2].to, Some(syntax_id(native, "d")));
}

/// #483: the CLI query walks traversable bindings (`boundaryReason: none`) to its depth, as
/// the MCP call graph does. Depth 0 keeps only the seed's own calls; the node limit counts
/// omitted targets.
#[test]
fn query_view_walks_direct_bindings_to_its_depth() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN)]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    let id = |name: &str| {
        publisher
            .graph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap()
            .id
            .clone()
    };
    let (a, b, c) = (id("a"), id("b"), id("c"));
    let view = |depth: usize, max_nodes: usize| {
        let query: trellis::model::ViewQuery = serde_json::from_value(serde_json::json!({
            "seed": a, "depth": depth, "maxNodes": max_nodes
        }))
        .unwrap();
        publisher.store.query_view(&query).unwrap().unwrap()
    };
    let nodes = |view: &trellis::model::ViewResult| {
        view.nodes.iter().map(|n| n.id.clone()).collect::<Vec<_>>()
    };
    let callers = |view: &trellis::model::ViewResult| {
        view.calls
            .iter()
            .map(|call| call.caller.clone())
            .collect::<Vec<_>>()
    };
    let seed_only = view(0, 40);
    assert_eq!(nodes(&seed_only), std::slice::from_ref(&a));
    assert_eq!(callers(&seed_only), std::slice::from_ref(&a));
    let one = view(1, 40);
    assert_eq!(nodes(&one), [a.clone(), b.clone()]);
    assert_eq!(callers(&one), std::slice::from_ref(&a));
    assert_eq!(one.semantic.bindings[0].target_id.as_ref(), Some(&b));
    let deep = view(5, 40);
    assert_eq!(nodes(&deep), [a.clone(), b.clone(), c.clone()]);
    assert_eq!(callers(&deep), [a.clone(), b.clone()]);
    assert_eq!(deep.semantic.bindings.len(), 2);
    assert!(!deep.truncated);
    let bounded = view(5, 1);
    assert_eq!(nodes(&bounded), std::slice::from_ref(&a));
    assert_eq!(bounded.omitted_nodes, 1);
    assert!(bounded.truncated);
}

fn sequence_steps(
    steps: &[trellis::behavior::SequenceStep],
) -> Vec<&trellis::behavior::SequenceStep> {
    let mut out = vec![];
    for step in steps {
        if step.call_id.is_some() {
            out.push(step);
        }
        out.extend(sequence_steps(&step.children));
        out.extend(sequence_steps(&step.alternate));
    }
    out
}

#[test]
fn sequence_enriches_every_occurrence_without_graph_grouping() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        (
            "a.rs",
            "fn a() { lexical_decoy(); lexical_decoy(); }\nfn lexical_decoy() {}\n",
        ),
        ("target.rs", "fn actual_target() {}\n"),
    ]);
    spec.bindings = (0..2)
        .map(|nth| Bind {
            provenance: "shared-calls".into(),
            ..bind("a", nth, "actual_target")
        })
        .collect();
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let target = syntax_id(publisher.native(), "actual_target");
    let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
    assert_eq!(graph.edges.len(), 1);
    assert_eq!(graph.edges[0].call_site_count, 2);
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert_eq!(steps.len(), 2);
    assert_ne!(steps[0].call_id, steps[1].call_id);
    for (step, call) in steps
        .iter()
        .zip(graph_fixtures::calls_of(publisher.native(), "a"))
    {
        assert_eq!(step.call_id.as_deref(), Some(call.id.as_str()));
        assert_eq!(step.target.as_deref(), Some(target.as_str()));
        let evidence = step.call_evidence.as_ref().unwrap();
        assert_eq!(evidence.boundary_reason, BoundaryReason::None);
        assert_eq!(evidence.resolution, Some(s::Resolution::Resolved));
        assert_eq!(evidence.freshness, Some(s::Freshness::Fresh));
        assert_eq!(evidence.provenance_id.as_deref(), Some("shared-calls"));
        assert!(step.resolution.is_none());
    }
    let participant = view.participants.iter().find(|p| p.id == target).unwrap();
    assert_eq!(participant.declaration.as_ref().unwrap().path, "target.rs");
    assert_eq!(view.revision, pin);
    assert!(view.semantic_warnings.is_empty());
    let syntax = trellis::behavior::build_sequence(
        pin,
        &view.seed,
        &publisher
            .store
            .source_at("a.rs", Some(pin))
            .unwrap()
            .unwrap()
            .1,
        &publisher.graph.as_ref().unwrap().calls,
        false,
    )
    .unwrap();
    fn strip(steps: &mut [trellis::behavior::SequenceStep]) {
        for step in steps {
            step.target = None;
            step.call_evidence = None;
            strip(&mut step.children);
            strip(&mut step.alternate);
        }
    }
    let mut enriched = view.steps.clone();
    strip(&mut enriched);
    assert_eq!(enriched, syntax.steps);
    std::fs::write(
        root.path().join("target.rs"),
        "changed outside published snapshot",
    )
    .unwrap();
    assert_eq!(
        publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap(),
        view
    );
}

#[test]
fn sequence_uses_engine_boundary_precedence_and_warnings() {
    for (mode, reason) in [
        ("ambiguous", BoundaryReason::Ambiguous),
        ("unresolved", BoundaryReason::Unresolved),
        ("external", BoundaryReason::External),
        ("dispatch", BoundaryReason::Dispatch),
    ] {
        let (state, root) = workspace();
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", "fn a() { b(); b(); }\nfn b() {}\n")]);
        spec.bindings = (0..2)
            .map(|nth| Bind {
                provenance: "shared".into(),
                ..bind("a", nth, "b")
            })
            .collect();
        match mode {
            "ambiguous" => {
                for b in &mut spec.bindings {
                    b.resolution = s::Resolution::Ambiguous;
                }
            }
            "unresolved" => {
                for b in &mut spec.bindings {
                    b.resolution = s::Resolution::Unresolved;
                }
            }
            "external" => {
                for b in &mut spec.bindings {
                    b.resolution = s::Resolution::External;
                }
            }
            "dispatch" => {
                for b in &mut spec.bindings {
                    b.dispatch = Dispatch::Virtual;
                    b.possible = vec!["b".into()];
                }
            }
            _ => unreachable!(),
        }
        let pin = publisher.publish(&spec);
        let seed = syntax_id(publisher.native(), "a");
        let view = publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            view.semantic.tier,
            trellis::behavior::EvidenceTier::Semantic,
            "{mode}"
        );
        let steps = sequence_steps(&view.steps);
        assert_eq!(steps.len(), 2, "{mode}");
        // External calls are incidental (#522): kept with their evidence, but hidden.
        let external = mode == "external";
        assert_eq!(
            (view.hidden_steps, view.incidental_steps),
            if external { (2, 2) } else { (0, 0) },
            "{mode}"
        );
        assert!(steps.iter().all(|step| step.hidden == external), "{mode}");
        assert!(
            steps.iter().all(|step| step.target.is_none()
                && step.call_evidence.as_ref().unwrap().boundary_reason == reason),
            "{mode}"
        );
        let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
        assert_eq!(view.semantic_warnings, graph.warnings, "{mode}");
        assert!(
            graph
                .edges
                .iter()
                .all(|edge| edge.boundary_reason == reason)
        );
    }
}

/// #522: a seed whose calls have no fresh selected binding keeps the syntax view (its
/// source-hint lanes included), and says why, instead of drawing every call as a boundary.
/// #1687: the Sequence view's `coverageIncomplete` is scoped like a callee graph's: only
/// unmeasured source inside the seed or a body the view expanded, that could hold a call,
/// warns. An opaque token tree without a `(`, or one in a function the view never searched,
/// leaves the document's `partial` native tuple silent.
#[test]
fn sequence_coverage_warning_is_scoped_to_the_bodies_it_searched() {
    for (source, line) in [
        (
            "fn a() { b(); wrap!(c()); }\nfn b() {}\nfn c() {}\n",
            Some(1),
        ),
        (
            "fn a() { b(); }\nfn b() { d(); wrap!(c()); }\nfn c() {}\nfn d() {}\n",
            Some(2),
        ),
        (
            // #1788 C3: `wrap!` in statement position would make the document prove no
            // list macro, `json!` included, so it is an expression here.
            "fn a() { b(); json![1]; }\nfn b() {}\nfn z() { let _ = wrap!(c()); }\nfn c() {}\n",
            None,
        ),
    ] {
        let (state, root) = workspace();
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", source)]);
        spec.bindings = vec![bind("a", 0, "b")];
        let pin = publisher.publish(&spec);
        let seed = syntax_id(publisher.native(), "a");
        let view = publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            view.semantic.tier,
            trellis::behavior::EvidenceTier::Semantic,
            "{source}"
        );
        let coverage: Vec<_> = view
            .semantic_warnings
            .iter()
            .filter(|warning| warning.code == WarningCode::CoverageIncomplete)
            .map(|warning| warning.message.clone())
            .collect();
        assert_eq!(
            coverage,
            line.map(|line| format!(
                "Unmeasured source in 1 searched document could hold a call of this view; first at a.rs:{line}"
            ))
            .into_iter()
            .collect::<Vec<_>>(),
            "{source}"
        );
        assert!(
            view.warnings
                .iter()
                .all(|warning| !warning.contains("Selected coverage")),
            "{source}"
        );
    }
}

/// The opaque call-shaped gap in the seed `a` that the #1687 tests below share.
const SEED_GAP: &str = "fn a() { b(); wrap!(c()); }\nfn b() {}\nfn c() {}\n";

/// #1687: a Sequence view that keeps syntax still probes its seed. With no producer, or a
/// selected producer and no fresh binding, the seed's opaque call-shaped gap warns exactly
/// as it does when a fresh binding enriches the view, and the fallback keeps its reason.
#[test]
fn sequence_syntax_fallback_still_probes_the_seed() {
    let warning =
        "Unmeasured source in 1 searched document could hold a call of this view; first at a.rs:1";
    for mode in ["fresh", "unbound", "no producer"] {
        let (state, root) = workspace();
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = match mode {
            "no producer" => Spec::syntax_only(&[("a.rs", SEED_GAP)]),
            _ => Spec::new(&[("a.rs", SEED_GAP)]),
        };
        if mode == "fresh" {
            spec.bindings = vec![bind("a", 0, "b")];
        }
        let pin = publisher.publish(&spec);
        let seed = syntax_id(publisher.native(), "a");
        let view = publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            view.semantic.tier,
            if mode == "fresh" {
                trellis::behavior::EvidenceTier::Semantic
            } else {
                trellis::behavior::EvidenceTier::Syntax
            },
            "{mode}"
        );
        assert_eq!(view.semantic.reason.is_some(), mode != "fresh", "{mode}");
        let coverage: Vec<_> = view
            .semantic_warnings
            .iter()
            .filter(|warning| warning.code == WarningCode::CoverageIncomplete)
            .map(|warning| warning.message.as_str())
            .collect();
        assert_eq!(coverage, [warning], "{mode}");
        assert_eq!(
            view.warnings.iter().filter(|w| *w == warning).count(),
            1,
            "{mode}"
        );
    }
}

/// #1687: the selected store's `graph_query` returns the record the engine scoped with the
/// store's probe: an opaque call-shaped gap in an expanded node makes the answer `partial`
/// and adds `coverageIncomplete`, even with every measured call bound.
#[test]
fn store_graph_query_scopes_partial_to_a_proved_gap() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", SEED_GAP)]);
    spec.bindings = vec![bind("a", 0, "b")];
    publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
    assert_eq!(graph.expanded.len(), 2);
    assert!(graph.partial);
    assert_eq!(
        graph
            .warnings
            .iter()
            .filter(|warning| warning.code == WarningCode::CoverageIncomplete)
            .map(|warning| warning.message.as_str())
            .collect::<Vec<_>>(),
        [
            "Unmeasured source in 1 searched document could hold a site of this answer; first at a.rs:1"
        ]
    );
    // A graph with no gap keeps the engine's labels.
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN)]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
    assert!(!graph.partial);
    assert!(graph.warnings.is_empty(), "{:?}", graph.warnings);
}

/// #1687: a shorter prefix of the store's scoped answer reuses the uncut answer's probe, as a
/// response-bytes prefix does: `a → b → c`, both calls bound, with an opaque call-shaped gap
/// in `b`. The prefix that keeps only `a → b` still expands `b` and warns exactly once.
#[test]
fn store_graph_prefix_keeps_the_uncut_probe() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn a() { b(); }\nfn b() { c(); opaque!(c()); }\nfn c() {}\n",
    )]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let b = syntax_id(publisher.native(), "b");
    let answer = run(&publisher.store, &query(&seed, true)).unwrap();
    let warning = "Unmeasured source in 1 searched document could hold a site of this answer; first at a.rs:2";
    let coverage = |graph: &GraphResult| -> Vec<String> {
        graph
            .warnings
            .iter()
            .filter(|warning| warning.code == WarningCode::CoverageIncomplete)
            .map(|warning| warning.message.clone())
            .collect()
    };
    let full = answer.outcome.as_ref().unwrap();
    assert_eq!(full.edges.len(), 2);
    assert_eq!(coverage(full), [warning]);
    for count in [1, 2] {
        let prefix = answer.prefix(count).unwrap();
        assert!(prefix.expanded.contains(&b), "{count}");
        assert!(prefix.partial, "{count}");
        assert_eq!(coverage(&prefix), [warning], "{count}");
    }
}

#[test]
fn sequence_without_fresh_bindings_falls_back_to_syntax_with_its_reason() {
    for (mode, reason) in [
        (
            "stale",
            "Semantic evidence for a.rs is stale: it was imported for an earlier version of the file. Showing syntax.",
        ),
        (
            "missing",
            "No semantic binding covers this method's calls; showing syntax.",
        ),
        (
            "failed",
            "Semantic coverage of a.rs is failed; showing syntax.",
        ),
    ] {
        let (state, root) = workspace();
        let mut publisher = Publisher::open(state.path(), root.path());
        let source = "fn a() { client.send(); b(); }\nfn b() {}\n";
        let mut spec = Spec::new(&[("a.rs", source)]);
        spec.bindings = vec![bind("a", 0, "b"), bind("a", 1, "b")];
        match mode {
            "stale" => spec.requested_version = "v2".into(),
            "missing" => spec.bindings.clear(),
            "failed" => {
                spec.states.insert("a.rs".into(), CoverageState::Failed);
            }
            _ => unreachable!(),
        }
        let pin = publisher.publish(&spec);
        let seed = syntax_id(publisher.native(), "a");
        let view = publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap();
        assert_eq!(view.semantic.tier, trellis::behavior::EvidenceTier::Syntax);
        assert_eq!(view.semantic.reason.as_deref(), Some(reason), "{mode}");
        let steps = sequence_steps(&view.steps);
        assert_eq!(steps.len(), 2, "{mode}");
        assert!(
            steps
                .iter()
                .all(|step| step.target.is_none() && step.call_evidence.is_none()),
            "{mode}"
        );
        // Exactly the syntax DTO: source-hint lanes and all.
        let mut syntax = trellis::behavior::build_sequence(
            pin,
            &view.seed,
            &publisher
                .store
                .source_at("a.rs", Some(pin))
                .unwrap()
                .unwrap()
                .1,
            &publisher.graph.as_ref().unwrap().calls,
            false,
        )
        .unwrap();
        syntax.semantic = view.semantic.clone();
        assert!(syntax.participants.len() > 1, "{mode}");
        assert_eq!(view, syntax, "{mode}");
    }
}

#[test]
fn sequence_retains_exact_selected_snapshot_and_self_target() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); }\nfn b() {}\n")]);
    spec.bindings = vec![bind("a", 0, "a")];
    let r1 = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let old = publisher
        .store
        .sequence_at(&seed, r1, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        sequence_steps(&old.steps)[0].target.as_deref(),
        Some(seed.as_str())
    );
    assert_eq!(
        old.participants
            .iter()
            .filter(|p| p.declaration.is_some())
            .count(),
        1
    );
    spec.bindings = vec![bind("a", 0, "b")];
    let r2 = publisher.publish(&spec);
    let new = publisher
        .store
        .sequence_at(&seed, r2, false)
        .unwrap()
        .unwrap();
    assert_ne!(
        sequence_steps(&new.steps)[0].target,
        sequence_steps(&old.steps)[0].target
    );
    assert_eq!(
        publisher
            .store
            .sequence_at(&seed, r1, false)
            .unwrap()
            .unwrap(),
        old
    );
}

#[test]
fn sequence_zero_and_multiple_producers_are_syntax_only() {
    for multiple in [false, true] {
        let (state, root) = workspace();
        let (pin, seed) = {
            let mut publisher = Publisher::open(state.path(), root.path());
            let mut spec = if multiple {
                Spec::new(&[("a.rs", CHAIN)])
            } else {
                Spec::syntax_only(&[("a.rs", CHAIN)])
            };
            if multiple {
                spec.bindings = vec![bind("a", 0, "b")];
            }
            let pin = if multiple {
                publisher.publish_with_semantic(&spec, graph_fixtures::add_second_producer)
            } else {
                publisher.publish(&spec)
            };
            (pin, syntax_id(publisher.native(), "a"))
        };
        let store = Store::open_for_tests(state.path(), root.path()).unwrap();
        let view = store.sequence_at(&seed, pin, false).unwrap().unwrap();
        assert!(
            sequence_steps(&view.steps)
                .iter()
                .all(|step| step.target.is_none() && step.call_evidence.is_none())
        );
        assert_eq!(
            view.warnings
                .iter()
                .any(|warning| *warning == trellis::graph_query::multiple_producers_note("rust")),
            multiple
        );
    }
}

#[test]
fn sequence_outside_sole_producer_languages_preserves_plain_syntax() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let files = [
        ("src/lib.rs", "fn lib() {}\n"),
        (
            "web/a.js",
            "function r(ok) { if (ok) client.send(); other.close(); }\n",
        ),
    ];
    let syntax_pin = publisher.publish(&Spec::syntax_only(&files));
    let seed = syntax_id(publisher.native(), "r");
    let syntax: Vec<_> = [false, true]
        .into_iter()
        .map(|show_all| {
            publisher
                .store
                .sequence_at(&seed, syntax_pin, show_all)
                .unwrap()
                .unwrap()
        })
        .collect();
    assert!(syntax.iter().all(|view| view.participants.len() > 1));
    // Spec::new publishes a Rust-only producer alongside the JavaScript seed.
    assert!(syntax.iter().all(
        |view| view.semantic.reason.as_deref() == Some(trellis::graph_query::NO_PRODUCER_NOTE)
    ));
    let semantic_pin = publisher.publish(&Spec::new(&files));
    for (show_all, mut expected) in [false, true].into_iter().zip(syntax) {
        expected.revision = semantic_pin;
        expected.semantic.reason = Some(trellis::graph_query::LANGUAGE_NOTE.into());
        let actual = publisher
            .store
            .sequence_at(&seed, semantic_pin, show_all)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}

#[test]
fn sequence_same_named_targets_keep_exact_declarations_and_constructor_dispatch() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        ("a.rs", "fn a() { b(); b(); }\nfn b() {}\n"),
        ("other.rs", "fn b() {}\n"),
    ]);
    publisher.publish(&spec);
    let native = publisher.native();
    let targets: Vec<_> = native
        .declarations
        .iter()
        .filter(|d| d.name.as_deref() == Some("b") && d.name_range.is_some())
        .map(|d| s::Target::Internal {
            syntax_id: d.syntax_id.clone(),
            document: (*d.document).clone(),
            revision_id: native.revision.id.clone(),
        })
        .collect();
    assert_eq!(targets.len(), 2);
    spec.bindings = vec![
        bind("a", 0, "b"),
        Bind {
            dispatch: Dispatch::Constructor,
            ..bind("a", 1, "b")
        },
    ];
    let pin = publisher.publish_with_semantic(&spec, |publication, _| {
        for (binding, target) in publication.call_bindings.iter_mut().zip(targets) {
            binding.declared_target = Some(target);
        }
    });
    let seed = syntax_id(publisher.native(), "a");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert_ne!(steps[0].target, steps[1].target);
    assert_eq!(
        steps[1].call_evidence.as_ref().unwrap().dispatch,
        Some(Dispatch::Constructor)
    );
    let declarations: Vec<_> = view
        .participants
        .iter()
        .filter_map(|p| p.declaration.as_ref())
        .filter(|d| d.name == "b")
        .collect();
    assert_eq!(declarations.len(), 2);
    assert_ne!(declarations[0].id, declarations[1].id);
    assert_ne!(declarations[0].path, declarations[1].path);
}

#[test]
fn sequence_constructor_can_target_exact_class_declaration() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.py", "class B:\n    pass\ndef a():\n    B()\n")]);
    spec.languages = vec![s::Language::Python];
    spec.bindings = vec![Bind {
        dispatch: Dispatch::Constructor,
        ..bind("a", 0, "B")
    }];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let target = syntax_id(publisher.native(), "B");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert_eq!(
        sequence_steps(&view.steps)[0].target.as_deref(),
        Some(target.as_str())
    );
    let participant = view.participants.iter().find(|p| p.id == target).unwrap();
    assert_eq!(participant.kind, "class");
    assert_eq!(
        participant.declaration.as_ref().unwrap().kind,
        trellis::model::SymbolKind::Class
    );
}

/// #522: a direct callee whose body would take the view past 200 steps keeps its lane and
/// arrow but is not expanded; the view says so and is truncated.
#[test]
fn sequence_expansion_respects_the_step_bound() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let body = "x(); ".repeat(200);
    let source = format!("fn a() {{ big(); }}\nfn big() {{ {body}}}\nfn x() {{}}\n");
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = vec![bind("a", 0, "big")];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let big = syntax_id(publisher.native(), "big");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].target.as_deref(), Some(big.as_str()));
    assert!(steps[0].children.is_empty());
    assert!(view.truncated);
    assert!(
        view.warnings
            .iter()
            .any(|w| w == "Sequence step limit reached; the body of big is not expanded.")
    );
}

/// #543 (owner exception to #522's rule): a logging call stays hidden even when fresh exact
/// direct evidence resolves it to a local wrapper, and it is never expanded; Show all
/// reveals it with its target.
#[test]
fn sequence_resolved_logging_wrapper_stays_hidden() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let source = "const console = { log() { helper(); } };\nfunction helper() {}\nfunction visible() {}\nfunction a() { console.log(); visible(); }\n";
    let mut spec = Spec::new(&[("a.js", source)]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![bind("a", 0, "log"), bind("log", 0, "helper")];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let log = syntax_id(publisher.native(), "log");
    for show_all in [false, true] {
        let view = publisher
            .store
            .sequence_at(&seed, pin, show_all)
            .unwrap()
            .unwrap();
        let call = sequence_steps(&view.steps)
            .into_iter()
            .find(|step| step.label == "console.log")
            .unwrap();
        assert_eq!(
            call.call_evidence.as_ref().unwrap().boundary_reason,
            BoundaryReason::None,
            "console.log resolves to the local method"
        );
        // Hidden, it takes no lane (#547); shown, it has its lane and target.
        assert_eq!(call.target.as_deref(), show_all.then_some(log.as_str()));
        assert_eq!(call.hidden, !show_all);
        assert_eq!(
            call.incidental,
            Some(trellis::behavior::IncidentalReason::Logging)
        );
        assert!(call.children.is_empty(), "never expanded");
        assert_eq!(
            (view.hidden_steps, view.incidental_steps),
            (usize::from(!show_all), 1)
        );
    }
}

/// The `nth` call of `caller` bound to an external (standard-library) declaration.
fn bind_external(caller: &str, nth: usize) -> Bind {
    Bind {
        resolution: s::Resolution::External,
        dispatch: Dispatch::Unknown,
        target: None,
        ..bind(caller, nth, "")
    }
}

/// Every step below `steps`, and the shown ones (a hidden step hides what it nests).
fn counts(steps: &[trellis::behavior::SequenceStep]) -> (usize, usize) {
    steps.iter().fold((0, 0), |(all, shown), step| {
        let (children, children_shown) = counts(&step.children);
        let (alternate, alternate_shown) = counts(&step.alternate);
        (
            all + 1 + children + alternate,
            shown + usize::from(!step.hidden) * (1 + children_shown + alternate_shown),
        )
    })
}

const COORDINATE_CALLEES: [&str; 4] = ["receive", "start_final_check", "phase_hook", "changed"];

/// A `coordinate`-shaped method (#536): more syntax steps than the visible bound, almost all
/// of them standard-library calls, with its four local callees last.
fn coordinate_spec(incidental: usize) -> Spec {
    let std: String = (0..incidental).map(|n| format!("x{n}(); ")).collect();
    let callees: String = COORDINATE_CALLEES
        .map(|name| format!("{name}(); "))
        .concat();
    let bodies: String = COORDINATE_CALLEES
        .map(|name| format!("fn {name}() {{ y(); leaf(); }}\n"))
        .concat();
    let source = format!("fn coordinate() {{ {std}{callees}}}\n{bodies}fn leaf() {{}}\n");
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = (0..incidental)
        .map(|nth| bind_external("coordinate", nth))
        .collect();
    for (nth, name) in COORDINATE_CALLEES.iter().enumerate() {
        spec.bindings
            .push(bind("coordinate", incidental + nth, name));
        spec.bindings.push(bind_external(name, 0));
        spec.bindings.push(bind(name, 1, "leaf"));
    }
    spec
}

/// #536: hidden incidental calls do not use the 200 visible steps, so a method with more
/// syntax steps than that still expands its callee lanes.
#[test]
fn sequence_hidden_incidental_steps_do_not_use_the_visible_bound() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let pin = publisher.publish(&coordinate_spec(240));
    let seed = syntax_id(publisher.native(), "coordinate");
    let leaf = syntax_id(publisher.native(), "leaf");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert!(!view.truncated, "{:?}", view.warnings);
    assert!(view.truncated_by.is_empty());
    assert_eq!(
        view.semantic.tier,
        trellis::behavior::EvidenceTier::Semantic
    );
    // 244 seed steps and 4 two-step callee bodies; only the lanes' calls are shown.
    assert_eq!(counts(&view.steps), (252, 8));
    assert_eq!((view.incidental_steps, view.hidden_steps), (244, 244));
    for name in COORDINATE_CALLEES {
        let callee = syntax_id(publisher.native(), name);
        let step = view
            .steps
            .iter()
            .find(|step| step.target.as_deref() == Some(callee.as_str()))
            .unwrap_or_else(|| panic!("{name} has a lane"));
        assert!(!step.hidden);
        assert_eq!(step.children.len(), 2, "{name} is expanded");
        assert!(
            step.children
                .iter()
                .all(|child| child.lane.as_deref() == Some(&*callee))
        );
        assert!(step.children[0].hidden, "its std call is incidental");
        assert_eq!(step.children[1].target.as_deref(), Some(leaf.as_str()));
    }
}

/// #536: Show all still respects the visible bound: the shown prefix stops at 200 steps and
/// the view is truncated with the typed `visibleSteps` reason. The callees come after the
/// 150th step, so nothing is reserved for their bodies (#542).
#[test]
fn sequence_show_all_truncates_at_the_visible_bound() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let pin = publisher.publish(&coordinate_spec(240));
    let seed = syntax_id(publisher.native(), "coordinate");
    let view = publisher
        .store
        .sequence_at(&seed, pin, true)
        .unwrap()
        .unwrap();
    assert!(view.truncated);
    assert_eq!(
        view.truncated_by,
        [trellis::behavior::SequenceLimit::VisibleSteps]
    );
    assert_eq!(counts(&view.steps), (200, 200));
    assert_eq!((view.incidental_steps, view.hidden_steps), (200, 0));
    assert!(view.steps.iter().all(|step| step.target.is_none()));
    assert!(view.warnings.iter().any(|w| w.contains("200 shown steps")));
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["truncatedBy"], serde_json::json!(["visibleSteps"]));
}

/// #542: a `coordinate`-shaped Rust method whose `?` calls each drew a call, an early-return
/// branch and a guard (300 shown steps) folds them into its calls, so its local callees
/// last in the body are within the seed's 150 steps and their lanes expand.
#[test]
fn sequence_folded_question_marks_let_callee_lanes_expand() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let tries: String = (0..100).map(|n| format!("x{n}()?; ")).collect();
    let callees: String = COORDINATE_CALLEES
        .map(|name| format!("{name}(); "))
        .concat();
    let bodies: String = COORDINATE_CALLEES
        .map(|name| format!("fn {name}() {{ leaf(); }}\n"))
        .concat();
    let source = format!(
        "fn coordinate() -> Option<()> {{ {tries}{callees}None }}\n{bodies}fn leaf() {{}}\n"
    );
    let mut spec = Spec::new(&[("a.rs", &source)]);
    for (nth, name) in COORDINATE_CALLEES.iter().enumerate() {
        spec.bindings.push(bind("coordinate", 100 + nth, name));
        spec.bindings.push(bind(name, 0, "leaf"));
    }
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "coordinate");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert!(!view.truncated, "{:?}", view.warnings);
    // 100 calls that may return early, 4 callee calls and their 4 bodies' calls.
    assert_eq!(counts(&view.steps), (108, 108));
    let tries: Vec<_> = view.steps.iter().take(100).collect();
    assert!(
        tries
            .iter()
            .all(|step| step.kind == "boundary" || step.kind == "call")
    );
    assert!(
        tries
            .iter()
            .all(|step| step.folded[0].label.starts_with("?:"))
    );
    // The inspector keeps the early return and every guard.
    assert!(
        tries
            .iter()
            .all(|step| step.folded[0].alternate[0].kind == "return")
    );
    assert!(
        tries[..99]
            .iter()
            .all(|step| step.folded[1].label == "only if the preceding path continues normally")
    );
    for name in COORDINATE_CALLEES {
        let callee = syntax_id(publisher.native(), name);
        let step = view
            .steps
            .iter()
            .find(|step| step.target.as_deref() == Some(callee.as_str()))
            .unwrap_or_else(|| panic!("{name} has a lane"));
        assert_eq!(step.children.len(), 1, "{name} is expanded");
    }
}

/// #546 review: a class constructor target keeps its lane but has no body `expand` can
/// build, so it reserves nothing: the seed keeps all 200 shown steps, in both show-all modes.
#[test]
fn sequence_class_only_target_reserves_nothing() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let calls: String = (0..220).map(|n| format!("    x{n}()\n")).collect();
    let source = format!("class B:\n    pass\ndef a():\n    B()\n{calls}");
    let mut spec = Spec::new(&[("a.py", &source)]);
    spec.languages = vec![s::Language::Python];
    spec.bindings = vec![Bind {
        dispatch: Dispatch::Constructor,
        ..bind("a", 0, "B")
    }];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let class = syntax_id(publisher.native(), "B");
    for show_all in [false, true] {
        let view = publisher
            .store
            .sequence_at(&seed, pin, show_all)
            .unwrap()
            .unwrap();
        assert_eq!(counts(&view.steps).1, 200, "show_all={show_all}");
        assert!(view.participants.iter().any(|p| p.id == class));
        assert!(
            !view
                .warnings
                .iter()
                .any(|w| w.contains("reserved for callee bodies"))
        );
    }
}

/// #542: the folded steps of an expanded body are relabelled like its other steps: prefixed
/// by the expanding step's ID and on the callee's lane.
#[test]
fn sequence_expanded_body_relabels_folded_steps() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let source = "fn a() { b(); }\nfn b() -> Option<()> { x()?; y(); None }\n";
    let mut spec = Spec::new(&[("a.rs", source)]);
    spec.bindings = vec![bind("a", 0, "b")];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let b = syntax_id(publisher.native(), "b");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let call = &view.steps[0];
    let x = &call.children[0];
    assert_eq!(x.folded.len(), 2);
    assert_eq!(call.children[1].label, "y");
    for step in x.folded.iter().chain(&x.folded[0].alternate) {
        assert!(step.id.starts_with(&format!("{}>", call.id)), "{}", step.id);
        assert_eq!(step.lane.as_deref(), Some(b.as_str()));
    }
}

/// #542: a seed with a resolved target keeps 50 of the 200 shown steps for callee bodies:
/// its own steps stop at 150, a 40-step body still expands, and a 60-step one does not.
#[test]
fn sequence_seed_reserve_leaves_room_for_callee_bodies() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let calls =
        |prefix: &str, n: usize| -> String { (0..n).map(|i| format!("{prefix}{i}(); ")).collect() };
    let source = format!(
        "fn a() {{ fits(); {} }}\nfn b() {{ wide(); {} }}\nfn fits() {{ {} }}\nfn wide() {{ {} }}\n",
        calls("x", 300),
        calls("x", 300),
        calls("y", 40),
        calls("y", 60)
    );
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = vec![bind("a", 0, "fits"), bind("b", 0, "wide")];
    let pin = publisher.publish(&spec);
    for show_all in [false, true] {
        let a = syntax_id(publisher.native(), "a");
        let view = publisher
            .store
            .sequence_at(&a, pin, show_all)
            .unwrap()
            .unwrap();
        assert_eq!(view.steps.len(), 150, "the seed keeps 150 steps");
        assert_eq!(view.steps[0].children.len(), 40, "fits is expanded");
        assert_eq!(counts(&view.steps), (190, 190));
        assert_eq!(
            view.truncated_by,
            [trellis::behavior::SequenceLimit::VisibleSteps]
        );
        assert!(
            view.warnings
                .iter()
                .any(|w| w.contains("150 shown steps of the method, 50 reserved"))
        );

        let b = syntax_id(publisher.native(), "b");
        let view = publisher
            .store
            .sequence_at(&b, pin, show_all)
            .unwrap()
            .unwrap();
        assert_eq!(counts(&view.steps), (150, 150));
        assert!(view.steps[0].children.is_empty(), "wide does not fit in 50");
        assert!(
            view.warnings
                .iter()
                .any(|w| w == "Sequence step limit reached; the body of wide is not expanded.")
        );
    }

    // Without a resolved target nothing is reserved: the seed shows 200 steps.
    let syntax = Spec::new(&[("c.rs", &format!("fn c() {{ {} }}\n", calls("x", 300)))]);
    let pin = publisher.publish(&syntax);
    let c = syntax_id(publisher.native(), "c");
    let view = publisher
        .store
        .sequence_at(&c, pin, false)
        .unwrap()
        .unwrap();
    assert_eq!(counts(&view.steps), (200, 200));
}

/// #536: a callee body is hidden before it is admitted, so a body of 250 incidental calls
/// expands; with Show all those calls are shown, so the same body does not fit and is
/// refused with the typed `visibleSteps` reason.
#[test]
fn sequence_callee_incidental_steps_use_no_visible_room() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let std: String = (0..250).map(|n| format!("x{n}(); ")).collect();
    let source = format!("fn a() {{ big(); }}\nfn big() {{ {std}leaf(); }}\nfn leaf() {{}}\n");
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = (0..250).map(|nth| bind_external("big", nth)).collect();
    spec.bindings.push(bind("big", 250, "leaf"));
    spec.bindings.push(bind("a", 0, "big"));
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let leaf = syntax_id(publisher.native(), "leaf");

    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert!(!view.truncated, "{:?}", view.warnings);
    assert_eq!(counts(&view.steps), (252, 2));
    assert_eq!(view.steps[0].children.len(), 251);
    assert_eq!(
        view.steps[0].children[250].target.as_deref(),
        Some(leaf.as_str())
    );
    assert_eq!((view.incidental_steps, view.hidden_steps), (250, 250));

    let all = publisher
        .store
        .sequence_at(&seed, pin, true)
        .unwrap()
        .unwrap();
    assert_eq!(counts(&all.steps), (1, 1));
    assert!(all.steps[0].children.is_empty());
    assert_eq!(
        all.truncated_by,
        [trellis::behavior::SequenceLimit::VisibleSteps]
    );
    assert!(
        all.warnings
            .iter()
            .any(|w| w == "Sequence step limit reached; the body of big is not expanded.")
    );
}

/// #541 review: Rust chain groups are steps too, so grouping 600 incidental three-call
/// chains (1800 calls) stops at the work bound instead of retaining 2400 steps; nothing
/// measured is lost.
#[test]
fn sequence_chain_groups_count_toward_the_work_bound() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let chains: String = (0..600).map(|n| format!("obj{n}.a().b().c();")).collect();
    let source = format!("fn run() {{ {chains} }}\n");
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = (0..1800).map(|nth| bind_external("run", nth)).collect();
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "run");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert_eq!(counts(&view.steps), (2000, 0));
    assert_eq!(
        sequence_steps(&view.steps).len(),
        1800,
        "every call is kept"
    );
    assert_eq!(
        view.steps
            .iter()
            .filter(|step| step.kind == "group")
            .count(),
        200
    );
    assert!(
        view.warnings
            .iter()
            .any(|w| w.contains("Chain grouping traversal truncated"))
    );
}

/// #536: hidden steps use no visible room but still count toward the hard work bound, so
/// hostile input stays bounded: a seed is built to at most 2000 steps, and a callee body
/// that would take the view past them is not expanded.
#[test]
fn sequence_work_bound_holds_for_hidden_steps() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let calls = |n: usize| (0..n).map(|n| format!("x{n}(); ")).collect::<String>();
    let source = format!(
        "fn huge() {{ {} }}\nfn a() {{ big(); }}\nfn big() {{ {} }}\n",
        calls(2500),
        calls(2000)
    );
    let mut spec = Spec::new(&[("a.rs", &source)]);
    spec.bindings = (0..2500).map(|nth| bind_external("huge", nth)).collect();
    spec.bindings
        .extend((0..2000).map(|nth| bind_external("big", nth)));
    spec.bindings.push(bind("a", 0, "big"));
    let pin = publisher.publish(&spec);

    let huge = syntax_id(publisher.native(), "huge");
    let view = publisher
        .store
        .sequence_at(&huge, pin, false)
        .unwrap()
        .unwrap();
    assert_eq!(counts(&view.steps), (2000, 0));
    assert_eq!(
        view.truncated_by,
        [trellis::behavior::SequenceLimit::WorkSteps]
    );
    assert_eq!(view.incidental_steps, 2000);

    let a = syntax_id(publisher.native(), "a");
    let view = publisher
        .store
        .sequence_at(&a, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert_eq!(steps.len(), 1);
    assert!(
        steps[0].children.is_empty(),
        "1 + 2000 steps exceed the work bound"
    );
    assert_eq!(
        view.truncated_by,
        [trellis::behavior::SequenceLimit::WorkSteps]
    );
    assert!(
        view.warnings
            .iter()
            .any(|w| w == "Sequence work limit reached; the body of big is not expanded.")
    );
}

/// #522: a step the syntax adapter already hid (a standalone `console.log`) that is also
/// bound external is incidental once, not hidden twice.
#[test]
fn sequence_incidental_step_already_hidden_is_counted_once() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.js",
        "function a() { console.log(1); b(); }\nfunction b() {}\n",
    )]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = vec![
        Bind {
            resolution: s::Resolution::External,
            dispatch: Dispatch::Unknown,
            ..bind("a", 0, "b")
        },
        bind("a", 1, "b"),
    ];
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert!(steps[0].hidden);
    assert_eq!(
        steps[0].call_evidence.as_ref().unwrap().boundary_reason,
        BoundaryReason::External
    );
    assert_eq!((view.hidden_steps, view.incidental_steps), (1, 1));
}

#[test]
fn sequence_source_hints_do_not_consume_resolved_lane_budget() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let calls: String = (0..21)
        .map(|n| format!("const v{n}={{}}; v{n}.go();\n"))
        .collect();
    let source = format!("function a() {{ {calls} }}\nfunction b() {{}}\n");
    let mut spec = Spec::new(&[("a.js", &source)]);
    spec.languages = vec![s::Language::Javascript];
    spec.bindings = (0..21).map(|nth| bind("a", nth, "b")).collect();
    let pin = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    assert_eq!(view.participants.len(), 2);
    assert!(
        sequence_steps(&view.steps)
            .iter()
            .all(|step| step.target.is_some() && step.kind == "call")
    );
    assert!(!view.truncated, "{:?}", view.warnings);
}

#[test]
fn sequence_corrupt_binding_fails_without_partial_result() {
    let (state, root) = workspace();
    let (pin, seed) = {
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", CHAIN)]);
        spec.bindings = vec![bind("a", 0, "b")];
        let pin = publisher.publish(&spec);
        (pin, syntax_id(publisher.native(), "a"))
    };
    sql(
        state.path(),
        "PRAGMA ignore_check_constraints=ON; UPDATE semantic_coverage_freshness SET freshness='bogus'",
    );
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let error = store.sequence_at(&seed, pin, false).unwrap_err();
    assert!(
        error.to_string().contains("incompatible_index"),
        "{error:#}"
    );
}

#[test]
fn published_freshness_is_trusted_not_recomputed() {
    let (state, root) = workspace();
    let root_id = {
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", CHAIN)]);
        spec.bindings = vec![bind("a", 0, "b")];
        publisher.publish(&spec);
        let id = syntax_id(publisher.native(), "a");
        let fresh = result(run(&publisher.store, &query(&id, true)).unwrap());
        assert_eq!(fresh.edges[0].visit, Visit::New);
        id
    };
    sql(
        state.path(),
        "UPDATE semantic_coverage_freshness SET freshness='possiblyStale' WHERE freshness='fresh'",
    );
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let result = result(run(&store, &query(&root_id, true)).unwrap());
    assert_eq!(result.edges[0].visit, Visit::Boundary);
    assert_eq!(result.edges[0].boundary_reason, BoundaryReason::Stale);
    assert!(warning_keys(&result).contains(&(WarningCode::StaleEvidence, None)));
}

#[test]
fn failed_refresh_returns_labelled_history_and_no_old_bindings() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); }\nfn b() {}\n")]);
    spec.bindings = vec![bind("a", 0, "b")];
    spec.declaration_bindings = vec!["a".into()];
    publisher.publish(&spec);
    let r1_revision = publisher.native().revision.id.clone();
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); b(); }\nfn b() {}\n")]);
    spec.states.insert("a.rs".into(), CoverageState::Failed);
    publisher.publish(&spec);
    let native = publisher.native();
    let result = result(run(&publisher.store, &query(&syntax_id(native, "a"), true)).unwrap());
    assert_eq!(result.edges.len(), 2);
    assert!(result.edges.iter().all(|e| e.binding.is_none()
        && e.visit == Visit::Boundary
        && e.boundary_reason == BoundaryReason::MissingEvidence));
    let producer_rows: Vec<_> = result
        .coverage
        .iter()
        .filter(|c| c.producer_id == graph_fixtures::PRODUCER)
        .collect();
    assert_eq!(producer_rows.len(), 2);
    assert!(
        producer_rows
            .iter()
            .any(|c| c.revision_id == native.revision.id && c.state == CoverageState::Failed)
    );
    assert!(
        producer_rows
            .iter()
            .any(|c| c.revision_id == r1_revision && c.state == CoverageState::Complete)
    );
    let history: Vec<_> = result
        .provenance
        .iter()
        .filter(|p| p.revision_id == r1_revision)
        .collect();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, "decl-a");
    assert_eq!(history[0].freshness, s::Freshness::Stale);
    // #1687: the failed tuple adds no `coverageIncomplete`; its unbound calls are unproven.
    assert_eq!(
        warning_keys(&result),
        vec![(WarningCode::StaleEvidence, Some("decl-a".to_string()))]
    );
    assert!(result.partial);
}

/// #1687: a failed semantic tuple hides no site that native measurement saw. A measured call
/// in it that names the target has no proven binding, so it is unproven and the graph is
/// partial, in both directions. A node in the same failed document with no such call is not.
#[test]
fn a_failed_semantic_tuple_is_partial_only_through_its_unproven_sites() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); }\nfn b() {}\nfn c() {}\n")]);
    spec.states.insert("a.rs".into(), CoverageState::Failed);
    publisher.publish(&spec);
    let native = publisher.native();
    let failed = |result: &GraphResult| {
        assert!(
            result
                .coverage
                .iter()
                .any(|row| row.producer_id == graph_fixtures::PRODUCER
                    && row.selected
                    && row.state == CoverageState::Failed)
        );
    };
    // Callees of `a`: its call to `b` is unbound.
    let callees = result(run(&publisher.store, &query(&syntax_id(native, "a"), true)).unwrap());
    failed(&callees);
    assert_eq!(callees.edges.len(), 1);
    assert_eq!(
        callees.edges[0].boundary_reason,
        BoundaryReason::MissingEvidence
    );
    assert!(callees.partial);
    // Callers of `b`: the same unbound site names it.
    let callers = result(
        publisher
            .store
            .evidence_response()
            .unwrap()
            .graph_query_directed(
                &query(&syntax_id(native, "b"), true),
                trellis::graph_query::GraphDirection::Callers,
                None,
                &mut || Ok(()),
            )
            .unwrap(),
    );
    failed(&callers);
    assert_eq!(callers.omitted.evidence, Some(1));
    assert!(callers.partial);
    // `c` has no call and none names it: the failed tuple alone does not make it partial.
    for direction in [
        trellis::graph_query::GraphDirection::Callees,
        trellis::graph_query::GraphDirection::Callers,
    ] {
        let alone = result(
            publisher
                .store
                .evidence_response()
                .unwrap()
                .graph_query_directed(
                    &query(&syntax_id(native, "c"), true),
                    direction,
                    None,
                    &mut || Ok(()),
                )
                .unwrap(),
        );
        failed(&alone);
        assert!(alone.edges.is_empty(), "{direction:?}");
        assert!(!alone.partial, "{direction:?}");
        assert!(
            !warning_keys(&alone).contains(&(WarningCode::CoverageIncomplete, None)),
            "{direction:?}"
        );
    }
}

#[test]
fn corrupt_stored_row_is_typed_without_partial_result() {
    let (state, root) = workspace();
    let root_id = {
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", CHAIN)]);
        spec.bindings = vec![bind("a", 0, "b")];
        publisher.publish(&spec);
        syntax_id(publisher.native(), "a")
    };
    sql(
        state.path(),
        "PRAGMA ignore_check_constraints=ON; UPDATE semantic_coverage_freshness SET freshness='bogus'",
    );
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    assert!(run(&store, &query(&root_id, true)).is_err());
}

#[test]
fn in_scope_missing_coverage_row_is_typed_corruption() {
    for sequence in [false, true] {
        let (state, root) = workspace();
        let (root_id, pin) = {
            let mut publisher = Publisher::open(state.path(), root.path());
            let pin = publisher.publish(&Spec::new(&[("a.rs", CHAIN)]));
            (syntax_id(publisher.native(), "a"), pin)
        };
        sql(
            state.path(),
            "PRAGMA foreign_keys=OFF; DELETE FROM semantic_coverage WHERE path='a.rs'",
        );
        let store = Store::open_for_tests(state.path(), root.path()).unwrap();
        let error = if sequence {
            store.sequence_at(&root_id, pin, false).unwrap_err()
        } else {
            run(&store, &query(&root_id, true)).err().unwrap()
        };
        assert!(
            error
                .to_string()
                .contains("missing producer coverage tuple"),
            "{error:#}"
        );
    }
}

#[test]
fn out_of_scope_root_with_producer_is_missing_evidence() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let spec = Spec::new(&[
        ("src/lib.rs", "fn lib() {}\n"),
        (
            "web/a.js",
            "function r() { f(); g(); }\nfunction f() {}\nfunction g() {}\n",
        ),
    ]);
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "r");
    let result = result(run(&publisher.store, &query(&root_id, true)).unwrap());
    assert_eq!(result.edges.len(), 2);
    assert!(
        result
            .edges
            .iter()
            .all(|e| e.boundary_reason == BoundaryReason::MissingEvidence)
    );
    assert!(
        result
            .coverage
            .iter()
            .all(|c| c.producer_id != graph_fixtures::PRODUCER)
    );
    assert!(
        result
            .coverage
            .iter()
            .all(|c| c.document_path == "web/a.js")
    );
    drop(result);
    let again = result_of(run(&publisher.store, &query(&root_id, true)));
    assert_eq!(again.edges.len(), 2);
}

fn result_of(answer: Result<GraphAnswer>) -> GraphResult {
    result(answer.unwrap())
}

const CONTRADICTED: &str = "fn a() { b(); }\nfn b() {}\nfn c() {}\nfn d() {}\n";

/// #466: contradictory evidence at one call site, published the way the importer does it: one
/// ambiguous row per provenance, all sharing `call_id`, each carrying the full candidate union.
fn publish_contradicted(publisher: &mut Publisher) -> trellis::model::IndexPin {
    let mut spec = Spec::new(&[("a.rs", CONTRADICTED)]);
    spec.bindings = [("amb-3", "d"), ("amb-1", "b"), ("amb-2", "c")]
        .into_iter()
        .map(|(provenance, target)| Bind {
            resolution: s::Resolution::Ambiguous,
            provenance: provenance.into(),
            ..bind("a", 0, target)
        })
        .collect();
    publisher.publish(&spec)
}

#[test]
fn ambiguous_call_rows_answer_graph_sequence_and_navigation_without_recovery() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let pin = publish_contradicted(&mut publisher);
    let seed = syntax_id(publisher.native(), "a");
    let names = |ids: &[&str]| -> Vec<String> {
        ids.iter()
            .map(|n| syntax_id(publisher.native(), n))
            .collect()
    };
    let expected_internal = names(&["b", "c", "d"]);

    let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
    assert_eq!(graph.edges.len(), 1);
    let edge = &graph.edges[0];
    assert_eq!(edge.visit, Visit::Boundary);
    assert_eq!(edge.boundary_reason, BoundaryReason::Ambiguous);
    let binding = edge.binding.as_ref().expect("ambiguous binding");
    assert_eq!(binding.resolution, s::Resolution::Ambiguous);
    assert_eq!(binding.provenance_id, "amb-1");
    assert_eq!(
        binding.candidates.len(),
        4,
        "three internal targets and one external"
    );
    let mut internal: Vec<_> = binding
        .candidates
        .iter()
        .filter_map(|t| match t {
            s::Target::Internal { syntax_id, .. } => Some(syntax_id.clone()),
            s::Target::External { .. } => None,
        })
        .collect();
    internal.sort();
    let mut expected = expected_internal.clone();
    expected.sort();
    assert_eq!(internal, expected);
    let proofs: Vec<_> = graph
        .provenance
        .iter()
        .filter(|p| p.producer_id == graph_fixtures::PRODUCER)
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(proofs, vec!["amb-1", "amb-2", "amb-3"]);
    assert_eq!(
        warning_keys(&graph),
        vec![(WarningCode::BindingAmbiguous, Some("amb-1".into()))]
    );

    let view = publisher
        .store
        .sequence_at(&seed, pin, false)
        .unwrap()
        .unwrap();
    let steps = sequence_steps(&view.steps);
    assert_eq!(steps.len(), 1);
    let evidence = steps[0].call_evidence.as_ref().unwrap();
    assert!(steps[0].target.is_none());
    assert_eq!(evidence.boundary_reason, BoundaryReason::Ambiguous);
    assert_eq!(evidence.resolution, Some(s::Resolution::Ambiguous));
    assert_eq!(evidence.provenance_id.as_deref(), Some("amb-1"));
    assert_eq!(view.semantic_warnings, graph.warnings);

    let navigation = publisher
        .store
        .navigation_at(
            &serde_json::from_value(serde_json::json!({"expectedRevision":pin,"path":"a.rs",
                "line":1,"semanticProducerId":graph_fixtures::PRODUCER}))
            .unwrap(),
        )
        .unwrap();
    assert!(navigation.targets.iter().all(|t| t.reason != "call"));
    assert!(!publisher.store.recovery_pending_for_tests());
}

/// #1102: producer facts at one call site that assert at most one target between them are
/// published as one row per provenance, and read as one call. scip-typescript gives one
/// occurrence per declaration of a merged library symbol, so real imports hold thousands.
#[test]
fn agreeing_call_rows_answer_graph_and_sequence_without_recovery() {
    let unresolved = |provenance: &str| Bind {
        resolution: s::Resolution::Unresolved,
        target: None,
        dispatch: s::Dispatch::Unknown,
        provenance: provenance.into(),
        ..bind("a", 0, "b")
    };
    let resolved = |provenance: &str| Bind {
        provenance: provenance.into(),
        ..bind("a", 0, "b")
    };
    for (case, bindings, expected) in [
        (
            "unresolved rows",
            vec![
                unresolved("row-2"),
                unresolved("row-1"),
                unresolved("row-3"),
            ],
            ("row-1", BoundaryReason::Unresolved),
        ),
        (
            "resolved rows",
            vec![resolved("row-2"), resolved("row-1")],
            ("row-1", BoundaryReason::None),
        ),
        (
            "an unresolved row beside the target",
            vec![unresolved("row-1"), resolved("row-2")],
            ("row-2", BoundaryReason::None),
        ),
    ] {
        let (state, root) = workspace();
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", CONTRADICTED)]);
        spec.bindings = bindings;
        // Publication validates these rows: they are legitimate stored data.
        let pin = publisher.publish(&spec);
        let seed = syntax_id(publisher.native(), "a");
        let target = syntax_id(publisher.native(), "b");
        let (provenance, reason) = expected;
        let bound = reason == BoundaryReason::None;

        let graph = result(run(&publisher.store, &query(&seed, true)).unwrap());
        assert_eq!(graph.edges.len(), 1, "{case}");
        let edge = &graph.edges[0];
        assert_eq!(edge.boundary_reason, reason, "{case}");
        assert_eq!(
            edge.to.as_deref(),
            bound.then_some(target.as_str()),
            "{case}"
        );
        let binding = edge.binding.as_ref().expect("selected binding");
        assert_eq!(binding.provenance_id, provenance, "{case}");
        assert!(warning_keys(&graph).is_empty(), "{case}");

        let view = publisher
            .store
            .sequence_at(&seed, pin, false)
            .unwrap()
            .unwrap();
        let steps = sequence_steps(&view.steps);
        assert_eq!(steps.len(), 1, "{case}");
        let evidence = steps[0].call_evidence.as_ref().unwrap();
        assert_eq!(evidence.boundary_reason, reason, "{case}");
        assert_eq!(
            evidence.provenance_id.as_deref(),
            Some(provenance),
            "{case}"
        );
        assert_eq!(steps[0].target.is_some(), bound, "{case}");

        // Neither read reports the index as damaged, so no re-index is scheduled.
        assert!(!publisher.store.recovery_pending_for_tests(), "{case}");
    }
}

/// Rows of one call that assert more than one target without all being ambiguous cannot be
/// published, so on read they are still corruption.
#[test]
fn contradictory_rows_for_one_call_stay_typed_corruption() {
    let (state, root) = workspace();
    let (pin, seed) = {
        let mut publisher = Publisher::open(state.path(), root.path());
        let pin = publish_contradicted(&mut publisher);
        (pin, syntax_id(publisher.native(), "a"))
    };
    sql(
        state.path(),
        "PRAGMA foreign_keys=OFF; \
         DELETE FROM semantic_call_candidates WHERE binding_id IN \
           (SELECT binding_id FROM semantic_call_bindings WHERE (payload_id,provenance_ordinal) IN \
             (SELECT payload_id,ordinal FROM semantic_provenance WHERE provenance_id='amb-2')); \
         UPDATE semantic_call_bindings SET resolution='unresolved' \
           WHERE (payload_id,provenance_ordinal) IN \
             (SELECT payload_id,ordinal FROM semantic_provenance WHERE provenance_id='amb-2');",
    );
    for path in ["graph", "sequence"] {
        let store = Store::open_for_tests(state.path(), root.path()).unwrap();
        let error = if path == "sequence" {
            store.sequence_at(&seed, pin, false).unwrap_err()
        } else {
            run(&store, &query(&seed, true)).err().unwrap()
        };
        assert!(
            error
                .to_string()
                .contains("contradictory call bindings match one call"),
            "{path}: {error:#}"
        );
        // The MCP and HTTP boundaries report a graph read failure; sequence reports itself.
        assert_eq!(
            store.recovery_pending_for_tests(),
            path == "sequence",
            "{path}"
        );
    }
}

#[test]
fn high_fanout_syntax_only_store() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    publisher.publish(&Spec::syntax_only(&[("a.rs", &fanout_source(600))]));
    let result = result(
        run(
            &publisher.store,
            &query(&syntax_id(publisher.native(), "root"), false),
        )
        .unwrap(),
    );
    assert_eq!(result.nodes.len(), 1);
    assert_eq!(result.edges.len(), 500);
    assert!(
        result
            .edges
            .iter()
            .all(|e| e.boundary_reason == BoundaryReason::MissingEvidence)
    );
    assert_eq!(result.frontier.len(), 1);
    assert_eq!(result.frontier[0].reason, FrontierReason::CallLimit);
    assert_eq!(result.frontier[0].next_ordinal, None);
    assert_eq!(result.omitted.call_limit, 100);
    assert_eq!(result.frontier[0].omitted_calls, 100);
    assert!(result.truncated && result.partial);
    assert_eq!(warning_keys(&result), vec![(WarningCode::SyntaxOnly, None)]);
}

#[test]
fn shared_proof_duplicates_group_but_distinct_proofs_do_not() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", "fn a() { b(); b(); b(); }\nfn b() {}\n")]);
    spec.bindings = vec![
        bind("a", 0, "b"),
        Bind {
            provenance: "call-a-0".into(),
            ..bind("a", 1, "b")
        },
        bind("a", 2, "b"),
    ];
    publisher.publish(&spec);
    let native = publisher.native();
    let root_id = syntax_id(native, "a");
    let calls = graph_fixtures::calls_of(native, "a");
    let result = result(run(&publisher.store, &query(&root_id, true)).unwrap());
    assert_eq!(result.nodes.len(), 2);
    assert_eq!(result.edges.len(), 2);
    assert_eq!(result.edges[0].call_site_count, 2);
    assert_eq!(result.edges[0].call, *calls[0]);
    assert_eq!(
        result.edges[0].binding.as_ref().unwrap().call_id.as_ref(),
        Some(&calls[0].id)
    );
    assert_eq!(result.edges[0].visit, Visit::New);
    assert_eq!(result.edges[1].call_site_count, 1);
    assert_eq!(result.edges[1].call, *calls[2]);
    assert_eq!(result.edges[1].visit, Visit::Seen);
    assert!(!result.partial && !result.truncated);
    assert!(result.frontier.is_empty());
    assert_eq!(
        result.omitted.filtered
            + result.omitted.call_limit
            + result.omitted.depth
            + result.omitted.response_bytes,
        0
    );
}

#[test]
fn internal_priority_preserves_closure_and_node_limit_does_not_demote() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn a() { outside(); b(); unknown(); }\nfn b() { c(); }\nfn c() {}\n",
    )]);
    spec.bindings = vec![
        Bind {
            resolution: s::Resolution::External,
            target: None,
            ..bind("a", 0, "unused")
        },
        bind("a", 1, "b"),
        bind("b", 0, "c"),
    ];
    publisher.publish(&spec);
    let native = publisher.native();
    let root_id = syntax_id(native, "a");
    let b_id = syntax_id(native, "b");
    let c_id = syntax_id(native, "c");
    let included = result(
        run(
            &publisher.store,
            &GraphQuery {
                max_calls: 2,
                ..query(&root_id, true)
            },
        )
        .unwrap(),
    );
    assert_eq!(
        included
            .edges
            .iter()
            .map(|edge| edge.to.as_deref())
            .collect::<Vec<_>>(),
        vec![Some(b_id.as_str()), Some(c_id.as_str())]
    );
    assert_eq!(
        included
            .nodes
            .iter()
            .map(|node| (&node.declaration.syntax_id, node.depth))
            .collect::<Vec<_>>(),
        vec![(&root_id, 0), (&b_id, 1), (&c_id, 2)]
    );
    assert_eq!(included.omitted.call_limit, 2);
    assert!(
        included
            .frontier
            .iter()
            .all(|frontier| frontier.node_id == root_id
                && frontier.reason == FrontierReason::CallLimit
                && frontier.next_ordinal.is_none())
    );

    let refused = result(
        run(
            &publisher.store,
            &GraphQuery {
                max_calls: 1,
                max_nodes: 1,
                ..query(&root_id, true)
            },
        )
        .unwrap(),
    );
    assert_eq!(refused.edges.len(), 1);
    assert_eq!(refused.edges[0].call.spelling.as_deref(), Some("b"));
    assert_eq!(refused.edges[0].boundary_reason, BoundaryReason::NodeLimit);
    assert_eq!(refused.omitted.call_limit, 2);
    assert_eq!(refused.frontier[0].reason, FrontierReason::NodeLimit);
    assert_eq!(refused.frontier[0].target_id.as_ref(), Some(&b_id));
    assert_eq!(refused.frontier[0].omitted_calls, 0);
}

#[test]
fn duplicate_name_store() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        ("a.rs", "fn a() { dup(); }\nfn dup() {}\n"),
        ("b.rs", "fn dup() {}\n"),
    ]);
    spec.bindings = vec![bind("a", 0, "dup")];
    publisher.publish(&spec);
    let native = publisher.native();
    let a_id = syntax_id(native, "a");
    let dup_in_a = native
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("dup") && d.document.path == "a.rs")
        .unwrap()
        .syntax_id
        .clone();
    let dup_in_b = native
        .declarations
        .iter()
        .find(|d| d.name.as_deref() == Some("dup") && d.document.path == "b.rs")
        .unwrap()
        .syntax_id
        .clone();
    assert_ne!(dup_in_a, dup_in_b);
    let result = result(run(&publisher.store, &query(&a_id, true)).unwrap());
    let ids: Vec<_> = result
        .nodes
        .iter()
        .map(|n| n.declaration.syntax_id.clone())
        .collect();
    assert_eq!(result.edges.len(), 1);
    let target = result.edges[0].to.clone().unwrap();
    // The fixture resolves the name to its first declaration; only that duplicate expands.
    assert!(target == dup_in_a || target == dup_in_b);
    let other = if target == dup_in_a {
        &dup_in_b
    } else {
        &dup_in_a
    };
    assert_eq!(ids, vec![a_id, target]);
    assert!(!ids.contains(other));
}

#[test]
fn check_closure_runs_for_nodes_and_local_calls_and_its_error_aborts() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN)]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "a");
    let response = publisher.store.evidence_response().unwrap();
    let mut calls = 0;
    let answer = response
        .graph_query(
            &GraphQuery {
                depth: 5,
                ..query(&root_id, true)
            },
            None,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap();
    // Three nodes, two scanned local calls, and the #1687 probe of the one expanded document.
    assert_eq!(calls, 6);
    assert_eq!(result(answer).nodes.len(), 3);

    let mut calls = 0;
    let error = response
        .graph_query(
            &GraphQuery {
                depth: 5,
                ..query(&root_id, true)
            },
            None,
            &mut || {
                calls += 1;
                if calls == 2 {
                    anyhow::bail!("deadline_exceeded: test abort");
                }
                Ok(())
            },
        )
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "deadline_exceeded: test abort");
    assert_eq!(calls, 2);
}

/// Runs in a child process with the phase-hook environment; see the parent test below.
#[test]
#[ignore = "runs only as the child of call_graph_node_hook_fires_once_per_dequeued_node"]
fn call_graph_node_hook_child() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN)]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "a");
    let answer = run(
        &publisher.store,
        &GraphQuery {
            depth: 5,
            ..query(&root_id, true)
        },
    )
    .unwrap();
    assert_eq!(result(answer).nodes.len(), 3);
}

#[test]
fn call_graph_node_hook_fires_once_per_dequeued_node() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("phase.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let child_test = child_test_name("call_graph_node_hook_child");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            child_test.as_str(),
            "--ignored",
            "--test-threads=1",
        ])
        .env("TRELLIS_TEST_MCP_PHASE", "call_graph_node")
        .env("TRELLIS_TEST_MCP_PHASE_SOCKET", &socket)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + trellis::testing::HANG_BACKSTOP;
    let mut seen = 0;
    while seen < 3 {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(trellis::testing::HANG_BACKSTOP))
                    .unwrap();
                let mut line = Vec::new();
                let mut byte = [0u8; 1];
                while stream.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {
                    line.push(byte[0]);
                }
                assert_eq!(line, b"call_graph_node");
                stream.write_all(&[1]).unwrap();
                seen += 1;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "child never reached the hook");
                assert!(child.try_wait().unwrap().is_none(), "child exited early");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{error}"),
        }
    }
    assert!(child.wait().unwrap().success());
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
}

#[test]
fn frozen_answer_prefixes_preserve_ancestor_closure_without_sql() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        ("a.rs", "fn a() { b(); }\n"),
        ("b.rs", "fn b() { c(); }\n"),
        ("c.rs", "fn c() { d(); }\nfn d() {}\n"),
    ]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c"), bind("c", 0, "d")];
    publisher.publish(&spec);
    let native = publisher.native();
    let root_id = syntax_id(native, "a");
    let b_id = syntax_id(native, "b");
    let c_id = syntax_id(native, "c");
    let mut answer = run(&publisher.store, &query(&root_id, true)).unwrap();
    let full = result(answer.clone());
    assert_eq!(full.edges.len(), 2);
    assert_eq!(full.omitted.depth, 1);
    drop(publisher);
    std::fs::remove_file(root.path().join("a.rs")).unwrap();
    std::fs::remove_file(root.path().join("b.rs")).unwrap();
    std::fs::remove_file(root.path().join("c.rs")).unwrap();

    for count in 0..=full.edges.len() {
        let prefix = answer.prefix(count).unwrap();
        assert_eq!(prefix, answer.prefix(count).unwrap(), "count={count}");
        assert_eq!(prefix.request, full.request);
        assert_eq!(prefix.edges, full.edges[..count]);
        let ids: Vec<_> = prefix
            .nodes
            .iter()
            .map(|node| node.declaration.syntax_id.as_str())
            .collect();
        let expected_ids: Vec<_> = match count {
            0 => vec![root_id.as_str()],
            1 => vec![root_id.as_str(), b_id.as_str()],
            _ => vec![root_id.as_str(), b_id.as_str(), c_id.as_str()],
        };
        assert_eq!(ids, expected_ids);
        assert!(
            prefix
                .edges
                .iter()
                .all(|edge| ids.contains(&edge.from.as_str())
                    && edge.to.as_deref().is_none_or(|to| ids.contains(&to)))
        );
        assert!(
            prefix
                .frontier
                .iter()
                .all(|frontier| ids.contains(&frontier.node_id.as_str()))
        );
        assert_eq!(
            prefix.omitted.response_bytes,
            u64::from(count < full.edges.len())
        );
        assert_eq!(prefix.omitted.depth, u64::from(count == full.edges.len()));
        assert_eq!(prefix.omitted.call_limit, 0);
        assert_eq!(
            prefix
                .provenance
                .iter()
                .filter(|proof| proof.producer_id == graph_fixtures::PRODUCER)
                .count(),
            count
        );
        assert_eq!(
            prefix
                .coverage
                .iter()
                .filter(|row| row.producer_id == graph_fixtures::PRODUCER)
                .count(),
            count + 1
        );
    }
    assert_eq!(answer.prefix(full.edges.len()).unwrap(), full);
    let unread = "sid:v1:ffffffffffffffffffffffffffffffff";
    assert!(answer.facts.locate(unread).is_err());
}

fn cli(home: &Path, args: &[&str]) -> serde_json::Value {
    let mut cmd = trellis::testing::owned(Command::new(env!("CARGO_BIN_EXE_trellis")));
    crate::child::run_cli_json(
        cmd.env("HOME", home)
            .env("TRELLIS_TEST_DAEMON_PID_FILE", home.join("daemon.pid"))
            .env(crate::child::DAEMON_STDERR, home.join("daemon.stderr"))
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_DATA_HOME")
            .stdin(std::process::Stdio::null())
            .args(args),
        format_args!("trellis {}", args.first().copied().unwrap_or_default()),
    )
}

/// A real SCIP capture of `run() -> target()` at r1, imported as a batch against the live r1 native revision.
fn import_scip_capture(home: &Path, root: &Path, index_db: &Path) {
    let mut fixture = BatchFixture::from_published(index_db, root).reference("scip-typescript");
    let a = DocSpec::new("src/A.js")
        .occurrence(&[0, 9, 12], &[], "pkg run.", 1)
        .occurrence(&[0, 16, 22], &[0, 16, 24], "pkg target.", 0)
        .symbol("pkg run.", 26, &[]);
    let b = DocSpec::new("src/B.js")
        .occurrence(&[0, 9, 15], &[], "pkg target.", 1)
        .symbol("pkg target.", 26, &[]);
    fixture.artifact("javascript", vec![a, b]);
    let (descriptor, digest) = fixture.write(&root.join(".trellis-semantic-batch"));
    cli(
        home,
        &[
            "semantic",
            "import",
            "--workspace",
            root.to_str().unwrap(),
            "--batch",
            descriptor.to_str().unwrap(),
            "--batch-sha256",
            &digest,
        ],
    );
}

/// One source line of `caller`, and the callee token that the producer resolved there: its
/// column, and its text. `name` is what the fixture calls `target`, in six bytes.
pub(super) struct MacroLine<'a> {
    pub text: &'a str,
    pub at: i32,
    /// Whether the sidecar says that the macro's body makes the call, at no name in the source,
    /// instead of calling the `target` at `at`.
    pub from_body: bool,
    pub callee: &'a str,
    pub name: &'a str,
}

impl MacroLine<'_> {
    /// The callee's columns.
    fn span(&self) -> [i32; 2] {
        [self.at, self.at + self.callee.len() as i32]
    }
}

/// The captured fixture's line.
const USE: MacroLine<'static> = MacroLine {
    text: "    passthrough!(target());\n",
    at: 17,
    from_body: false,
    callee: "target",
    name: "target",
};

pub(super) struct ReferenceCheckout {
    pub temp: tempfile::TempDir,
    pub identity: trellis::store::topology::WorkspaceIdentity,
    pub topology: trellis::store::topology::TopologyRoots,
    pub caller: String,
    pub target: String,
    pub entry: String,
}

impl ReferenceCheckout {
    pub(super) fn publish(with_native_call: bool) -> Self {
        Self::publish_repeated(with_native_call, 1)
    }

    pub(super) fn publish_repeated(with_native_call: bool, references: u16) -> Self {
        Self::prepare(with_native_call, references, None, None, &USE)
    }

    /// #1690: the same checkout, imported from a resident rust-analyzer run whose expansion
    /// sidecar says that the first `calls` of the `references` in-macro uses are calls, each
    /// passed to the macro at the use site. The others have no annotation.
    pub(super) fn publish_expanded(with_native_call: bool, references: u16, calls: u16) -> Self {
        Self::prepare(with_native_call, references, None, Some(calls), &USE)
    }

    /// The same run, whose sidecar instead says that the bodies of the first `calls` macros
    /// call `target`.
    pub(super) fn publish_generated(references: u16, calls: u16) -> Self {
        let usage = MacroLine {
            from_body: true,
            ..USE
        };
        Self::prepare(true, references, None, Some(calls), &usage)
    }

    /// The same run over one producer call, on the source line `usage` gives.
    pub(super) fn publish_expanded_line(usage: &MacroLine<'_>) -> Self {
        Self::prepare(true, 1, None, Some(1), usage)
    }

    /// The same indexed bytes with no producer, a covered capture, or a capture
    /// with an independent uncovered region. Only the generated import knows origin.
    pub(super) fn coverage_case(publish: bool, mixed: bool) -> Self {
        Self::prepare(true, 1, Some((publish, mixed)), None, &USE)
    }

    fn prepare(
        with_native_call: bool,
        references: u16,
        coverage: Option<(bool, bool)>,
        calls: Option<u16>,
        usage: &MacroLine<'_>,
    ) -> Self {
        use protobuf::Message;
        use std::{
            fs,
            sync::{Arc, atomic::AtomicBool},
        };
        use trellis::semantic_batch::{BatchLimits, testing};

        const SOURCE: &str = "src/lib.rs";
        const ENDPOINT: &str = "src/endpoint.rs";
        let extra = i32::from(references - 1);
        let mut text =
            include_str!("../fixtures/scip-rust-analyzer-reference-gap/workspace/src/lib.rs")
                .replace("fn target() {}", "fn unused() {}")
                .replace(USE.text, &usage.text.repeat(usize::from(references)))
                .replace("    target();\n", &format!("    {}();\n", usage.name));
        // The captured ranges hold for a name of the same length.
        assert_eq!(usage.name.len(), USE.name.len());
        let endpoint = format!("pub fn {}() {{}}\n", usage.name);
        if !with_native_call {
            text = text.replace(&format!("    {}();\n", usage.name), "\n");
        }
        text.push_str("pub fn entry() { caller(); }\n");
        if coverage.is_some() {
            text.push_str("use crate::endpoint::target;\nmod endpoint;\n");
        }
        let temp = tempfile::tempdir().unwrap();
        let mut files = vec![
            (
                "Cargo.toml",
                include_str!("../fixtures/scip-rust-analyzer-reference-gap/workspace/Cargo.toml"),
            ),
            (SOURCE, text.as_str()),
            (ENDPOINT, endpoint.as_str()),
        ];
        if coverage.is_some() {
            files.extend([
                (
                    "src/uncovered.rs",
                    "pub fn unchecked() { passthrough!(target()); }\n",
                ),
                (
                    "src/test_refs.rs",
                    "#[test]\nfn test_ref() { passthrough!(target()); }\n",
                ),
                (
                    ".trellis/rules.toml",
                    "version = 1\n[layers.api]\norder = 1\npaths = [\"src/endpoint.rs\"]\n",
                ),
            ]);
        }
        let (identity, topology) =
            crate::mcp_protocol::published_inactive_checkout(temp.path(), &files);
        let root = &identity.root;
        let store = trellis::testing::retry_admission(|| {
            Store::open(
                topology.clone(),
                trellis::store::topology::WorkspaceIdentity::discover(Some(root), root)?,
            )
        });
        let native = store.index_baseline().unwrap();
        let mut batch = BatchFixture::from_published(&topology.index_db(&identity), root)
            .reference("rust-analyzer");
        let docs = batch.paths("rust");
        let mut capture =
            scip::types::Index::parse_from_bytes(&batch.scip_bytes("rust", &docs)).unwrap();
        capture.documents = scip::types::Index::parse_from_bytes(include_bytes!(
            "../fixtures/scip-rust-analyzer-reference-gap/documents.scip"
        ))
        .unwrap()
        .documents;
        // Split the captured target into another indexed file. Keep the original
        // use and its byte offsets, including the measured call in the mixed case.
        let source = &mut capture.documents[0];
        let mut definition = source.occurrences.remove(
            source
                .occurrences
                .iter()
                .position(|row| row.range == [1, 7, 13] && row.symbol.ends_with(" target()."))
                .unwrap(),
        );
        source.occurrences.retain(|row| {
            row.range == [2, 7, 13]
                || (row.symbol == definition.symbol
                    && (with_native_call || row.range.first() != Some(&4)))
        });
        if extra != 0 {
            // Scale just the captured in-macro use for a frame-boundary fixture.
            let mut usage = None;
            for row in &mut source.occurrences {
                match row.range[0] {
                    2 => {
                        if let [_, _, end_line, _] = row.enclosing_range.as_mut_slice() {
                            *end_line += extra;
                        }
                    }
                    3 => usage = Some(row.clone()),
                    4 => row.range[0] += extra,
                    _ => unreachable!("captured witness range"),
                }
            }
            let usage = usage.expect("captured macro reference");
            source.occurrences.extend((1..=extra).map(|lines| {
                let mut use_at = usage.clone();
                use_at.range[0] += lines;
                use_at
            }));
            source.occurrences.sort_by(|a, b| a.range.cmp(&b.range));
        }
        for row in &mut source.occurrences {
            if (3..=3 + extra).contains(&row.range[0]) {
                row.range.splice(1.., usage.span());
            }
        }
        // A measured edge into the recovered use's owner, independent of that use.
        let caller_symbol = source
            .occurrences
            .iter()
            .find(|row| row.range == [2, 7, 13])
            .unwrap()
            .symbol
            .clone();
        source.occurrences.push(scip::types::Occurrence {
            range: vec![6 + extra, 17, 23],
            enclosing_range: vec![6 + extra, 17, 25],
            symbol: caller_symbol,
            ..Default::default()
        });
        if coverage.is_some() {
            source.occurrences.push(scip::types::Occurrence {
                range: vec![7, 21, 27],
                symbol: definition.symbol.clone(),
                ..Default::default()
            });
        }
        let (symbols, retained) = std::mem::take(&mut source.symbols)
            .into_iter()
            .partition(|symbol| symbol.symbol == definition.symbol);
        source.symbols = retained;
        definition.range = vec![0, 7, 13];
        definition.enclosing_range = vec![0, 0, 18];
        if let Some((_, mixed)) = coverage {
            let occurrence = |line, start, symbol| scip::types::Occurrence {
                range: vec![line, start, start + 6],
                symbol,
                ..Default::default()
            };
            let mut unproved = scip::types::Document {
                relative_path: "src/uncovered.rs".into(),
                language: "rust".into(),
                ..Default::default()
            };
            if mixed {
                unproved.occurrences.push(occurrence(
                    0,
                    34,
                    "rust-analyzer cargo reference-gap 0.1.0 missing().".into(),
                ));
            }
            capture.documents.extend([
                unproved,
                scip::types::Document {
                    relative_path: "src/test_refs.rs".into(),
                    language: "rust".into(),
                    occurrences: vec![occurrence(1, 29, definition.symbol.clone())],
                    ..Default::default()
                },
            ]);
        }
        capture.documents.push(scip::types::Document {
            relative_path: ENDPOINT.into(),
            language: "rust".into(),
            symbols,
            occurrences: vec![definition],
            ..Default::default()
        });
        const ID: &str = "16840000000000000000000000000000";
        let dir = match calls {
            // A run's batch is in its private run directory, which retention looks up.
            Some(_) => trellis::producer::state::StateDir::open(&topology, &identity)
                .unwrap()
                .create_run_dir(ID)
                .unwrap()
                .canonicalize()
                .unwrap(),
            None => root.join(".trellis-semantic-batch"),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let imported = match (coverage, calls) {
            (Some((publish, _)), _) => Some(publish),
            (None, Some(_)) => Some(true),
            (None, None) => None,
        };
        let pin = match imported {
            Some(false) => native,
            Some(true) => {
                use trellis::{
                    producer::batch::{self, BatchSpec},
                    semantic_batch::{
                        BatchCounters, StageInput, StageOwner, descriptor::GenerationOrigin,
                        stage_batch,
                    },
                };
                fs::create_dir_all(dir.join("out")).unwrap();
                let origin = match calls {
                    Some(_) => GenerationOrigin::TrellisRun,
                    None => GenerationOrigin::OwnerPickup,
                };
                let input = StageInput::generated(root, origin, ID, &dir).unwrap();
                if calls.is_some() {
                    // A run's artifact names its private worktree and the reported version.
                    let metadata = capture.metadata.as_mut().unwrap();
                    metadata.project_root = input.project_roots[0].clone();
                    metadata.tool_info.as_mut().unwrap().version =
                        "1.99.1 (58cf8f9c 2026-10-13)".into();
                }
                let artifact = capture.write_to_bytes().unwrap();
                fs::write(dir.join(batch::ARTIFACT_PATH), &artifact).unwrap();
                let sidecar =
                    calls.map(|calls| expansion_sidecar(root, &capture, &artifact, calls, usage));
                let pin = trellis::scip_admission::pinned_producer_by_id("rust-analyzer").unwrap();
                let written = store
                    .with_native_reader(native, |reader| {
                        batch::write_batch(
                            reader,
                            &BatchSpec {
                                pin: &pin,
                                languages: &["rust"],
                                workspace: root,
                                dir: &dir,
                                generation: match calls {
                                    Some(_) => run_generation(ID),
                                    None => batch::pickup_generation(ID),
                                },
                                snapshot: false,
                                delta: None,
                                nested: None,
                                expansions: sidecar.as_ref().map(|sidecar| batch::Expansions {
                                    root: Some(sidecar),
                                    budget: trellis::expansions::Budget::of(
                                        &BatchLimits::PRODUCTION,
                                    ),
                                }),
                            },
                        )
                    })
                    .unwrap();
                let mut admitted = stage_batch(
                    &store,
                    &input,
                    StageOwner {
                        request_id: "1684",
                        incarnation: "1",
                    },
                    &written.descriptor,
                    &written.descriptor_sha256,
                    &BatchLimits::PRODUCTION,
                    &mut BatchCounters::default(),
                    &cancel,
                )
                .unwrap();
                let joined = testing::continue_staged_join(
                    &mut admitted,
                    &store,
                    &BatchLimits::PRODUCTION,
                    &cancel,
                )
                .unwrap();
                let writer = store.publication_for_tests().unwrap();
                store
                    .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
                    .unwrap()
            }
            None => {
                let ordinal = batch.artifact("rust", docs);
                batch.override_artifact_raw(ordinal, capture.write_to_bytes().unwrap());
                let (descriptor, digest) = batch.write(&dir);
                let (mut admitted, joined, _) = testing::stage_and_join_admitted(
                    &store,
                    root,
                    &descriptor,
                    &digest,
                    &BatchLimits::PRODUCTION,
                    Default::default(),
                    &cancel,
                )
                .unwrap();
                let writer = store.publication_for_tests().unwrap();
                store
                    .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
                    .unwrap()
            }
        };
        let (snapshot, _) = store.retained_native_snapshot_at(pin).unwrap();
        let id = |file, name| {
            snapshot
                .declarations
                .iter()
                .find(|row| row.document.path == file && row.name.as_deref() == Some(name))
                .unwrap()
                .syntax_id
                .clone()
        };
        let caller = id(SOURCE, "caller");
        let target = id(ENDPOINT, usage.name);
        let entry = id(SOURCE, "entry");
        if calls.is_none() && dir.exists() {
            fs::remove_dir_all(dir).unwrap();
        }
        Self {
            temp,
            identity,
            topology,
            caller,
            target,
            entry,
        }
    }
}

/// The generation a trusted rust-analyzer run records.
fn run_generation(id: &str) -> trellis::batch_descriptor::Generation {
    use trellis::producer::{
        ProducerName, TrustProfile, batch,
        detect::{Resolution, Verification},
        profiles::{self, Target},
    };
    let row = profiles::row(
        Target::Real(ProducerName::RustAnalyzer),
        TrustProfile::Trusted,
    )
    .unwrap();
    let resolution = Resolution {
        launcher: "/stub".into(),
        verification: Verification {
            method: "testStub",
            observed: String::new(),
        },
        node: None,
        java: None,
        java_home: None,
        build_tool: None,
        rustup: None,
        python3: None,
        site_packages: None,
    };
    batch::run_generation(
        &profiles::run_generation(&row, &resolution),
        trellis::semantic_batch::descriptor::GenerationOrigin::TrellisRun,
        id,
    )
}

/// The sidecar of a [`ReferenceCheckout`] capture: the first `calls` uses of `target` inside
/// `passthrough!(…)` are calls whose tokens the caller wrote.
fn expansion_sidecar(
    root: &Path,
    capture: &scip::types::Index,
    artifact: &[u8],
    calls: u16,
    usage: &MacroLine<'_>,
) -> trellis::expansions::ValidatedSidecar {
    use serde_json::json;
    use sha2::{Digest, Sha256};

    struct Texts<'a>(&'a Path);
    impl trellis::expansions::Documents for Texts<'_> {
        fn hash(&mut self, path: &str) -> Result<Option<String>> {
            Ok(Some(hex::encode(Sha256::digest(self.text(path)?))))
        }
        fn text(&mut self, path: &str) -> Result<Vec<u8>> {
            Ok(std::fs::read(self.0.join(path))?)
        }
    }

    // The invocation that holds the use, up to its semicolon.
    let at = usage.at as usize;
    let opens = usage.text[..at].rfind("passthrough!").unwrap();
    let closes = at + usage.text[at..].find(';').unwrap();
    let mut texts = Texts(root);
    let documents: Vec<_> = capture
        .documents
        .iter()
        .map(|document| {
            let (mut triggers, mut uses, mut generated) = (Vec::new(), Vec::new(), Vec::new());
            for (index, row) in document.occurrences.iter().enumerate() {
                if row.range.get(1..) == Some(&usage.span()[..])
                    && row.symbol.ends_with(" target().")
                    && triggers.len() < usize::from(calls)
                {
                    let line = row.range[0];
                    if usage.from_body {
                        generated.push(json!({"symbol":row.symbol,"call":true,
                            "origin":"definitionBody","trigger":triggers.len()}));
                    } else {
                        uses.push(json!({"occurrence":index,"range":row.range,"call":true,
                            "origin":"source","trigger":triggers.len()}));
                    }
                    triggers.push(json!({"kind":"fnLike","range":[line,opens,closes],
                        "macro":"passthrough!","annotated":null,"expansion":"complete",
                        "descended":1,"uses":u8::from(!usage.from_body),
                        "generated":u8::from(usage.from_body),
                        "members":0,"unresolvedLocal":0,
                        "unrepresentedCalls":0}));
                }
            }
            let path = &document.relative_path;
            json!({"path":path,"status":"complete","triggers":triggers,"uses":uses,
                "generated":generated,"members":[],
                "sha256":trellis::expansions::Documents::hash(&mut texts, path).unwrap()})
        })
        .collect();
    trellis::expansions::validate_driver(
        artifact,
        serde_json::to_vec(&json!({"v":1,"documents":documents})).unwrap(),
        &mut texts,
        &mut trellis::expansions::Budget::of(&trellis::semantic_batch::BatchLimits::PRODUCTION),
    )
    .unwrap_or_else(|failure| panic!("the fixture sidecar validates: {failure}"))
}

pub(super) struct ReferenceFanout {
    pub temp: tempfile::TempDir,
    pub identity: trellis::store::topology::WorkspaceIdentity,
    pub topology: trellis::store::topology::TopologyRoots,
    pub entry: String,
    pub target: String,
    pub branches: std::collections::BTreeMap<String, String>,
}

impl ReferenceFanout {
    pub(super) fn publish() -> Self {
        fn symbol(name: &str) -> String {
            format!("rust-analyzer cargo reference-gap 0.1.0 {name}().")
        }
        const ENTRY: &str = "src/lib.rs";
        let mut entry = "pub fn entry() {\n".to_owned();
        let mut entry_doc = DocSpec::new(ENTRY)
            .occurrence(&[0, 7, 12], &[], &symbol("entry"), 1)
            .symbol(&symbol("entry"), 26, &[]);
        let mut files = vec![
            (
                "Cargo.toml".to_owned(),
                "[package]\nname = \"reference-gap\"\nversion = \"0.1.0\"\n".to_owned(),
            ),
            (
                ".trellis/rules.toml".to_owned(),
                "version = 1\n[apps.main]\nroots = [\"src\"]\n".to_owned(),
            ),
        ];
        let mut docs = Vec::new();
        let mut names = std::collections::BTreeMap::new();
        for i in 0..96 {
            let (path, is_test) = match i {
                0 => ("outside/branch.rs".into(), false),
                1 => ("src/a_test_branch.rs".into(), true),
                _ => (format!("src/b{i:02}.rs"), false),
            };
            // Keep a wide byte-cut boundary after the first production branch: the
            // omitted native node must leave room for some of the retained references.
            let width = if i == 3 { 33_000 } else { 310 };
            let name = format!("b{i:02}_{}", "x".repeat(width));
            let length = i32::try_from(name.len()).unwrap();
            let branch = symbol(&name);
            entry.push_str(&format!("    {name}();\n"));
            entry_doc = entry_doc.occurrence(&[1 + i, 4, 4 + length], &[], &branch, 0);
            let mut source = format!(
                "{}pub fn {name}() {{\n    target();\n    passthrough!(marker());\n    passthrough!(missing());\n}}\n\
                pub fn witness() {{\n    passthrough!({name}());\n    passthrough!({name}());\n}}\n",
                if is_test { "#[test]\n" } else { "" },
            );
            let line = i32::from(is_test);
            let missing = symbol("missing");
            let mut doc = DocSpec::new(&path)
                .symbol(&branch, 26, &[])
                .occurrence(&[line, 7, 7 + length], &[], &branch, 1)
                .occurrence(&[line + 1, 4, 10], &[], &symbol("target"), 0)
                .occurrence(&[line + 2, 17, 23], &[], &symbol("marker"), 0)
                .occurrence(&[line + 3, 17, 24], &[], &missing, 0);
            let witness_line = if i == 2 {
                // These sites involve the retained production branch, but not
                // a call edge; the sidecar itself must apply test and app scope.
                let at = source.find("\n}\n").unwrap();
                source.insert_str(
                    at,
                    "\n    passthrough!(outside());\n    passthrough!(test_only());",
                );
                doc = doc
                    .occurrence(&[4, 17, 24], &[], &symbol("outside"), 0)
                    .occurrence(&[5, 17, 26], &[], &symbol("test_only"), 0);
                for (control_path, function, attribute) in [
                    ("outside/control.rs", "outside", ""),
                    ("src/scope_test.rs", "test_only", "#[test]\n"),
                ] {
                    let text = format!(
                        "{attribute}pub fn {function}() {{\n    passthrough!({name}());\n}}\n"
                    );
                    let row = i32::from(!attribute.is_empty());
                    let width = i32::try_from(function.len()).unwrap();
                    docs.push(
                        DocSpec::new(control_path)
                            .occurrence(&[row, 7, 7 + width], &[], &symbol(function), 1)
                            .symbol(&symbol(function), 26, &[])
                            .occurrence(&[row + 1, 17, 17 + length], &[], &branch, 0),
                    );
                    files.push((control_path.into(), text));
                }
                line + 8
            } else {
                line + 6
            };
            docs.push(
                doc.occurrence(&[witness_line, 17, 17 + length], &[], &branch, 0)
                    .occurrence(&[witness_line + 1, 17, 17 + length], &[], &missing, 0),
            );
            names.insert(path.clone(), name);
            files.push((path, source));
        }
        entry.push_str("}\npub fn target() {}\npub fn marker() {}\n");
        docs.push(
            entry_doc
                .occurrence(&[98, 7, 13], &[], &symbol("target"), 1)
                .symbol(&symbol("target"), 26, &[])
                .occurrence(&[99, 7, 13], &[], &symbol("marker"), 1)
                .symbol(&symbol("marker"), 26, &[]),
        );
        files.push((ENTRY.into(), entry));
        let files: Vec<_> = files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let (temp, identity, topology, snapshot) = publish_reference_docs(&files, docs);
        let entry = syntax_id(&snapshot, "entry");
        let target = syntax_id(&snapshot, "target");
        let branches = names
            .into_iter()
            .map(|(path, name)| (path, syntax_id(&snapshot, &name)))
            .collect();
        Self {
            temp,
            identity,
            topology,
            entry,
            target,
            branches,
        }
    }
}

pub(super) fn publish_reference_docs(
    files: &[(&str, &str)],
    docs: Vec<DocSpec>,
) -> (
    tempfile::TempDir,
    trellis::store::topology::WorkspaceIdentity,
    trellis::store::topology::TopologyRoots,
    trellis::native_records::Artifact,
) {
    use trellis::semantic_batch::{BatchLimits, testing};
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = crate::mcp_protocol::published_inactive_checkout(temp.path(), files);
    let root = &identity.root;
    let store = trellis::testing::retry_admission(|| {
        Store::open(
            topology.clone(),
            trellis::store::topology::WorkspaceIdentity::discover(Some(root), root)?,
        )
    });
    let native = store.index_baseline().unwrap();
    let mut batch = BatchFixture::from_published(&topology.index_db(&identity), root)
        .reference("rust-analyzer");
    batch.artifact("rust", docs);
    let dir = root.join(".trellis-semantic-batch");
    let (descriptor, digest) = batch.write(&dir);
    let cancel = Default::default();
    let (mut admitted, joined, _) = testing::stage_and_join_admitted(
        &store,
        root,
        &descriptor,
        &digest,
        &BatchLimits::PRODUCTION,
        Default::default(),
        &cancel,
    )
    .unwrap();
    let writer = store.publication_for_tests().unwrap();
    let pin = store
        .publish_semantic_batch(&joined, admitted.stage_mut(), native, &writer, &cancel)
        .unwrap();
    let (snapshot, _) = store.retained_native_snapshot_at(pin).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    (temp, identity, topology, snapshot)
}

#[test]
fn rejoined_binding_on_edited_workspace_is_a_stale_boundary_with_its_binding() {
    use trellis::store::topology::{TopologyRoots, WorkspaceIdentity};
    let temp = tempfile::Builder::new()
        .prefix("graph-rejoin-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join(".gitignore"), ".trellis-semantic-batch*/\n").unwrap();
    std::fs::write(root.join("src/A.js"), "function run(){ target(); }\n").unwrap();
    std::fs::write(root.join("src/B.js"), "function target(){ return 1; }\n").unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let root_string = root.to_str().unwrap();
    let _r1: trellis::model::IndexPin = serde_json::from_value(
        cli(&home, &["index", "--workspace", root_string])["publishedRevision"].clone(),
    )
    .unwrap();
    let (cache, data) = if cfg!(target_os = "macos") {
        (
            home.join("Library/Caches/dev.squashmerge.trellis"),
            home.join("Library/Application Support/dev.squashmerge.trellis"),
        )
    } else {
        (
            home.join(".cache/trellis"),
            home.join(".local/share/trellis"),
        )
    };
    // The CLI's daemon stays up (watcher, semantic catch-up) beside these opens.
    let open = || {
        trellis::testing::retry_admission(|| {
            Store::open(
                TopologyRoots::isolated_for_tests(cache.clone(), data.clone()),
                WorkspaceIdentity::discover(Some(&root), &root)?,
            )
        })
    };
    let index_db = TopologyRoots::isolated_for_tests(cache.clone(), data.clone())
        .index_db(&WorkspaceIdentity::discover(Some(&root), &root).unwrap());
    import_scip_capture(&home, &root, &index_db);
    let imported_native = {
        let store = open();
        let pin = store.index_baseline().unwrap();
        store
            .retained_native_snapshot_at(pin)
            .unwrap()
            .0
            .revision
            .id
    };

    std::fs::write(root.join("src/B.js"), "function target(){ return 2; }\n").unwrap();
    let native: trellis::model::IndexPin = serde_json::from_value(
        cli(&home, &["index", "--workspace", root_string])["publishedRevision"].clone(),
    )
    .unwrap();
    let store = open();
    // Native N completes the index request; the daemon's semantic S follows.
    trellis::testing::wait_until("semantic catch-up", || {
        !store.semantic_catch_up_pending_for_tests().unwrap()
    });
    // The head is the semantic catch-up of the edited native revision. Whether the index
    // request or the watcher published that N first is scheduling: when the watcher's N and
    // S both land before the request runs, the request publishes nothing and reports the
    // caught-up head itself, so the head is not always the request's revision plus one.
    let r2 = store.index_baseline().unwrap();
    assert!(r2.index_revision >= native.index_revision);
    let (r2_native, _) = store.retained_native_snapshot_at(r2).unwrap();
    assert_ne!(r2_native.revision.id, imported_native);
    let caught_up: String = rusqlite::Connection::open(&index_db)
        .unwrap()
        .query_row(
            "SELECT t.native_revision_id FROM semantic_catchup_commits c \
             JOIN native_revisions t ON t.id=c.target_revision_id WHERE c.revision_id=?1",
            [format!(
                "pin:v1:{}:{}",
                r2.index_generation, r2.index_revision
            )],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(caught_up, r2_native.revision.id);
    let run_id = syntax_id(&r2_native, "run");
    let producer = store.semantic_at(r2).unwrap().producers[0].id.clone();
    let mut q = query(&run_id, true);
    q.semantic_producer_id = Some(producer);
    let result = result(run(&store, &q).unwrap());

    assert_eq!(result.edges.len(), 1);
    let edge = &result.edges[0];
    assert_eq!(edge.visit, Visit::Boundary);
    assert_eq!(edge.boundary_reason, BoundaryReason::Stale);
    let binding = edge.binding.as_ref().expect("rejoined binding is attached");
    let proof = result
        .provenance
        .iter()
        .find(|p| p.id == binding.provenance_id)
        .expect("binding provenance is returned");
    assert!(proof.derived_from.is_some());
    assert_eq!(proof.freshness, s::Freshness::PossiblyStale);
    assert!(warning_keys(&result).contains(&(WarningCode::StaleEvidence, None)));
    assert!(result.partial);
}

/// A child test's libtest name in the grouped test binary, which names this
/// module's tests `<module>::<test>`.
fn child_test_name(test: &str) -> String {
    format!("{}::{test}", module_path!().split_once("::").unwrap().1)
}

/// #544 review: a stored coverage reason count that does not decode is selected-index
/// corruption, so the read fails typed and schedules a rebuild.
#[test]
fn corrupt_stored_coverage_reason_count_schedules_a_rebuild() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("src/lib.rs", "fn a(){b();} fn b(){}")]);
    spec.bindings = vec![bind("a", 0, "b")];
    let pin = publisher.publish_with_semantic(&spec, |semantic, _| {
        for row in &mut semantic.coverage {
            row.state = CoverageState::Partial;
            row.diagnostic = Some("unsupported_native_gap".into());
            row.reasons = Some(s::CoverageReasons::new([1, 0, 0, 0], false, false, false));
        }
    });
    drop(publisher);
    sql(
        state.path(),
        "PRAGMA ignore_check_constraints=ON; UPDATE semantic_coverage_reasons SET macro_invocation=-1;",
    );
    let store = Store::open_for_tests(state.path(), root.path()).unwrap();
    let error = store.semantic_at(pin).unwrap_err();
    assert!(
        format!("{error:#}").contains("invalid stored coverage reason count"),
        "{error:#}"
    );
    assert!(store.recovery_pending_for_tests());
}

/// a.rs a partial tuple whose import recorded one macro-invocation skip.
fn partial_with_macro_skip(semantic: &mut s::SemanticPublication) {
    for row in &mut semantic.coverage {
        if row.document_path == "a.rs" {
            row.state = CoverageState::Partial;
            row.diagnostic = Some("unsupported_native_gap".into());
            row.reasons = Some(s::CoverageReasons::new([1, 0, 0, 0], false, false, false));
        }
    }
}

/// #1637: while a language reads an older semantic basis, its site summary still counts the
/// basis bindings and recorded skips of each projected document, in status and in the MCP
/// language rows that describe and scope coverage project, against the head's measured calls:
/// the call z.rs gained has no binding yet.
#[test]
fn older_basis_documents_keep_their_bound_sites() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN), ("z.rs", "fn z() {}\n")]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    let basis =
        publisher.publish_with_semantic(&spec, |semantic, _| partial_with_macro_skip(semantic));
    let sites = |store: &Store| {
        let status = store.status().unwrap();
        let row = status
            .semantic_languages
            .iter()
            .find(|row| row.language == "rust")
            .unwrap()
            .clone();
        let tiers = store
            .evidence_response()
            .unwrap()
            .mcp_language_tiers()
            .unwrap();
        assert_eq!(tiers[1].sites, row.sites, "{status:?}");
        (row.calls, row.sites)
    };
    let (calls, before) = sites(&publisher.store);
    assert_eq!((calls, before.bound, before.unresolved), (2, 2, 0));
    assert_eq!(before.no_evidence, 0);
    assert_eq!(before.opaque_skips.macro_invocation, 1);
    std::fs::write(root.path().join("z.rs"), "fn z() { z(); }\n").unwrap();
    let session = publisher.store.writer_session_for_tests().unwrap();
    let head = trellis::index_coordinator::IndexJobCoordinator::prepare_with_session(
        &publisher.store,
        Some(basis),
        session,
    )
    .unwrap()
    .run_serving(
        &trellis::indexer::IndexOptions::new(root.path().into()),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert_ne!(head, basis);
    let projection = publisher
        .store
        .semantic_projection_at(head, graph_fixtures::PRODUCER, "rust", "a.rs")
        .unwrap()
        .unwrap();
    assert_eq!(
        projection.semantic_status,
        trellis::model::SemanticStatus::OlderBasis
    );
    let (calls, after) = sites(&publisher.store);
    assert_eq!(calls, 3);
    assert_eq!(
        (after.bound, after.unresolved, after.no_evidence),
        (2, 0, 1)
    );
    // The older-basis partial document's skip is not lost.
    assert_eq!(after.opaque_skips, before.opaque_skips);
}

/// #1637: stored site counts that bind more calls than the head measured are selected-index
/// corruption: status and the MCP language rows fail typed, never with counts that do not
/// partition the calls, and the read schedules a rebuild.
#[test]
fn site_counts_over_the_measured_calls_fail_typed() {
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN)]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    publisher.publish(&spec);
    drop(publisher);
    sql(state.path(), "UPDATE document_versions SET call_count=1");
    let store =
        trellis::testing::retry_admission(|| Store::open_for_tests(state.path(), root.path()));
    let error = store
        .evidence_response()
        .unwrap()
        .mcp_language_tiers()
        .unwrap_err();
    assert!(
        error.to_string().contains("exceed the measured calls"),
        "{error:#}"
    );
    let error = store.status().unwrap_err();
    assert!(
        format!("{error:#}").contains("exceed the measured calls"),
        "{error:#}"
    );
    assert!(store.recovery_pending_for_tests());
}

/// #1255: an older-basis language keeps its selected producer, so the call graph, the Files
/// view's sequence and the CLI view serve its labelled bindings with no coverage note; only a
/// language without a selected producer has one.
#[test]
fn older_basis_language_keeps_its_bindings_and_has_no_coverage_note() {
    use trellis::model::SemanticStatus;
    let (state, root) = workspace();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[("a.rs", CHAIN), ("z.rs", "fn z() {}\n")]);
    spec.bindings = vec![bind("a", 0, "b"), bind("b", 0, "c")];
    let basis = publisher.publish(&spec);
    let seed = syntax_id(publisher.native(), "a");
    // Changing z.rs leaves a.rs on its older semantic basis (#620).
    std::fs::write(root.path().join("z.rs"), "fn z() { z(); }\n").unwrap();
    let session = publisher.store.writer_session_for_tests().unwrap();
    let head = trellis::index_coordinator::IndexJobCoordinator::prepare_with_session(
        &publisher.store,
        Some(basis),
        session,
    )
    .unwrap()
    .run_serving(
        &trellis::indexer::IndexOptions::new(root.path().into()),
        &std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert_ne!(head, basis);
    let projection = publisher
        .store
        .semantic_projection_at(head, graph_fixtures::PRODUCER, "rust", "a.rs")
        .unwrap()
        .unwrap();
    assert_eq!(projection.semantic_status, SemanticStatus::OlderBasis);
    assert_eq!(projection.semantic_basis_pin, basis);

    let graph = result(run(&publisher.store, &query(&seed, false)).unwrap());
    assert!(
        graph
            .warnings
            .iter()
            .all(|warning| warning.code != WarningCode::SyntaxOnly),
        "{:?}",
        graph.warnings
    );
    assert!(graph.edges.iter().all(|edge| edge.binding.is_some()));

    let sequence = publisher
        .store
        .sequence_at(&seed, head, false)
        .unwrap()
        .unwrap();
    assert_eq!(sequence.semantic.reason, None);
    assert_eq!(
        sequence.semantic.producer_id.as_deref(),
        Some(graph_fixtures::PRODUCER)
    );
    assert!(
        sequence
            .semantic
            .documents
            .iter()
            .all(|doc| doc.projection.semantic_status == SemanticStatus::OlderBasis)
    );

    let view_query: trellis::model::ViewQuery =
        serde_json::from_value(serde_json::json!({"seed": seed})).unwrap();
    let view = publisher.store.query_view(&view_query).unwrap().unwrap();
    assert_eq!(view.semantic.note, None);
    assert_eq!(
        view.semantic.producer_id.as_deref(),
        Some(graph_fixtures::PRODUCER)
    );
    assert!(!view.semantic.bindings.is_empty());
    assert!(view.semantic.bindings.iter().all(|binding| {
        binding
            .projection
            .as_ref()
            .is_some_and(|p| p.semantic_status == SemanticStatus::OlderBasis)
    }));
}
