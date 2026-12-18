#![cfg(feature = "test-support")]
//! Graph filters use only published bindings and stored declaration roles.
use trellis::{
    graph_query::{
        BoundaryReason, FrontierReason, GraphAnswer, GraphDirection, GraphQuery, GraphResult, Visit,
    },
    native_evidence::DeclarationRole,
    semantic_evidence::Resolution,
};

use crate::graph_fixtures;
use graph_fixtures::{Bind, Publisher, Spec, bind, syntax_id};

fn query(root: &str, producer: bool, include_external: bool, include_tests: bool) -> GraphQuery {
    GraphQuery {
        root_syntax_id: root.into(),
        semantic_producer_id: producer.then(|| graph_fixtures::PRODUCER.into()),
        depth: 2,
        max_nodes: 150,
        max_calls: 500,
        include_external,
        include_tests,
        app_paths: None,
    }
}

fn run(publisher: &Publisher, query: &GraphQuery) -> GraphResult {
    let answer = publisher
        .store
        .evidence_response()
        .unwrap()
        .graph_query(query, None, &mut || Ok(()))
        .unwrap();
    assert_eq!(answer.requested.include_external, query.include_external);
    assert_eq!(answer.requested.include_tests, query.include_tests);
    let result = answer.outcome.unwrap();
    assert_eq!(result.request, answer.requested);
    result
}

#[test]
fn published_external_filter_does_not_guess_unknown_calls_from_spelling() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.rs",
        "fn root() { outside(); std::mem::drop(1); }
",
    )]);
    spec.bindings = vec![Bind {
        resolution: Resolution::External,
        target: None,
        ..bind("root", 0, "unused")
    }];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    let filtered = run(&publisher, &query(&root_id, true, false, false));
    assert_eq!(filtered.edges.len(), 1);
    assert_eq!(filtered.edges[0].call.spelling.as_deref(), Some("drop"));
    assert!(filtered.edges[0].binding.is_none());
    assert_eq!(filtered.omitted.filtered, 1);
    assert!(filtered.partial);
    assert!(!filtered.truncated);
    assert_eq!(filtered.hints, vec!["includeExternal"]);
    let frontier = &filtered.frontier[0];
    assert_eq!(frontier.reason, FrontierReason::Filtered);
    assert_eq!(frontier.omitted_calls, 1);
    assert_eq!(
        (
            &frontier.call_id,
            &frontier.target_id,
            frontier.next_ordinal
        ),
        (&None, &None, None)
    );

    let included = run(&publisher, &query(&root_id, true, true, false));
    assert_eq!(included.edges.len(), 2);
    assert_eq!(included.edges[0].boundary_reason, BoundaryReason::External);
    assert_eq!(included.omitted.filtered, 0);
    assert!(included.partial); // Returned external and unbound calls remain boundaries.
}

#[test]
fn syntax_only_publication_keeps_unclassified_external_looking_calls() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    publisher.publish(&Spec::syntax_only(&[(
        "a.rs",
        "fn root() { std::mem::drop(1); outside(); }
",
    )]));
    let root_id = syntax_id(publisher.native(), "root");
    let result = run(&publisher, &query(&root_id, false, false, false));
    assert_eq!(result.edges.len(), 2);
    assert!(result.edges.iter().all(|edge| edge.binding.is_none()));
    assert_eq!(result.omitted.filtered, 0);
    assert!(result.hints.is_empty());
}

#[test]
fn stored_test_callee_role_filters_before_expansion_without_reading_live_source() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        (
            "a.rs",
            "fn root() { unit(); }
",
        ),
        (
            "b.rs",
            "#[test]
fn unit() { child(); }
fn child() {}
",
        ),
    ]);
    spec.bindings = vec![bind("root", 0, "unit"), bind("unit", 0, "child")];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    let test_id = syntax_id(publisher.native(), "unit");
    std::fs::remove_file(root.path().join("b.rs")).unwrap();

    let filtered = run(&publisher, &query(&root_id, true, false, false));
    assert_eq!(filtered.nodes.len(), 1);
    assert!(filtered.edges.is_empty());
    assert_eq!(filtered.omitted.filtered, 1);
    assert_eq!(filtered.hints, vec!["includeTests"]);

    let included = run(&publisher, &query(&root_id, true, false, true));
    assert_eq!(included.nodes.len(), 3);
    assert_eq!(included.edges.len(), 2);
    assert_eq!(included.edges[0].visit, Visit::New);
    let test_node = included
        .nodes
        .iter()
        .find(|node| node.declaration.syntax_id == test_id)
        .unwrap();
    assert_eq!(test_node.declaration.role, DeclarationRole::Test);
    assert_eq!(included.omitted.filtered, 0);
}

