use super::*;
use crate::store::mcp_read::{
    CallTargets, McpDeclaration, McpDeclarationWithLines, McpDocumentVersion,
    McpIncomingCallWithLines, McpIncomingWithLines, McpItemSource, McpLines,
};

const SOURCE_SET: &str = "source-set:v1:0d7bc85f-6ff5-4e8f-b71a-8a2a5a60a4ab";
const REVISION: &str =
    "revision:v2:5b541324769de8538eabba403d11f5f8fcfbf8dd27ef2e07911857b328ccb4c5";

fn hex(seed: usize, len: usize) -> String {
    format!("{seed:x}").repeat(len)[..len].to_owned()
}

fn document(path: &str) -> Value {
    json!({"language":"rust","path":path,"sourceSetId":SOURCE_SET})
}

/// The basis rust-analyzer imports carry, as the live install serialized it.
fn basis() -> Value {
    json!({"artifactHash":hex(1, 64),"configHash":hex(2, 64),"dependencyHash":hex(3, 64),
        "language":"rust","lookupDependencies":[],"producerHash":hex(4, 64),
        "producerId":"rust-analyzer","producerVersion":"1.98.1 (48a229ce 2026-09-01)",
        "revisionId":REVISION,"sourceManifestHash":hex(5, 64),"sourceSetId":SOURCE_SET,
        "toolchainHash":hex(6, 64)})
}

fn native_coverage(path: &str) -> crate::native_evidence::Coverage {
    serde_json::from_value(json!({"producerId":"trellis.native.syntax","language":"rust",
        "sourceSetId":SOURCE_SET,"documentPath":path,"revisionId":REVISION,"requested":true,
        "selected":true,"state":"partial","supportedRoles":["definition","call"],
        "observedRoles":["definition","call"],
        "diagnostic":"opaque Rust macro/attribute token trees skipped; calls and definitions inside were not measured"}))
    .unwrap()
}

fn native_proof(path: &str, file: usize) -> crate::native_evidence::Provenance {
    serde_json::from_value(
        json!({"id":format!("native-proof:v1:{}", hex(file + 7, 64)),
        "producerId":"trellis.native.syntax","document":document(path),"revisionId":REVISION,
        "contentHash":hex(file + 7, 64),"evidenceKind":"measuredSyntax","basis":null,
        "freshness":"fresh","derivedFrom":null}),
    )
    .unwrap()
}

fn declaration(
    path: &str,
    file: usize,
    name: &str,
    start: usize,
) -> crate::native_evidence::Declaration {
    serde_json::from_value(json!({"syntaxId":format!("sid:v1:{}", hex(start + 9, 32)),
        "document":document(path),"revisionId":REVISION,"kind":"function","role":"test",
        "name":name,"lookupKey":name,"ancestors":[],
        "key":{"kind":"function","name":name,"signature":null,"ordinal":0},
        "range":{"start":start,"end":start + 900},"nameRange":null,
        "header":{"kind":"function","name":name,"modifiers":[],"typeParameters":[],
            "parameters":[],"resultType":null,"bases":[]},
        "provenanceId":format!("native-proof:v1:{}", hex(file + 7, 64))}))
    .unwrap()
}

fn version(path: &str, file: usize) -> McpDocumentVersion {
    McpDocumentVersion {
        document: serde_json::from_value(document(path)).unwrap(),
        revision_id: REVISION.into(),
        content_hash: hex(file + 7, 64),
        provenance_id: format!("native-proof:v1:{}", hex(file + 7, 64)),
    }
}

