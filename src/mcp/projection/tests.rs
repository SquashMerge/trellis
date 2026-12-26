use super::test_support::{pending_tiers, rust_semantic};
use super::*;

#[test]
#[cfg(feature = "test-support")]
fn producer_reference_origin_is_only_the_authenticated_capture_origin() {
    use crate::batch_descriptor::GenerationOrigin;
    use crate::graph_query::GraphDirection::Callees;
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    let fixture = ReferenceFixture::new();
    let mut relation = fixture.relation(
        fixture.pin,
        Callees,
        &[&fixture.caller],
        &Default::default(),
    );
    let row = &mut relation.groups[0][0];
    for (origin, expected) in [
        (None, None),
        (Some(GenerationOrigin::TrellisRun), Some("trellisRun")),
        (Some(GenerationOrigin::OwnerPickup), Some("ownerPickup")),
    ] {
        row.origin = origin;
        let mut page = ReferencePage::default();
        page.push(row, None).unwrap();
        assert_eq!(
            page.references.items[0]
                .get("origin")
                .and_then(Value::as_str),
            expected
        );
        assert_eq!(page.references.items[0]["provenanceId"], row.provenance.id);
        if origin.is_none() {
            assert!(page.references.items[0].get("origin").is_none());
        }
    }
}

/// #660: only the answer's pending languages are listed, in #22 order, and `[]` when none.
#[test]
fn semantic_status_lists_the_answers_pending_languages_in_order() {
    use crate::model::SemanticStatus::{CatchingUp, NeedsReimport};
    let tiers = pending_tiers(&[
        ("typescript", CatchingUp, "re-import pending"),
        ("java", NeedsReimport, "re-import required"),
        ("rust", NeedsReimport, "producer profile pin changed"),
    ]);
    assert_eq!(
        semantic_status(&tiers, ["typescript", "rust", "java", "rust"]),
        json!([
            {"language":"java","state":"needsReimport","reason":"re-import required"},
            {"language":"rust","state":"needsReimport","reason":"producer profile pin changed"},
            {"language":"typescript","state":"catchingUp","reason":"re-import pending"},
        ])
    );
    assert_eq!(
        semantic_status(&tiers, ["rust", "python"]),
        json!([{"language":"rust","state":"needsReimport","reason":"producer profile pin changed"}])
    );
    assert_eq!(semantic_status(&tiers, ["python"]), json!([]));
    assert_eq!(semantic_status(&tiers, Vec::<&str>::new()), json!([]));
    assert_eq!(semantic_status(&Tiers::default(), ["rust"]), json!([]));

    // #1840: a batch that fell back from the resident server is named, after pending work.
    use crate::batch_descriptor::ResidentFallback;
    let mut tiers = tiers;
    tiers[1].resident_fallback = Some(ResidentFallback::MemoryLimit);
    assert_eq!(
        semantic_status(&tiers, ["rust"])[0]["state"],
        "needsReimport"
    );
    tiers[1].pending = None;
    assert_eq!(
        semantic_status(&tiers, ["rust"]),
        json!([{"language":"rust","state":"residentFallback","reason":"calls and references written by macros may be missing: rust-analyzer's resident server stopped (memory limit)"}])
    );
    assert!(
        crate::mcp::tools::failure(&json!(1), "not_found")
            .get("semanticStatus")
            .is_none()
    );
}

/// #980: the one `coverageIncomplete` warning names each incomplete tier and its languages
/// once, in #22 order, and there is none when both tiers are complete.
#[test]
fn coverage_incomplete_names_each_tier_and_its_languages() {
    let message = |syntax: &[&str], semantic: &[&str]| {
        coverage_incomplete(syntax, semantic).map(|warning| {
            assert_eq!(warning["code"], "coverageIncomplete");
            assert_eq!(warning["provenanceId"], Value::Null);
            warning["message"].as_str().unwrap().to_owned()
        })
    };
    assert_eq!(message(&[], &[]), None);
    assert_eq!(
        message(&["typescript", "java", "typescript"], &[]).unwrap(),
        "Selected syntax coverage is incomplete for java, typescript"
    );
    assert_eq!(
        message(&[], &["python"]).unwrap(),
        "Selected semantic coverage is incomplete for python"
    );
    assert_eq!(
        message(&["javascript"], &["rust"]).unwrap(),
        "Selected syntax coverage is incomplete for javascript; \
         selected semantic coverage is incomplete for rust"
    );
    // #1674: document coverage no longer reaches a call answer's warnings; only the
    // answer's scoped `coverageIncomplete` does, ahead of the rest.
    let semantic = crate::store::McpSemantic::syntax_only("note", 0);
    let warnings = call_warnings(None, &semantic, []);
    assert_eq!(warnings[0]["code"], "syntaxOnly");
    let scoped = json!({"code":"coverageIncomplete","message":"m","provenanceId":null});
    let warnings = call_warnings(Some(scoped.clone()), &semantic, []);
    assert_eq!(warnings[0], scoped);
    assert_eq!(warnings[1]["code"], "syntaxOnly");
}