#[test]
fn skipped_target_roles_do_not_load_target_document_facts() {
    for (target, max_nodes, reason) in [
        ("#[test]\nfn target() {}\n", 150, FrontierReason::Filtered),
        ("fn target() {}\n", 1, FrontierReason::NodeLimit),
    ] {
        let state = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut publisher = Publisher::open(state.path(), root.path());
        let mut spec = Spec::new(&[("a.rs", "fn root() { target(); }\n"), ("b.rs", target)]);
        spec.bindings = vec![bind("root", 0, "target")];
        publisher.publish(&spec);
        let root_id = syntax_id(publisher.native(), "root");
        let mut query = query(&root_id, true, false, false);
        query.max_nodes = max_nodes;
        let answer = publisher
            .store
            .evidence_response()
            .unwrap()
            .graph_query(&query, None, &mut || Ok(()))
            .unwrap();
        let result = answer.outcome.as_ref().unwrap();
        assert_eq!(result.nodes.len(), 1);
        assert_eq!(result.frontier[0].reason, reason);
        assert_eq!(answer.facts.documents.len(), 1);
        assert_eq!(answer.facts.documents.keys().next().unwrap().path, "a.rs");
        // Byte projection needs only evaluated facts, not the skipped target document.
        let prefix = answer.prefix(0).unwrap();
        assert_eq!(prefix.nodes.len(), 1);
        assert_eq!(
            prefix.hints,
            if reason == FrontierReason::Filtered {
                vec!["includeTests"]
            } else {
                // The node-limit edge is byte-pruned, so its frontier and hint disappear.
                vec!["rootSyntaxId"]
            }
        );
    }
}

#[test]
fn explicit_test_root_keeps_production_calls_and_filters_test_callees() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[(
        "a.rs",
        "#[test]
fn root() { production(); outside(); unit(); }
fn production() {}
#[test]
fn unit() {}
",
    )]);
    spec.bindings = vec![
        bind("root", 0, "production"),
        Bind {
            resolution: Resolution::External,
            target: None,
            ..bind("root", 1, "unused")
        },
        bind("root", 2, "unit"),
    ];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    for (external, tests, edges, omitted) in [
        (false, false, 1, 2),
        (true, false, 2, 1),
        (false, true, 2, 1),
        (true, true, 3, 0),
    ] {
        let result = run(&publisher, &query(&root_id, true, external, tests));
        assert_eq!(result.nodes[0].declaration.syntax_id, root_id);
        assert_eq!(result.nodes[0].declaration.role, DeclarationRole::Test);
        assert_eq!(
            result.edges.len(),
            edges,
            "flags external={external} tests={tests}"
        );
        assert_eq!(result.omitted.filtered, omitted);
        // Filtering omissions make it partial; #1687: a returned external boundary does not.
        assert_eq!(
            result.partial,
            omitted > 0,
            "external={external} tests={tests}"
        );
        assert!(!result.truncated);
        assert_eq!(
            result
                .frontier
                .iter()
                .map(|frontier| frontier.omitted_calls)
                .sum::<u64>(),
            omitted
        );
    }
}

/// #851: an `app` filter's files bound the expansion. A bound call into a declaration whose
/// file is outside them is filtered with the `app` hint, as a test callee is filtered without
/// `includeTests`; the same call into a file inside them expands.
#[test]
fn an_app_filter_stops_at_calls_into_files_outside_the_app() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        (
            "web/a.rs",
            "fn root() { inside(); outside(); }\nfn inside() {}\n",
        ),
        ("srv/b.rs", "fn outside() {}\n"),
    ]);
    spec.bindings = vec![bind("root", 0, "inside"), bind("root", 1, "outside")];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    let app = |paths: &[&str]| GraphQuery {
        app_paths: Some(std::sync::Arc::new(
            paths.iter().map(|path| (*path).to_owned()).collect(),
        )),
        ..query(&root_id, true, true, true)
    };

    let unfiltered = run(&publisher, &query(&root_id, true, true, true));
    assert_eq!(unfiltered.nodes.len(), 3);
    assert_eq!(unfiltered.omitted.filtered, 0);

    let web = run(&publisher, &app(&["web/a.rs"]));
    assert_eq!(web.nodes.len(), 2, "{:?}", web.nodes);
    assert!(
        web.nodes
            .iter()
            .all(|node| node.declaration.document.path == "web/a.rs")
    );
    assert_eq!(web.omitted.filtered, 1);
    assert_eq!(web.hints, vec!["app"]);
    assert_eq!(web.frontier[0].reason, FrontierReason::Filtered);

    // Negative control: with both files in the app nothing is filtered.
    let both = run(&publisher, &app(&["web/a.rs", "srv/b.rs"]));
    assert_eq!(both.nodes.len(), 3);
    assert_eq!(both.omitted.filtered, 0);
    assert!(both.hints.is_empty());
}