/// `callers` name-matched sites, two per test file, each with a resolved
/// rust-analyzer binding and its own proof, as `index_workspace`'s callers have.
fn incoming(callers: usize) -> (McpIncomingWithLines, crate::store::McpSemantic) {
    let owner_path = "src/indexer.rs";
    let owner = declaration(owner_path, 0, "index_workspace", 100);
    let selected = McpDeclarationWithLines {
        body: None,
        selected: McpDeclaration {
            declaration: owner.clone(),
            content_hash: hex(7, 64),
            coverage: vec![native_coverage(owner_path)],
            provenance: vec![native_proof(owner_path, 0)],
            pin: serde_json::from_value(json!({
                "indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":6}))
            .unwrap(),
        },
        source: McpItemSource {
            stable_lookup_key: None,
            in_macro: false,
            document: version(owner_path, 0),
            lines: Some(McpLines { start: 10, end: 40 }),
        },
    };
    let mut calls = Vec::new();
    let mut semantic = Vec::new();
    for i in 0..callers {
        let file = 1 + i / 2; // two callers per file, as index_workspace has
        let path = format!("tests/index/index_workspace_{file}.rs");
        let start = 1000 * (i + 1);
        let caller = declaration(&path, file, &format!("indexes_case_{i}"), start);
        let call_id = format!("occ:v2:{}", hex(i + 3, 32));
        let call: crate::native_evidence::Call = serde_json::from_value(json!({
            "id":call_id,"ownerSyntaxId":caller.syntax_id,"ordinal":0,
            "document":document(&path),"revisionId":REVISION,
            "range":{"start":start + 40,"end":start + 80},
            "calleeRange":{"start":start + 40,"end":start + 55},"spelling":"index_workspace",
            "regionIds":[],"provenanceId":format!("native-proof:v1:{}", hex(file + 7, 64))}))
        .unwrap();
        let proof_id = hex(i + 11, 64);
        let proof = json!({"id":proof_id,"producerId":"rust-analyzer",
            "document":document(&path),"revisionId":REVISION,"contentHash":hex(file + 7, 64),
            "evidenceKind":"semanticReference","basis":basis(),"freshness":"fresh",
            "derivedFrom":{"factDigest":hex(i + 12, 64),"provenanceId":hex(i + 13, 64),
                "recordKind":"occurrence"}});
        let binding = json!({"callId":call_id,"candidates":[],
            "declaredTarget":{"document":document(owner_path),"kind":"internal",
                "revisionId":REVISION,"syntaxId":owner.syntax_id},
            "dispatch":"unknown",
            "join":{"anchor":{"contentHash":hex(file + 7, 64),"document":document(&path),
                "kind":"callee","range":{"start":start + 40,"end":start + 55},
                "revisionId":REVISION},"candidateIds":[call_id],"diagnostic":null,
                "status":"exact"},
            "possibleDispatch":[],"possibleDispatchComplete":false,"provenanceId":proof_id,
            "resolution":"resolved","staleTarget":false});
        let coverage = json!({"producerId":"rust-analyzer","language":"rust",
            "sourceSetId":SOURCE_SET,"documentPath":path,"revisionId":REVISION,
            "requested":true,"selected":true,"state":"partial",
            "supportedRoles":["definition","read","write","call","type","import","alias"],
            "observedRoles":["definition","read","call","type"],
            "diagnostic":"unsupported_native_gap"});
        semantic.push(Some(crate::store::CallSemantic {
            projection: None,
            historical_freshness: crate::semantic_evidence::Freshness::Fresh,
            effective_freshness: crate::semantic_evidence::Freshness::Fresh,
            binding: serde_json::from_value(binding).unwrap(),
            provenance: serde_json::from_value(proof.clone()).unwrap(),
            boundary_reason: crate::graph_query::BoundaryReason::Dispatch,
            target_id: Some(owner.syntax_id.clone()),
            coverage: serde_json::from_value(coverage).unwrap(),
            proofs: vec![serde_json::from_value(proof).unwrap()],
        }));
        calls.push(McpIncomingCallWithLines {
            call,
            caller,
            content_hash: hex(file + 7, 64),
            source: McpItemSource {
                stable_lookup_key: None,
                in_macro: false,
                document: version(&path, file),
                lines: Some(McpLines {
                    start: 40 + i as u64,
                    end: 41 + i as u64,
                }),
            },
            callee_text: "index_workspace".into(),
            coverage: native_coverage(&path),
            provenance: native_proof(&path, file),
            site: Default::default(),
        });
    }
    (
        McpIncomingWithLines {
            targets: CallTargets::plain(&selected.selected.declaration),
            selected,
            calls,
            same_name_declarations: 1,
            scope: [[0; 5], [355, 22, 333, 0, 0], [0; 5], [0; 5], [0; 5]],
            has_more: true,
            bound_elsewhere_omitted: 0,
            points_elsewhere_omitted: 0,
            unmeasured: Default::default(),
        },
        crate::store::McpSemantic {
            documents: vec![],
            producer_id: Some("rust-analyzer".into()),
            note: None,
            calls: semantic,
        },
    )
}