#[test]
fn describe_has_five_rows_typescript_last() {
    let basis = json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1});
    let mut rows = [[0; 5]; 5];
    rows[4] = [3, 3, 0, 0, 1];
    let ready = describe(
        &json!(2),
        "project",
        "ready",
        None,
        Some((rows, Tiers::default())),
        Some(basis),
        false,
    );
    let languages: Vec<&str> = ready["data"]["languages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["language"].as_str().unwrap())
        .collect();
    assert_eq!(
        languages,
        ["java", "rust", "python", "javascript", "typescript"]
    );
    assert_eq!(
        ready["data"]["languages"][4]["coverage"],
        json!({"selected":3,"complete":3,"partial":0,"failed":0,"unselected":1})
    );
}

#[test]
fn describe_closed_ready_and_missing_head() {
    let empty = describe(&json!(1), "project", "reconciling", None, None, None, false);
    assert!(empty["evidenceBasis"].is_null());
    assert_eq!(empty["data"]["languages"], json!([]));
    assert_eq!(empty["partial"], true);
    let rows = [[0, 0, 0, 0, 0], [2, 1, 1, 0, 3], [0; 5], [0; 5], [0; 5]];
    let basis = json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1});
    let ready = describe(
        &json!(2),
        "project",
        "ready",
        None,
        Some((rows, Tiers::default())),
        Some(basis.clone()),
        true,
    );
    assert_eq!(ready["evidenceBasis"], basis);
    assert_eq!(ready["data"]["watcherDegraded"], true);
    assert_eq!(ready["data"]["toolVersion"], 90);
    assert_eq!(
        ready["data"]["languages"][1]["coverage"],
        json!({
        "selected":2,"complete":1,"partial":1,"failed":0,"unselected":3})
    );
    assert_eq!(ready["partial"], true);
    assert_eq!(ready["data"]["languages"].as_array().unwrap().len(), 5);
    // Without imported evidence every language is syntax, with no producer.
    for language in ready["data"]["languages"].as_array().unwrap() {
        assert_eq!(language["nativeCoverageTier"], "syntax");
        assert_eq!(language["semantic"]["available"], false);
        assert_eq!(language["semantic"]["producerId"], Value::Null);
        assert_eq!(language["semantic"]["freshness"], "unavailable");
        assert_eq!(language["semantic"]["reimport"], Value::Null);
    }
}

#[test]
fn reimport_is_shared_by_describe_and_scope_without_claiming_evidence() {
    let mut tiers = Tiers::default();
    tiers[1].reimport = Some(crate::model::SemanticReimport::NeedsReimport {
        reason: "producer profile pin changed".into(),
    });
    let rows = [[0; 5]; 5];
    let described = describe(
        &json!(1),
        "project",
        "ready",
        None,
        Some((rows, tiers.clone())),
        None,
        false,
    );
    let scope = language_status(&rows, &tiers);
    let semantic = &described["data"]["languages"][1]["semantic"];
    assert_eq!(
        semantic["reimport"],
        json!({
            "state":"needsReimport", "reason":"producer profile pin changed"
        })
    );
    assert_eq!(scope[1]["semantic"]["reimport"], semantic["reimport"]);
    assert_eq!(semantic["available"], false);
    assert_eq!(semantic["producerId"], Value::Null);
    assert_eq!(semantic["freshness"], "unavailable");
    assert_eq!(described["partial"], false);
    assert!(syntax_only(&tiers, ["rust"]).is_some());
    // Another producer's fresh publication may coexist with retained work.
    tiers[1].producer_id = Some("other-producer".into());
    tiers[1].freshness = "fresh";
    tiers[1].counts = [1, 1, 0, 0, 0];
    let fresh = language_status(&rows, &tiers);
    assert_eq!(fresh[1]["semantic"]["available"], true);
    assert_eq!(fresh[1]["semantic"]["reimport"], semantic["reimport"]);
}

/// #528: `syntaxOnly` names, in #22 order, only the answer's languages without
/// available semantic evidence, and is dropped when all of them have it.
#[test]
fn syntax_only_names_only_languages_without_available_semantic_evidence() {
    let tiers = rust_semantic("fresh", [3, 3, 0, 0, 0]);
    assert_eq!(syntax_only(&tiers, ["rust"]), None);
    assert_eq!(
        syntax_only(&tiers, ["rust", "javascript", "java", "rust"]).unwrap()["message"],
        "This answer is syntax-derived; no fresh semantic evidence is selected for java, javascript"
    );
    assert_eq!(
        syntax_only(&tiers, Vec::<&str>::new()).unwrap()["message"],
        "This answer is syntax-derived"
    );
    for (freshness, counts) in [
        ("possiblyStale", [3, 3, 0, 0, 0]),
        ("stale", [3, 3, 0, 0, 0]),
        ("unavailable", [2, 0, 0, 2, 0]),
    ] {
        let warning = syntax_only(&rust_semantic(freshness, counts), ["rust"]).unwrap();
        assert_eq!(warning["code"], "syntaxOnly");
        assert_eq!(warning["provenanceId"], Value::Null);
    }
}