fn directed(publisher: &Publisher, query: &GraphQuery, direction: GraphDirection) -> GraphAnswer {
    publisher
        .store
        .evidence_response()
        .unwrap()
        .graph_query_directed(query, direction, None, &mut || Ok(()))
        .unwrap()
}

/// #1617: a fresh `external` binding proves a target outside the repository. Its name match
/// is neither a caller nor an evidence cut, and caller traversal reads no document for it,
/// nor for a match that only cuts the expanded node.
#[test]
fn caller_traversal_neither_reads_nor_cuts_external_bound_name_matches() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        ("a.rs", "fn root() {}\nfn caller() { root(); }\n"),
        ("b.rs", "#[test]\nfn external_user() { root(); }\n"),
        ("c.rs", "fn unproven() { root(); }\n"),
    ]);
    spec.bindings = vec![
        bind("caller", 0, "root"),
        Bind {
            resolution: Resolution::External,
            target: None,
            ..bind("external_user", 0, "unused")
        },
        Bind {
            resolution: Resolution::Unresolved,
            target: None,
            ..bind("unproven", 0, "unused")
        },
    ];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    let caller_id = syntax_id(publisher.native(), "caller");
    // The standalone name search still lists every match, the external one included.
    let incoming = publisher
        .store
        .evidence_response()
        .unwrap()
        .mcp_incoming_with_lines(&root_id, 50, None)
        .unwrap()
        .unwrap();
    assert_eq!(incoming.calls.len(), 3);
    for include_tests in [true, false] {
        let answer = directed(
            &publisher,
            &query(&root_id, true, false, include_tests),
            GraphDirection::Callers,
        );
        let result = answer.outcome.as_ref().unwrap();
        let nodes: Vec<_> = result
            .nodes
            .iter()
            .map(|node| node.declaration.syntax_id.as_str())
            .collect();
        assert_eq!(nodes, [root_id.as_str(), caller_id.as_str()]);
        assert_eq!(result.edges.len(), 1);
        assert_eq!(result.edges[0].from, caller_id);
        let cuts: Vec<_> = result
            .frontier
            .iter()
            .filter(|row| row.reason == FrontierReason::Evidence)
            .map(|row| (row.node_id.as_str(), row.boundary_reason, row.omitted_calls))
            .collect();
        assert_eq!(
            cuts,
            [(root_id.as_str(), Some(BoundaryReason::Unresolved), 1)]
        );
        assert_eq!(result.omitted.evidence, Some(1));
        // Without includeTests the test-role external match is filtered from its stored role.
        assert_eq!(result.omitted.filtered, u64::from(!include_tests));
        let read: Vec<_> = answer
            .facts
            .documents
            .keys()
            .map(|key| key.path.as_str())
            .collect();
        assert_eq!(read, ["a.rs"], "include_tests={include_tests}");
    }
}

/// #1617: caller edges are classified from each call's own evidence; they carry exactly the
/// binding, freshness and projection that the whole-document callee traversal gives the
/// same call.
#[test]
fn caller_edges_match_the_callee_edges_of_the_same_calls() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut publisher = Publisher::open(state.path(), root.path());
    let mut spec = Spec::new(&[
        (
            "a.rs",
            "fn root() {}\nfn direct() { root(); }\nfn twice() { root(); root(); }\n",
        ),
        ("b.rs", "#[test]\nfn unit() { direct(); root(); }\n"),
    ]);
    let twice = bind("twice", 0, "root");
    spec.bindings = vec![
        bind("direct", 0, "root"),
        twice.clone(),
        Bind { nth: 1, ..twice },
        bind("unit", 0, "direct"),
        bind("unit", 1, "root"),
    ];
    publisher.publish(&spec);
    let root_id = syntax_id(publisher.native(), "root");
    for include_tests in [true, false] {
        let answer = directed(
            &publisher,
            &query(&root_id, true, false, include_tests),
            GraphDirection::Callers,
        );
        let result = answer.outcome.as_ref().unwrap();
        assert_eq!(result.nodes.len(), if include_tests { 4 } else { 3 });
        assert_eq!(result.edges.len(), if include_tests { 4 } else { 2 });
        assert_eq!(result.omitted.evidence, Some(0));
        for edge in &result.edges {
            let callees = directed(
                &publisher,
                &GraphQuery {
                    depth: 1,
                    ..query(&edge.from, true, false, true)
                },
                GraphDirection::Callees,
            );
            let callees = callees.outcome.unwrap();
            let same = callees
                .edges
                .iter()
                .find(|other| other.call.id == edge.call.id)
                .unwrap_or_else(|| panic!("callee edge of {}", edge.call.id));
            assert_eq!(
                (same.visit, &same.to),
                (Visit::New, &edge.to),
                "{}",
                edge.call.id
            );
            let mut same = same.clone();
            same.visit = edge.visit;
            assert_eq!(&same, edge);
        }
    }
}