fn section(result: &McpIncomingWithLines, semantic: &crate::store::McpSemantic) -> Value {
    let tiers = super::test_support::rust_semantic("fresh", [326, 14, 312, 0, 29]);
    super::test_support::incoming(result, semantic, &tiers)
}

/// #1946: a binding that isn't current is `stale`, also without a single target. A current one
/// names a declaration only with a dispatch boundary and a located target.
#[test]
fn unproven_bindings_count_only_current_bindings_outside_stale() {
    use crate::{
        graph_query::BoundaryReason as Boundary,
        semantic_evidence::{
            Freshness::{Fresh, PossiblyStale, Stale},
            Resolution::{Ambiguous, Resolved, Unresolved},
        },
        store::{BindingMatch, CallOf, UnprovenBinding},
    };
    let (facts, semantic) = incoming(1);
    let selected = &facts.selected.selected.declaration.syntax_id;
    let count = |resolution, boundary, freshness, located: bool| {
        let mut bound = semantic.calls[0].clone().unwrap();
        bound.binding.resolution = resolution;
        if resolution != Resolved {
            bound.binding.declared_target = None;
        }
        bound.boundary_reason = boundary;
        bound.effective_freshness = freshness;
        if !located {
            bound.target_id = None;
        }
        // `selected`, then a declaration the binding doesn't name.
        [selected.as_str(), "sid:v1:other"]
            .map(|id| BindingMatch::unproven(Some(&bound), CallOf::only(&id.to_owned())))
    };
    let none = [UnprovenBinding::NoTarget; 2];
    let stale = [UnprovenBinding::Stale; 2];
    let named = [
        UnprovenBinding::PointsHere,
        UnprovenBinding::PointsElsewhere,
    ];
    for (resolution, boundary, freshness, located, expected) in [
        (Resolved, Boundary::Dispatch, Fresh, true, named),
        (Resolved, Boundary::Dispatch, Fresh, false, stale),
        (Resolved, Boundary::Dispatch, PossiblyStale, true, stale),
        // What `call_disposition` gives a direct binding without a located target.
        (Resolved, Boundary::Stale, Fresh, false, stale),
        (Resolved, Boundary::CatchingUp, PossiblyStale, false, stale),
        (Ambiguous, Boundary::Ambiguous, Fresh, false, none),
        (Unresolved, Boundary::Unresolved, Fresh, false, none),
        (Ambiguous, Boundary::Stale, Stale, false, stale),
        (Unresolved, Boundary::Stale, Stale, false, stale),
        // An older basis keeps the resolution's boundary, and is possibly stale.
        (Ambiguous, Boundary::Ambiguous, PossiblyStale, false, stale),
        (
            Unresolved,
            Boundary::Unresolved,
            PossiblyStale,
            false,
            stale,
        ),
    ] {
        assert_eq!(
            count(resolution, boundary, freshness, located),
            expected,
            "{resolution:?} {boundary:?} {freshness:?} {located}"
        );
    }
    assert_eq!(
        BindingMatch::unproven(None, CallOf::only(selected)),
        UnprovenBinding::NoTarget
    );
}

