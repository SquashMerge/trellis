use super::test_support::{pending_tiers, rust_semantic};
use super::*;

#[test]
#[cfg(feature = "test-support")]
fn producer_reference_sample_keeps_only_the_fitting_prefix_and_its_proofs() {
    use crate::graph_query::GraphDirection;
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    let fixture = ReferenceFixture::new();
    let mut relation = fixture.relation(
        fixture.pin,
        GraphDirection::Callees,
        &[&fixture.caller],
        &Default::default(),
    );
    let original = relation.groups[0][0].clone();
    // A second proof would require another large dependency in the proof table.
    let mut other = original.clone();
    other.fact.provenance_id.push_str("-second");
    other.provenance.id.clone_from(&other.fact.provenance_id);
    other.provenance.basis.as_mut().unwrap().lookup_dependencies =
        vec!["x".repeat(super::super::wire::RESPONSE_BYTES)];
    relation.groups[0].push(other);
    relation.totals[0] += 1;
    let native = json!([{"callId":"native"}]);
    let envelope = with_references(
        "trellis_outgoing_calls",
        json!({"requestId":1,"truncated":false,"data":{"calls":native}}),
        true,
        &relation,
        None,
    )
    .unwrap();
    let data = &envelope["data"];
    assert_eq!(data["calls"], native);
    let references = &data["references"];
    assert_eq!(references["total"], 2);
    assert_eq!(references["omitted"], 1);
    assert_eq!(references["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        references["items"][0]["provenanceId"],
        original.provenance.id
    );
    assert_eq!(references["provenance"], json!([original.provenance]));
}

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
fn compact_keeps_projection_and_historical_freshness() {
    let projection = json!({
        "currentPin":{"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":2},
        "semanticBasisPin":{"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1},
        "basisNativeRevisionId":"revision:v2:basis", "semanticStatus":"olderBasis"
    });
    let mut data = json!({"calls":[{
        "binding":{},"semanticBasisRef":0,"freshness":"possiblyStale",
        "historicalFreshness":"fresh","projection":projection
    }],"coverage":[],"provenance":[],"semanticBases":[],
        "semanticDocuments":[{"projection":projection}]});
    compact_data(&mut data, "calls");
    let call = &data["calls"][0];
    assert_eq!(call["freshness"], "possiblyStale");
    assert_eq!(call["historicalFreshness"], "fresh");
    assert_eq!(call["projection"], projection);
    assert_eq!(data["semanticDocuments"][0]["projection"], projection);
    assert!(call.get("binding").is_none());
    assert!(call.get("semanticBasisRef").is_none());
    assert!(data.get("provenance").is_none());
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

#[test]
fn reimport_describe_and_find_outputs_satisfy_the_closed_catalog() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut tiers = Tiers::default();
    tiers[1].reimport = Some(crate::model::SemanticReimport::NeedsReimport {
        reason: "retained artifact no longer matches captured inputs".into(),
    });
    let basis = json!({
        "indexGeneration":"123e4567-e89b-42d3-a456-426614174000", "indexRevision":1
    });
    let mut rows = [[0; 5]; 5];
    rows[1] = [1, 1, 0, 0, 0];
    let mut described = describe(
        &json!(1),
        "project",
        "ready",
        None,
        Some((rows, tiers.clone())),
        Some(basis),
        false,
    );
    described["workspace"] = json!("/selected");
    described["catchingUp"] = json!(false);
    let found = find(
        &json!(2),
        super::test_support::fixture(&[], rows, false),
        &Default::default(),
        &tiers,
        std::path::Path::new("/selected"),
        false,
        true,
        false,
    )
    .unwrap()
    .unwrap();
    // #715: a zero-hit find shows the searched languages only, here Rust.
    assert_eq!(found["data"]["scopeCoverage"][0]["language"], "rust");
    assert_eq!(
        found["data"]["scopeCoverage"][0]["semantic"]["reimport"],
        described["data"]["languages"][1]["semantic"]["reimport"]
    );
    let script = r#"
const {createRequire} = require('node:module');
const {readFileSync} = require('node:fs');
const local = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv = local('ajv/dist/2020.js').default;
const ajv = new Ajv({strict:false});
const catalog = JSON.parse(readFileSync('tests/fixtures/mcp/catalog.json','utf8'));
for (const [name, output] of JSON.parse(readFileSync(0,'utf8'))) {
  const validate = ajv.compile(catalog.find(tool => tool.name === name).outputSchema);
  if (!validate(output)) throw Error(name + ': ' + JSON.stringify(validate.errors));
}
const pin = {indexGeneration:'123e4567-e89b-42d3-a456-426614174000',indexRevision:2};
const projection = {currentPin:pin,semanticBasisPin:{...pin,indexRevision:1},
  basisNativeRevisionId:'revision:v2:historical',semanticStatus:'olderBasis'};
// #1645: a definition used once is written in place, so it is found by its JSON pointer.
const at = (schema, pointer) => pointer.split('/').slice(1).reduce((node, key) => node[key], schema);
const documents = '/oneOf/0/properties/data/properties/semanticDocuments/items';
for (const name of ['trellis_outgoing_calls','trellis_incoming_calls']) {
  const schema = catalog.find(tool => tool.name === name).outputSchema;
  const compile = pointer => ajv.compile({...at(schema, pointer), $defs:schema.$defs});
  const values = {
    '/$defs/SemanticProjection':projection,
    [documents]:{producerId:'rust-analyzer',language:'rust',path:'src/lib.rs',projection}
  };
  for (const [definition,value] of Object.entries(values)) {
    const validate = compile(definition);
    if (!validate(value)) throw Error(name + ' valid ' + definition + ': ' + JSON.stringify(validate.errors));
    if (validate({...value,unknownProjectionField:true})) throw Error(name + ' accepted unknown ' + definition + ' field');
    for (const field of at(schema, definition).required) {
      const missing = {...value}; delete missing[field];
      if (validate(missing)) throw Error(name + ' accepted missing ' + definition + '.' + field);
    }
  }
  const validateDocument = compile(documents);
  if (validateDocument({...values[documents],projection:{...projection,unknownProjectionField:true}})) {
    throw Error(name + ' accepted unknown nested projection field');
  }
  // It fails for the nested field, not for a missing one.
  const errors = validateDocument.errors;
  if (!errors.some(error => error.instancePath === '/projection' && error.keyword === 'additionalProperties'
      && error.params.additionalProperty === 'unknownProjectionField')) {
    throw Error(name + ' rejected the nested projection for another reason: ' + JSON.stringify(errors));
  }
}
"#;
    let mut child = Command::new("node")
        .args(["-e", script])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node is required by tools/verify");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            &serde_json::to_vec(&json!([
                ["trellis_workspace_describe", described],
                ["trellis_find_symbols", found]
            ]))
            .unwrap(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// #1234 (owner ruling 2026-11-19): a Rust enum `variant` hit is a closed `Kind` in every tool
/// that emits one, and the enum stays closed to other spellings.
#[test]
fn find_variant_hit_satisfies_the_closed_catalog_kind() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut result = super::test_support::fixture(
        &[("Cpu".into(), "app", "src/lib.rs".into())],
        [[0; 5]; 5],
        false,
    );
    let declaration = &mut result.symbols[0].symbol.declaration;
    declaration.syntax_id = format!("sid:v1:{}", "c".repeat(32));
    std::sync::Arc::make_mut(&mut declaration.document).language = "rust".into();
    declaration.kind = "variant".into();
    declaration.key.kind = "variant".into();
    declaration.header.kind = "variant".into();
    let found = find(
        &json!(1),
        result,
        &Default::default(),
        &Tiers::default(),
        std::path::Path::new("/selected"),
        false,
        true,
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(found["data"]["symbols"][0]["kind"], "variant");
    let script = r#"
const {createRequire} = require('node:module');
const {readFileSync} = require('node:fs');
const local = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv = local('ajv/dist/2020.js').default;
const ajv = new Ajv({strict:false});
const catalog = JSON.parse(readFileSync('tests/fixtures/mcp/catalog.json','utf8'));
const found = JSON.parse(readFileSync(0,'utf8'));
const validate = ajv.compile(catalog.find(tool => tool.name === 'trellis_find_symbols').outputSchema);
if (!validate(found)) throw Error('variant hit: ' + JSON.stringify(validate.errors));
const renamed = JSON.parse(JSON.stringify(found));
renamed.data.symbols[0].kind = 'enumMember';
if (validate(renamed)) throw Error('Kind accepted enumMember');
// #1645: outgoing and incoming calls use Kind once, written in place.
const inlined = ['trellis_outgoing_calls','trellis_incoming_calls'];
const inlineKind = ['oneOf',1,'properties','data','properties','candidates','items','properties','kind'];
for (const tool of catalog) {
  const kind = inlined.includes(tool.name)
    ? inlineKind.reduce((node, key) => node[key], tool.outputSchema)
    : tool.outputSchema.$defs?.Kind;
  if (kind && !kind.enum.includes('variant')) throw Error(tool.name + ': Kind lacks variant');
}
"#;
    let mut child = Command::new("node")
        .args(["-e", script])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node is required by tools/verify");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&found).unwrap())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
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

/// #1690 (D4): a call graph's handoff header is reserved before the native fit and its
/// subject entries before the sample, so a byte-full answer still hands every subject off:
/// through an entry when one fits, else from `restartFromNode` at offset 0.
#[test]
#[cfg(feature = "test-support")]
fn a_byte_full_graph_hands_its_subjects_off_from_the_restart_node() {
    use crate::graph_query::GraphDirection::Callees;
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    let fixture = ReferenceFixture::new();
    let relation = fixture.relation(
        fixture.pin,
        Callees,
        &[&fixture.caller],
        &Default::default(),
    );
    assert_eq!(relation.totals, [1]);
    let subjects = [&fixture.caller];
    let mut args = serde_json::Map::new();
    args.insert("semanticProducerId".into(), json!("rust-analyzer"));
    args.insert("app".into(), Value::Null);
    let handoff = Handoff::new(&args, Callees, fixture.pin, true).unwrap();
    assert_eq!(handoff.tool, "trellis_outgoing_calls");
    assert_eq!(handoff.broadened, ["app"]);
    // A graph `semanticProducerId` of null is not a standalone argument, so it is not copied.
    args.insert("semanticProducerId".into(), Value::Null);
    args.remove("app");
    let plain = Handoff::new(&args, Callees, fixture.pin, true).unwrap();
    assert!(plain.broadened.is_empty());
    assert!(!plain.arguments.contains_key("semanticProducerId"));
    let nodes = json!([{"declaration":{"syntaxId":fixture.target.syntax_id}},
        {"declaration":{"syntaxId":fixture.caller.syntax_id}}]);
    let envelope = |pad: usize| {
        json!({"requestId":1,"truncated":false,"data":{"result":{"nodes":nodes,"edges":[]},
            "pad":"x".repeat(pad)}})
    };
    // The widest pad whose native answer still fits beside the reserved header and counters.
    let fits = |pad| {
        let mut reserved = envelope(pad);
        reserved["data"]["producerHandoff"] = plain.reserve();
        fits_with_reference_reservation(
            "trellis_call_graph",
            &reserved,
            true,
            super::super::wire::RESPONSE_BYTES,
        )
    };
    let mut full = super::super::wire::RESPONSE_BYTES;
    while !fits(full) {
        full -= 1;
    }
    let answer =
        |pad| with_graph_references(envelope(pad), true, &relation, &subjects, &plain).unwrap();
    let byte_full = answer(full);
    let shown = &byte_full["data"]["producerHandoff"];
    assert_eq!(shown["subjects"], json!([]), "{shown}");
    assert_eq!(shown["restartFromNode"], 1, "the caller is node 1: {shown}");
    assert_eq!(byte_full["data"]["references"]["items"], json!([]));
    assert_eq!(byte_full["data"]["references"]["total"], 1);
    assert!(frame_fits(
        "trellis_call_graph",
        &byte_full,
        true,
        super::super::wire::RESPONSE_BYTES
    ));
    // Room for an entry but not the row: the entry starts the subject at 0.
    let entry = answer(full - 200);
    let shown = &entry["data"]["producerHandoff"];
    assert_eq!(
        shown["subjects"],
        json!([{"symbolId":fixture.caller.syntax_id,"offset":0,"total":1}]),
        "{shown}"
    );
    assert_eq!(shown["restartFromNode"], Value::Null);
    assert_eq!(entry["data"]["references"]["items"], json!([]));
    // Room for the row: the sample emits the subject whole and no entry remains.
    let whole = answer(0);
    let shown = &whole["data"]["producerHandoff"];
    assert_eq!(shown["subjects"], json!([]), "{shown}");
    assert_eq!(shown["restartFromNode"], Value::Null);
    assert_eq!(
        whole["data"]["references"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(shown["arguments"]["segment"], "producer");
    assert_eq!(shown["arguments"]["schemaVersion"], 1);
}

/// #1855: a root closure and the function that holds it share rows, which count for the
/// closure. The function's own stream holds them all, so its entry starts at 0.
#[test]
#[cfg(feature = "test-support")]
fn a_graph_hands_off_the_function_of_a_root_closure_from_its_start() {
    use crate::graph_query::GraphDirection::{Callees, Callers};
    use crate::store::mcp_read::producer_reference_tests::ReferenceFixture;

    let fixture = ReferenceFixture::new();
    let function = &fixture.caller;
    let mut closure = function.clone();
    closure.kind = "anonymousFunction".into();
    closure.syntax_id = fixture.target.syntax_id.clone();
    closure.range.start += 1;
    let row = fixture.relation(fixture.pin, Callees, &[function], &Default::default());
    // The sample holds one of the function's three rows.
    let mut relation = row.clone();
    relation.groups = vec![Vec::new(), row.groups[0].clone()];
    relation.totals = vec![0, 3];
    relation.call_totals = vec![0, 0];
    let envelope = json!({"requestId":1,"truncated":false,"data":{"result":{"nodes":[
        {"declaration":{"syntaxId":closure.syntax_id}},
        {"declaration":{"syntaxId":function.syntax_id}}],"edges":[]}}});
    let offset = |closure: &crate::native_records::Declaration, direction| {
        let handoff = Handoff::new(&serde_json::Map::new(), direction, fixture.pin, true).unwrap();
        let subjects = [closure, function];
        let answer =
            with_graph_references(envelope.clone(), true, &relation, &subjects, &handoff).unwrap();
        answer["data"]["producerHandoff"]["subjects"][0]["offset"].clone()
    };
    assert_eq!(offset(&closure, Callees), 0);
    // Any other subject beside it shares none, and neither do the uses of the two.
    assert_eq!(offset(&fixture.target, Callees), 1);
    assert_eq!(offset(&closure, Callers), 1);
}

/// #1690 (D2): a call list page whose first row, here a producer reference, cannot fit even
/// alone is refused, never a success that makes no progress; one that fits is listed.
#[test]
#[cfg(feature = "test-support")]
fn a_page_whose_first_reference_cannot_fit_is_refused() {
    use crate::graph_query::GraphDirection::Callees;
    use crate::store::mcp_read::{McpOutgoing, producer_reference_tests::ReferenceFixture};

    let fixture = ReferenceFixture::new();
    let mut relation = fixture.relation(
        fixture.pin,
        Callees,
        &[&fixture.caller],
        &Default::default(),
    );
    let page = |relation: &crate::store::mcp_read::McpReferenceRelation| {
        let mut result = super::test_support::with_lines(McpOutgoing {
            owner: super::test_support::owner(),
            calls: vec![],
            has_more: false,
        });
        result.end = Some(0);
        outgoing_page(
            &json!(1),
            result,
            &super::outgoing_tests::syntax_only(),
            &Tiers::default(),
            false,
            Paging::Standalone {
                offset: 0,
                caller_keys: None,
                arguments: None,
                stream: Some(Stream {
                    native: true,
                    references: relation,
                    emitted: 0,
                }),
            },
            std::path::Path::new("/workspace"),
            false,
            true,
        )
        .unwrap()
    };
    let listed = page(&relation).unwrap();
    assert_eq!(
        listed["data"]["references"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(listed["data"]["page"]["nextOffset"].is_null());
    relation.groups[0][0]
        .provenance
        .basis
        .as_mut()
        .unwrap()
        .lookup_dependencies = vec!["x".repeat(super::super::wire::RESPONSE_BYTES)];
    assert!(page(&relation).is_none(), "a zero-progress page is refused");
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
        {"name":"authored","manifest":null},{"name":"detected","manifest":"app/package.json"}],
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
    assert_eq!(
        items[0]["row"]["identity"],
        serde_json::json!({"ordinal":0,"configuration":configuration})
    );
    assert_eq!(
        items[2],
        serde_json::json!({"type":"no_app","row":{"fileCount":3}})
    );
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