/// #528: a fresh selected import reports the semantic tier beside native coverage;
/// partial semantic coverage stays partial, and stale evidence stays syntax.
#[test]
fn describe_names_why_semantic_tuples_are_partial() {
    use crate::model::{GapOccurrences, PartialReasons, SemanticCoverageSummary};
    let mut tiers = rust_semantic("fresh", [355, 300, 55, 0, 0]);
    let mut summary = SemanticCoverageSummary {
        complete: 300,
        partial: 55,
        partial_reasons: PartialReasons {
            native_gaps: 54,
            native_gaps_only: 53,
            capped: 2,
            unsupported_occurrences: GapOccurrences {
                macro_invocation: 900,
                attribute_item: 40,
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    summary.summary = summary.describe();
    tiers[1].partial_reasons = Some(summary);
    let described = describe(
        &json!(1),
        "project",
        "ready",
        None,
        Some((
            [[0; 5], [355, 300, 55, 0, 0], [0; 5], [0; 5], [0; 5]],
            tiers.clone(),
        )),
        None,
        false,
    );
    assert_eq!(
        described["data"]["languages"][1]["semantic"]["partialReasons"],
        json!({"nativeGaps":54,"nativeGapsOnly":53,"capped":2,"omitted":0,
            "capturedDiagnostics":0,"unrecorded":0,
            "summary":"partial: 55 · native gaps 54, document cap 2"})
    );
    // #1637: the occurrences are the row's `sites.opaqueSkips`, not repeated here.
    assert_eq!(
        described["data"]["languages"][0]["semantic"]["partialReasons"],
        Value::Null
    );
    // Only describe carries the reasons; scope coverage keeps its compact shape.
    assert!(
        language_status(&[[0; 5]; 5], &tiers)[1]["semantic"]
            .get("partialReasons")
            .is_none()
    );
}

/// #1637: every language row, in describe and in scope coverage, counts the language's
/// measured calls by selected binding beside the opaque-construct skips.
#[test]
fn language_rows_carry_the_site_summary() {
    use crate::model::{GapOccurrences, SiteSummary};
    let mut tiers = rust_semantic("fresh", [355, 300, 55, 0, 0]);
    tiers[1].sites = SiteSummary {
        bound: 9000,
        unresolved: 40,
        no_evidence: 12,
        producer_calls: 7,
        opaque_skips: GapOccurrences {
            macro_invocation: 900,
            attribute_item: 40,
            macro_definition: 3,
            other: 1,
        },
    };
    let expected = json!({"bound":9000,"unresolved":40,"noEvidence":12,"producerCalls":7,
        "opaqueSkips":{"macroInvocation":900,"attributeItem":40,"macroDefinition":3,"other":1}});
    let zero = json!({"bound":0,"unresolved":0,"noEvidence":0,"producerCalls":0,
        "opaqueSkips":{"macroInvocation":0,"attributeItem":0,"macroDefinition":0,"other":0}});
    let scope = language_status(&[[0; 5]; 5], &tiers);
    assert_eq!(scope[1]["semantic"]["sites"], expected);
    assert_eq!(scope[0]["semantic"]["sites"], zero);
    let described = describe(
        &json!(1),
        "project",
        "ready",
        None,
        Some((
            [[0; 5], [355, 300, 55, 0, 0], [0; 5], [0; 5], [0; 5]],
            tiers,
        )),
        None,
        false,
    );
    assert_eq!(
        described["data"]["languages"][1]["semantic"]["sites"],
        expected
    );
}

#[test]
fn describe_reports_the_imported_semantic_tier_per_language() {
    let rows = [
        [1, 1, 0, 0, 0],
        [355, 22, 333, 0, 0],
        [0; 5],
        [0; 5],
        [0; 5],
    ];
    let basis = json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1});
    let fresh = describe(
        &json!(1),
        "project",
        "ready",
        None,
        Some((rows, rust_semantic("fresh", [355, 300, 55, 0, 0]))),
        Some(basis.clone()),
        false,
    );
    let rust = &fresh["data"]["languages"][1];
    // Native coverage is labelled separately from the selected semantic import.
    assert_eq!(rust["nativeCoverageTier"], "syntax");
    assert!(rust.get("evidenceTier").is_none());
    assert_eq!(
        rust["coverage"],
        json!({"selected":355,"complete":22,"partial":333,"failed":0,"unselected":0})
    );
    assert_eq!(
        rust["semantic"],
        json!({"available":true,"producerId":"rust-analyzer","freshness":"fresh","note":null,
            "coverage":{"selected":355,"complete":300,"partial":55,"failed":0,"unselected":0},
            "partialReasons":null,"reimport":null,"documentStatus":{"olderBasis":0,"catchingUp":0,"needsReimport":0},"sites":{"bound":0,"unresolved":0,"noEvidence":0,"producerCalls":0,"opaqueSkips":{"macroInvocation":0,"attributeItem":0,"macroDefinition":0,"other":0}}})
    );
    assert_eq!(
        fresh["data"]["languages"][0]["semantic"]["available"],
        false
    );
    assert_eq!(fresh["partial"], true);
    let stale = describe(
        &json!(2),
        "project",
        "ready",
        None,
        Some((rows, rust_semantic("stale", [355, 355, 0, 0, 0]))),
        Some(basis),
        false,
    );
    assert_eq!(
        stale["data"]["languages"][1]["semantic"]["available"],
        false
    );
    assert_eq!(
        stale["data"]["languages"][1]["semantic"]["freshness"],
        "stale"
    );
}

#[test]
fn workspace_inventory_1775_fixed_rows_and_four_app_states() {
    let described = super::describe(
        &serde_json::json!(1),
        "checkout",
        "ready",
        None,
        Some(([[0; 5]; 5], Default::default())),
        None,
        false,
    );
    let data = &described["data"];
    let configuration = Some(serde_json::json!({"path":".trellis/rules.toml",
        "source":"checkout-config","contentHash":"a".repeat(64)}));
    let apps = serde_json::json!({"state":"ready","items":[
        {"name":"authored","manifest":null,"fileCount":1},
        {"name":"detected","manifest":"app/package.json","fileCount":4}],
        "noApp":{"fileCount":3}});
    let (fixed, items, meta) = super::workspace_inventory(data, &apps, &configuration);
    assert_eq!(fixed.len(), 6);
    assert_eq!(fixed[0]["type"], "workspace_status");
    assert_eq!(fixed[0]["row"]["indexState"], "ready");
    assert_eq!(
        fixed[1..]
            .iter()
            .map(|row| row["row"].clone())
            .collect::<Vec<_>>(),
        *data["languages"].as_array().unwrap()
    );
    assert_eq!(items.len(), 3);
    // The largest first (#1941); an app's identity keeps its place in the inventory.
    assert_eq!(
        items[0],
        serde_json::json!({"type":"app","row":{"app":apps["items"][1],
            "identity":{"ordinal":1,"configuration":configuration}}})
    );
    assert_eq!(
        items[1],
        serde_json::json!({"type":"no_app","row":{"fileCount":3}})
    );
    assert_eq!(items[2]["row"]["identity"]["ordinal"], 0);
    assert_eq!(meta["limits"], data["limits"]);
    for state in ["building", "invalidRules", "unavailable"] {
        let mut passive = apps.clone();
        passive["state"] = serde_json::json!(state);
        // Even a stale nonempty payload cannot leak inventory in a nonready state.
        let (prefix, rows, meta) = super::workspace_inventory(data, &passive, &configuration);
        assert_eq!(prefix, fixed);
        assert!(rows.is_empty());
        assert_eq!(meta["apps"], serde_json::json!({"state":state}));
    }
}

#[test]
fn document_refs_order_revisions_and_full_keys() {
    let version = |source_set: &str, revision: &str| crate::store::mcp_read::McpDocumentVersion {
        document: crate::native_evidence::DocumentKey {
            source_set_id: source_set.into(),
            language: "javascript".into(),
            path: "a.js".into(),
        },
        revision_id: revision.into(),
        content_hash: "a".repeat(64),
        provenance_id: "proof".into(),
    };
    let other = version("other", "rev:1");
    let later = version("same", "rev:2");
    let earlier = version("same", "rev:1");
    let (documents, refs) = document_table([&later, &other, &earlier, &other]).unwrap();
    assert_eq!(documents.len(), 3);
    assert_eq!(document_ref(&refs, &other), Some(0));
    assert_eq!(document_ref(&refs, &earlier), Some(1));
    assert_eq!(document_ref(&refs, &later), Some(2));
    assert!(document_table(std::iter::empty()).unwrap().0.is_empty());
    // One selected version of a document has one content and one proof.
    for differing_proof in [false, true] {
        let mut conflicting = later.clone();
        if differing_proof {
            conflicting.provenance_id = "other-proof".into();
        } else {
            conflicting.content_hash = "b".repeat(64);
        }
        let failure = document_table([&later, &conflicting]).unwrap_err();
        assert!(failure.starts_with("store_unavailable"));
    }
}