/// #2046: the calls resolved before are those that older evidence of an unchanged file resolved
/// directly to the selected declaration. They are a part of the stale ones, never proof.
#[test]
fn only_direct_calls_by_older_evidence_are_bound_before() {
    use crate::{
        graph_query::BoundaryReason as Boundary,
        semantic_evidence::{Dispatch, Freshness, Resolution},
        store::{BindingMatch, CallOf, CallSemantic, CalledAs, UnprovenBinding},
    };
    let (facts, mut semantic) = incoming(1);
    let own = facts.selected.selected.declaration.syntax_id.clone();
    let mut older = semantic.calls[0].clone().unwrap();
    older.binding.dispatch = Dispatch::Direct;
    older.boundary_reason = Boundary::None;
    older.effective_freshness = Freshness::PossiblyStale;
    type Change = fn(&mut CallSemantic);
    let changes: [(&str, Change, u64); 13] = [
        ("direct", |_| {}, 1),
        (
            "constructor",
            |call| call.binding.dispatch = Dispatch::Constructor,
            1,
        ),
        (
            "target file changed",
            |call| {
                call.boundary_reason = Boundary::CatchingUp;
                call.target_id = None;
            },
            1,
        ),
        (
            "target file needs a run",
            |call| {
                call.boundary_reason = Boundary::NeedsReimport;
                call.target_id = None;
            },
            1,
        ),
        (
            "fresh",
            |call| call.effective_freshness = Freshness::Fresh,
            0,
        ),
        (
            "file changed",
            |call| call.effective_freshness = Freshness::Stale,
            0,
        ),
        (
            "dynamic",
            |call| call.binding.dispatch = Dispatch::Dynamic,
            0,
        ),
        (
            "unknown",
            |call| call.binding.dispatch = Dispatch::Unknown,
            0,
        ),
        (
            "ambiguous",
            |call| call.binding.resolution = Resolution::Ambiguous,
            0,
        ),
        (
            "unresolved",
            |call| call.binding.resolution = Resolution::Unresolved,
            0,
        ),
        (
            "external",
            |call| call.binding.resolution = Resolution::External,
            0,
        ),
        (
            "stale target",
            |call| call.binding.stale_target = Some(true),
            0,
        ),
        ("no target", |call| call.binding.declared_target = None, 0),
    ];
    for (what, change, expected) in changes {
        let mut call = older.clone();
        change(&mut call);
        semantic.calls[0] = Some(call);
        let tally = super::tally_callers(&facts, &semantic);
        assert_eq!(tally.bound_before, expected, "{what}");
        assert_eq!(tally.bound, u64::from(what == "fresh"), "{what}");
        assert!(
            tally.bound_before <= tally.unproven_bindings.stale,
            "{what}"
        );
        assert!(tally.unproven_bindings.stale <= tally.unproven, "{what}");
    }
    let named = std::slice::from_ref(&own);
    let other = ["sid:v1:other".to_owned()];
    for (own, siblings, site, expected) in [
        (named, &other[..], CalledAs::Plain, true),
        // Another declaration, the class of a constructor, and what may not be a `new` call.
        (&other[..], &[], CalledAs::Plain, false),
        (&other, named, CalledAs::Plain, false),
        (named, &other, CalledAs::MaybeNew, false),
        (named, &other, CalledAs::Property, false),
    ] {
        let call = CallOf {
            own,
            siblings,
            site,
        };
        assert_eq!(BindingMatch::bound_before(Some(&older), call), expected);
        assert_eq!(
            BindingMatch::unproven(Some(&older), call),
            UnprovenBinding::Stale
        );
    }
    let plain = CallOf::only(&own);
    assert!(!BindingMatch::bound_before(None, plain));
}

/// #1982: a binding whose external name may be the checkout's own names no target. One that
/// isn't current still counts as stale.
#[test]
fn an_external_name_that_may_be_own_is_no_target() {
    use crate::{
        graph_query::BoundaryReason as Boundary,
        semantic_evidence::Freshness::{Fresh, Stale},
        semantic_records as sem,
        store::{BindingMatch, CallOf, UnprovenBinding},
    };
    let (facts, semantic) = incoming(1);
    let id = &facts.selected.selected.declaration.syntax_id;
    for (boundary, freshness, after, unproven) in [
        (
            Boundary::External,
            Fresh,
            Boundary::Unresolved,
            UnprovenBinding::NoTarget,
        ),
        (
            Boundary::Stale,
            Stale,
            Boundary::Stale,
            UnprovenBinding::Stale,
        ),
    ] {
        let mut bound = semantic.calls[0].clone().unwrap();
        bound.boundary_reason = boundary;
        bound.effective_freshness = freshness;
        bound.target_id = None;
        bound.binding.resolution = sem::Resolution::External;
        bound.binding.declared_target = Some(sem::Target::External {
            symbol: sem::SymbolKey {
                scheme: sem::SymbolScheme::Scip,
                symbol: "scip-typescript npm p 1.0.0 `a.ts`/run().".into(),
                scope: sem::SymbolScope::Global,
                document: None,
            },
        });
        let call = CallOf::only(id);
        assert_eq!(
            BindingMatch::of(Some(&bound), call),
            BindingMatch::PointsElsewhere
        );
        let bound = bound.without_external();
        assert_eq!(bound.binding.resolution, sem::Resolution::Unresolved);
        assert_eq!(bound.boundary_reason, after);
        assert_eq!(BindingMatch::of(Some(&bound), call), BindingMatch::NoTarget);
        assert_eq!(BindingMatch::unproven(Some(&bound), call), unproven);
        assert_eq!(BindingMatch::rank(Some(&bound), call), 2);
    }
}

/// #2006: a current binding to the selected constructor's class or to another constructor of it
/// points here, whether or not a graph would follow it. A call that may not be a `new` call is
/// never proved, and one of a property names no class.
#[test]
fn a_binding_beside_a_constructor_points_here() {
    use crate::{
        graph_query::BoundaryReason as Boundary,
        semantic_evidence::Freshness::{Fresh, Stale},
        store::{BindingMatch, CallOf, CalledAs, UnprovenBinding},
    };
    let (facts, semantic) = incoming(1);
    let named = std::slice::from_ref(&facts.selected.selected.declaration.syntax_id);
    let other = ["sid:v1:other".to_owned()];
    let says = |own, siblings, site, boundary, freshness| {
        let mut bound = semantic.calls[0].clone().unwrap();
        bound.boundary_reason = boundary;
        bound.effective_freshness = freshness;
        let call = CallOf {
            own,
            siblings,
            site,
        };
        let bound = Some(&bound);
        (
            BindingMatch::of(bound, call),
            BindingMatch::site(bound, call),
            BindingMatch::unproven(bound, call),
            BindingMatch::rank(bound, call),
        )
    };
    let here = (
        BindingMatch::PointsHere,
        Some(false),
        UnprovenBinding::PointsHere,
        1,
    );
    let stale = (
        BindingMatch::PointsHere,
        Some(false),
        UnprovenBinding::Stale,
        2,
    );
    for boundary in [Boundary::None, Boundary::Dispatch] {
        let beside = |freshness| says(&other, named, CalledAs::Plain, boundary, freshness);
        assert_eq!(beside(Fresh), here);
        assert_eq!(beside(Stale), stale);
        assert_eq!(
            says(named, &other, CalledAs::MaybeNew, boundary, Fresh),
            here
        );
        assert_eq!(
            says(named, &other, CalledAs::Property, boundary, Fresh),
            (
                BindingMatch::NoTarget,
                Some(false),
                UnprovenBinding::NoTarget,
                2
            )
        );
    }
    let (of, site, _, rank) = says(named, &other, CalledAs::Plain, Boundary::None, Fresh);
    assert_eq!((of, site, rank), (BindingMatch::BoundHere, Some(true), 0));
}

#[test]
fn explore_native_closure_incoming_rebases_offset_rows_counts_proofs_and_own_statuses() {
    use super::native::{RetainedRows, incoming_rows};
    let (mut facts, mut semantic) = incoming(6);
    facts.has_more = false;
    semantic.calls[0].as_mut().unwrap().boundary_reason = crate::graph_query::BoundaryReason::None;
    if let Some(crate::semantic_records::Target::Internal { syntax_id, .. }) =
        &mut semantic.calls[2].as_mut().unwrap().binding.declared_target
    {
        *syntax_id = "sid:v1:ffffffffffffffffffffffffffffffff".into();
    } else {
        panic!("fixture needs an internal declared target");
    }
    semantic.calls[3] = None;
    let pin = facts.selected.selected.pin;
    let paths: std::collections::BTreeSet<_> =
        std::iter::once(facts.selected.source.document.document.path.clone())
            .chain(
                facts
                    .calls
                    .iter()
                    .map(|call| call.call.document.path.clone()),
            )
            .collect();
    semantic.documents = paths
        .into_iter()
        .map(|path| crate::model::DocumentSemanticStatus {
            producer_id: "rust-analyzer".into(),
            language: "rust".into(),
            path,
            projection: crate::model::SemanticProjection {
                current_pin: pin,
                semantic_basis_pin: pin,
                basis_native_revision_id: REVISION.into(),
                semantic_status: crate::model::SemanticStatus::CatchingUp,
            },
        })
        .collect();
    facts.bound_elsewhere_omitted = 7;
    let project = |range| {
        incoming_rows(
            &facts,
            &semantic,
            &Default::default(),
            RetainedRows {
                range,
                producer_calls: 0,
                section: None,
            },
        )
        .unwrap()
    };
    let first = project(0..1);
    assert_eq!(
        first.data["bindingMatches"],
        json!({
            "boundHere":1,"pointsHere":0,"pointsElsewhere":0,"noTarget":0,
        })
    );
    let page = project(1..4);
    assert_eq!(
        page.data["bindingMatches"],
        json!({
            "boundHere":0,"pointsHere":1,"pointsElsewhere":1,"noTarget":1,
        })
    );
    assert_eq!(page.data["callers"][0]["callId"], facts.calls[1].call.id);
    assert_eq!(page.data["callers"][0]["doc"], 0);
    assert_eq!(page.data["callers"][1]["doc"], 1);
    assert_eq!(page.data["callers"][2]["doc"], 1);
    assert_eq!(page.data["documents"].as_array().unwrap().len(), 2);
    assert_eq!(page.data["semanticBases"].as_array().unwrap().len(), 1);
    assert_eq!(page.data["semanticDocuments"].as_array().unwrap().len(), 3);
    assert_eq!(page.data["boundElsewhereOmitted"], 7);
    assert_eq!(page.data["match"]["sameNameDeclarations"], 1);
    let proof_ids: Vec<_> = page.data["provenance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|proof| proof["id"].as_str().unwrap())
        .collect();
    assert!(!proof_ids.contains(&semantic.calls[0].as_ref().unwrap().provenance.id.as_str()));
    assert!(proof_ids.contains(&semantic.calls[2].as_ref().unwrap().provenance.id.as_str()));
    for range in [4..4, 6..6] {
        let empty = project(range);
        assert_eq!(empty.data["documents"], json!([]));
        assert_eq!(empty.data["semanticBases"], json!([]));
        assert_eq!(
            empty.data["bindingMatches"],
            json!({
                "boundHere":0,"pointsHere":0,"pointsElsewhere":0,"noTarget":0,
            })
        );
        assert_eq!(empty.data["coverage"].as_array().unwrap().len(), 1);
        assert_eq!(empty.data["provenance"].as_array().unwrap().len(), 1);
        assert_eq!(empty.data["semanticDocuments"].as_array().unwrap().len(), 1);
        assert_eq!(empty.data["boundElsewhereOmitted"], 7);
    }
    assert!(
        incoming_rows(
            &facts,
            &semantic,
            &Default::default(),
            RetainedRows {
                range: 7..7,
                producer_calls: 0,
                section: None,
            }
        )
        .is_err()
    );
}

#[test]
fn explore_native_closure_incoming_keeps_root_coverage_outside_the_searched_scope() {
    let (mut facts, semantic) = incoming(0);
    facts.has_more = false;
    facts.scope = [[0; 5]; 5];
    facts.selected.selected.coverage[0].state = "partial".into();
    let page = super::native::incoming_rows(
        &facts,
        &semantic,
        &Default::default(),
        super::native::RetainedRows {
            range: 0..0,
            producer_calls: 0,
            section: None,
        },
    )
    .unwrap();
    // #1674: the root's own partial tuple stays in the closure, but no longer labels an
    // answer it has no unmeasured site of: nothing in the searched scope is partial.
    assert_eq!(page.labels["partial"], false);
    assert_ne!(page.labels["warnings"][0]["code"], "coverageIncomplete");
    assert_eq!(page.data["completeness"]["status"], "complete");
    assert_eq!(page.data["coverage"][0]["state"], "partial");
    assert_eq!(
        page.data["scopeCoverage"][1]["coverage"],
        json!({
            "selected":0,"complete":0,"partial":0,"failed":0,"unselected":0,
        })
    );
    assert_eq!(page.data["documents"], json!([]));
}

#[test]
fn projected_call_and_shared_proofs_keep_original_history() {
    let (result, mut semantic) = incoming(1);
    let projection = crate::model::SemanticProjection {
        current_pin: result.selected.selected.pin,
        semantic_basis_pin: crate::model::IndexPin {
            index_revision: result
                .selected
                .selected
                .pin
                .index_revision
                .saturating_sub(1),
            ..result.selected.selected.pin
        },
        basis_native_revision_id: "revision:v2:historical".into(),
        semantic_status: crate::model::SemanticStatus::OlderBasis,
    };
    let bound = semantic.calls[0].as_mut().unwrap();
    bound.projection = Some(projection.clone());
    bound.effective_freshness = crate::semantic_evidence::Freshness::PossiblyStale;
    let evidence = call_evidence(Some(bound), None).unwrap();
    assert_eq!(evidence.freshness, "possiblyStale");
    assert_eq!(evidence.historical_freshness, "fresh");
    let mut proofs: Vec<Value> = bound.proofs.iter().map(|proof| json!(proof)).collect();
    label_projected_proofs(&mut proofs, &semantic, 1).unwrap();
    for proof in proofs {
        assert_eq!(proof["projection"], json!(projection));
        assert_eq!(proof["freshness"], "fresh");
        assert_eq!(proof["historicalFreshness"], "fresh");
        assert_eq!(proof["effectiveFreshness"], "possiblyStale");
    }
}

/// #724: only a fresh, direct binding to another located declaration excludes a caller.
/// A binding to the selected symbol, a dispatch boundary, a possibly stale or stale
/// binding and a binding without a located target keep the caller listed.
#[test]
fn only_a_fresh_direct_binding_elsewhere_excludes_a_caller() {
    use crate::graph_query::BoundaryReason;
    use crate::semantic_evidence::Freshness;
    let (result, semantic) = incoming(1);
    let selected = result.selected.selected.declaration.syntax_id.clone();
    let elsewhere = Some("sid:v1:2301cdb0e7c351db88fecd8aa523edc9".to_owned());
    let base = semantic.calls[0].clone().unwrap();
    let case = |target: Option<String>, boundary, freshness| {
        let mut bound = base.clone();
        bound.target_id = target;
        bound.boundary_reason = boundary;
        bound.effective_freshness = freshness;
        bound.bound_elsewhere(std::slice::from_ref(&selected))
    };
    assert!(case(
        elsewhere.clone(),
        BoundaryReason::None,
        Freshness::Fresh
    ));
    assert!(!case(
        Some(selected.clone()),
        BoundaryReason::None,
        Freshness::Fresh
    ));
    assert!(!case(
        elsewhere.clone(),
        BoundaryReason::Dispatch,
        Freshness::Fresh
    ));
    assert!(!case(
        elsewhere.clone(),
        BoundaryReason::None,
        Freshness::PossiblyStale
    ));
    assert!(!case(
        elsewhere.clone(),
        BoundaryReason::Stale,
        Freshness::Stale
    ));
    assert!(!case(None, BoundaryReason::None, Freshness::Fresh));
}

/// #724: the store's count of callers excluded as bound elsewhere is emitted as
/// `data.boundElsewhereOmitted`. Without exclusions the field is absent and the page is
/// unchanged.
#[test]
fn incoming_reports_callers_omitted_as_bound_elsewhere() {
    let run = |omitted: u64| {
        let (mut result, semantic) = incoming(4);
        result.bound_elsewhere_omitted = omitted;
        section(&result, &semantic)
    };
    let mut expected = run(0);
    assert!(expected["data"].get("boundElsewhereOmitted").is_none());
    expected["data"]["boundElsewhereOmitted"] = json!(2);
    assert_eq!(run(2), expected, "only the count is added");
}

/// #994 (owner ruling 2026-11-26, option B): each listed caller is tagged with what its
/// selected binding says about the selected declaration, and `data.bindingMatches` counts
/// the emitted callers per tag. No caller is removed or reordered: proven here; pointing
/// here unproven (a fresh dispatch boundary, a possibly stale binding); pointing
/// elsewhere unproven (a stale internal binding, an external one); no target (no binding,
/// an ambiguous binding).
#[test]
fn incoming_tags_each_caller_with_what_its_binding_says() {
    use crate::graph_query::BoundaryReason;
    use crate::semantic_evidence::Freshness;
    use crate::semantic_records::{Resolution, SymbolKey, SymbolScheme, SymbolScope, Target};
    let page = {
        let (result, mut semantic) = incoming(7);
        let selected = result.selected.selected.declaration.syntax_id.clone();
        let other = "sid:v1:2301cdb0e7c351db88fecd8aa523edc9".to_owned();
        let calls = &mut semantic.calls;
        // 0: fresh, direct, located at the selected declaration.
        let bound = calls[0].as_mut().unwrap();
        bound.boundary_reason = BoundaryReason::None;
        // 1: the fixture's fresh binding here behind a dispatch boundary stays unproven.
        // 2: a possibly stale binding to the selected declaration.
        let bound = calls[2].as_mut().unwrap();
        bound.boundary_reason = BoundaryReason::Stale;
        bound.effective_freshness = Freshness::PossiblyStale;
        bound.target_id = None;
        // 3: a stale binding to another same-name declaration.
        let bound = calls[3].as_mut().unwrap();
        bound.boundary_reason = BoundaryReason::Stale;
        bound.effective_freshness = Freshness::Stale;
        bound.target_id = None;
        if let Some(Target::Internal { syntax_id, .. }) = &mut bound.binding.declared_target {
            *syntax_id = other.clone();
        }
        // 4: a fresh external binding: no located target, so #724 keeps it.
        let bound = calls[4].as_mut().unwrap();
        bound.boundary_reason = BoundaryReason::External;
        bound.target_id = None;
        bound.binding.resolution = Resolution::External;
        bound.binding.declared_target = Some(Target::External {
            symbol: SymbolKey {
                scheme: SymbolScheme::Scip,
                symbol: "rust-analyzer cargo std 1.0.0 index_workspace().".into(),
                scope: SymbolScope::Global,
                document: None,
            },
        });
        // 5: no selected binding.
        calls[5] = None;
        // 6: an ambiguous binding whose candidates include the selected declaration.
        let bound = calls[6].as_mut().unwrap();
        bound.boundary_reason = BoundaryReason::Ambiguous;
        bound.target_id = None;
        bound.binding.resolution = Resolution::Ambiguous;
        let here = bound.binding.declared_target.take().unwrap();
        let mut elsewhere = here.clone();
        if let Target::Internal { syntax_id, .. } = &mut elsewhere {
            *syntax_id = other;
        }
        bound.binding.candidates = vec![elsewhere, here];
        assert!(
            semantic
                .calls
                .iter()
                .flatten()
                .all(|bound| !bound.bound_elsewhere(std::slice::from_ref(&selected)))
        );
        section(&result, &semantic)
    };
    let callers = page["data"]["callers"].as_array().unwrap();
    assert_eq!(callers.len(), 7, "every name match stays listed");
    let tags: Vec<_> = callers.iter().map(|c| c["bindingMatch"].clone()).collect();
    assert_eq!(
        tags,
        [
            "boundHere",
            "pointsHere",
            "pointsHere",
            "pointsElsewhere",
            "pointsElsewhere",
            "noTarget",
            "noTarget"
        ]
        .map(Value::from)
    );
    assert_eq!(
        page["data"]["bindingMatches"],
        json!({"boundHere":1,"pointsHere":2,"pointsElsewhere":2,"noTarget":2})
    );
}
