//! Closed, ordered protocol-only MCP catalog. No store-derived schemas or remote references.
//!
//! `tests/fixtures/mcp/default-catalog.json` is the reviewed golden of what `trellis mcp` lists,
//! each tool's small envelopes (#1590), and `default-catalog-full.json` of its full schemas as
//! published (each output definition inlined where that is smaller, #1645).
//! After a catalog change, or to settle a merge conflict in them, run
//! `tools/bless-mcp-fixtures`: it sets `TRELLIS_BLESS_MCP_CATALOG=1` for
//! `exact_full_catalog_and_bounds`, which rewrites the fixtures (pretty-printed, keys sorted,
//! trailing newline). Review the diff. `TOOL_VERSION` is bumped once per merge batch, not once
//! per PR: see "Version bumps" in `docs/amendments/README.md`.
use serde_json::{Value, json};

/// The definitions the tools' schemas share: the index basis, the failure envelope (Explore's has
/// the rule codes and diagnostic too), documents, ranges and semantic freshness.
const DEFINITIONS: &str = include_str!("definitions.json");

pub const TOOL_VERSION: u64 = 103;

/// The tools `trellis mcp` advertises and accepts (#1744), in listed order.
pub const NAMES: [&str; 3] = [
    super::explore::NAME,
    super::target_search::NAME,
    super::show::NAME,
];
/// A tool this server implements.
pub fn known(name: &str) -> bool {
    NAMES.contains(&name)
}

/// The catalog as written, with every named output definition. Tests read definitions by name
/// here; `advertised()` is what `tools/list` answers, and validates exactly the same (#1645).
pub fn authored() -> Vec<Value> {
    vec![
        super::explore::entry(),
        super::target_search::entry(),
        super::show_target::entry(),
    ]
}

/// The shared definitions, by name.
pub(super) fn definitions() -> serde_json::Map<String, Value> {
    serde_json::from_str(DEFINITIONS).expect("static definitions must parse")
}

fn reference_origin_schema() -> Value {
    json!({"enum":["trellisRun","ownerPickup"]})
}

fn reference_coverage_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "gapDocuments":{"$ref":"#/$defs/UInt"}
    },"required":["gapDocuments"]})
}

const REFERENCE_ROLES: [&str; 5] = ["read", "write", "type", "import", "alias"];

fn reference_item_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "document":{"$ref":"#/$defs/DocumentKey"},"revisionId":{"$ref":"#/$defs/Text"},
        "range":{"$ref":"#/$defs/Range"},"targetDocument":{"$ref":"#/$defs/DocumentKey"},
        "targetSyntaxId":{"$ref":"#/$defs/SyntaxId"},
        "ownerSyntaxId":{"anyOf":[{"$ref":"#/$defs/SyntaxId"},{"type":"null"}]},
        "roles":{"type":"array","items":{"enum":REFERENCE_ROLES}},
        "use":{"const":"reference"},"expansion":expansion_schema(),
        "provenanceId":{"$ref":"#/$defs/Text"},"origin":reference_origin_schema(),
        "projection":{"anyOf":[{"$ref":"#/$defs/SemanticProjection"},{"type":"null"}]}
    },"required":["document","revisionId","range","targetDocument","targetSyntaxId","ownerSyntaxId",
        "roles","use","provenanceId","projection"]})
}

const EXPANSION_ORIGINS: [&str; 3] = ["source", "definitionBody", "generated"];
const EXPANSION_TRIGGERS: [&str; 3] = ["macroInvocation", "attribute", "derive"];

/// #1690 (C2): what a producer use's expansion was: whose tokens, expanded by what.
fn expansion_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "origin":{"enum":EXPANSION_ORIGINS},
        "trigger":{"type":"object","additionalProperties":false,"properties":{
            "kind":{"enum":EXPANSION_TRIGGERS},"range":{"$ref":"#/$defs/Range"}},
            "required":["kind","range"]}
    },"required":["origin","trigger"]})
}

fn reference_proof_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "id":{"$ref":"#/$defs/Text"},"producerId":{"$ref":"#/$defs/Text"},
        "document":{"$ref":"#/$defs/DocumentKey"},"revisionId":{"$ref":"#/$defs/Text"},
        "contentHash":{"$ref":"#/$defs/Hash"},"evidenceKind":{"const":"semanticReference"},
        "basis":{"$ref":"#/$defs/SemanticBasis"},"freshness":{"$ref":"#/$defs/Freshness"},
        "derivedFrom":{"type":"object","additionalProperties":false,
            "properties":{"factDigest":{"$ref":"#/$defs/Hash"},"provenanceId":{"$ref":"#/$defs/Text"},
                "recordKind":{"enum":["occurrence","generatedUse"]}},
            "required":["provenanceId","recordKind","factDigest"]}
    },"required":["id","producerId","document","revisionId","contentHash","evidenceKind","basis",
        "freshness","derivedFrom"]})
}
/// The producer-reference DTOs, with every definition they use (#1684): Explore's closed
/// reference rows, proofs and coverage.
pub(super) fn reference_definitions() -> serde_json::Map<String, Value> {
    let mut defs = definitions();
    defs.insert("ReferenceItem".into(), reference_item_schema());
    defs.insert("ReferenceProof".into(), reference_proof_schema());
    defs.insert("ReferenceCoverage".into(), reference_coverage_schema());
    definition_closure(
        &defs,
        ["ReferenceItem", "ReferenceProof", "ReferenceCoverage"],
    )
}

/// Lets `Failure` in a tool's definitions say how far a checkout's first index is: a failure
/// without a head has `indexState` and a startup `progress` (#1744, #2083). Architecture
/// `building` keeps its own phase/count progress and retry fields.
pub(super) fn add_startup_progress(defs: &mut serde_json::Map<String, Value>) {
    let error = &mut defs.get_mut("Failure").expect("failure schema")["properties"]["error"];
    let building_progress = error["properties"]["progress"].clone();
    error["properties"]["indexState"] = json!({"enum":["indexing","reconciling"]});
    // Each branch of the conditions below types `progress` or forbids it.
    error["properties"]["progress"] = json!({});
    error["then"]["properties"]["progress"] = json!({"$ref":"#/$defs/BuildingProgress"});
    error["then"]["properties"]["indexState"] = json!(false);
    error["else"] = json!({
        "if":{"required":["indexState"]},
        "then":{"required":["progress"],"properties":{
            "code":{"const":"index_not_ready"},"retryable":{"const":true},
            "currentBasis":{"const":null},"currentContentHash":{"const":null},
            "progress":{"$ref":"#/$defs/StartupProgress"},"retryAfterMs":false}},
        "else":{"properties":{"progress":false,"retryAfterMs":false}}
    });
    defs.insert("BuildingProgress".into(), building_progress);
    defs.insert(
        "StartupProgress".into(),
        json!({"type":["object","null"],"additionalProperties":false,"properties":{
            "completed":{"$ref":"#/$defs/UInt"},
            "total":{"anyOf":[{"$ref":"#/$defs/UInt"},{"type":"null"}]}},
            "required":["completed","total"]}),
    );
}

/// The named definitions and every definition they refer to, transitively.
pub(super) fn definition_closure<'a>(
    defs: &serde_json::Map<String, Value>,
    roots: impl IntoIterator<Item = &'a str>,
) -> serde_json::Map<String, Value> {
    let mut closure = serde_json::Map::new();
    let mut pending: Vec<String> = roots.into_iter().map(str::to_owned).collect();
    while let Some(name) = pending.pop() {
        if closure.contains_key(&name) {
            continue;
        }
        let definition = defs
            .get(&name)
            .unwrap_or_else(|| panic!("definition {name}"))
            .clone();
        let text = definition.to_string();
        pending.extend(
            text.match_indices("#/$defs/")
                .map(|(at, prefix)| &text[at + prefix.len()..])
                .map(|rest| rest[..rest.find('"').unwrap_or(rest.len())].to_owned()),
        );
        closure.insert(name, definition);
    }
    closure
}
/// `authored()`, with each output definition inlined wherever that makes the schema smaller
/// (#1645). Input schemas, which clients convert
/// for models, stay as written. Inlining is deterministic, so a catalog is built once, on first use.
pub(crate) struct PublishedCatalog {
    cell: std::sync::OnceLock<Vec<Value>>,
    /// How many times this catalog was built: at most once.
    #[cfg(test)]
    builds: std::sync::atomic::AtomicUsize,
}
impl PublishedCatalog {
    pub(crate) const fn new() -> Self {
        Self {
            cell: std::sync::OnceLock::new(),
            #[cfg(test)]
            builds: std::sync::atomic::AtomicUsize::new(0),
        }
    }
    fn get(&self) -> &[Value] {
        self.cell.get_or_init(|| {
            #[cfg(test)]
            self.builds
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut entries = authored();
            for entry in &mut entries {
                super::schema_form::inline_definitions(&mut entry["outputSchema"]);
            }
            entries
        })
    }
}
/// The process's one published catalog.
static PUBLISHED: PublishedCatalog = PublishedCatalog::new();
/// The server's version is always the binary's package version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Modern discovery also declares the skills extension and the `resources` capability it
/// requires (#1437); legacy initialize keeps tools and prompts only.
// Not in the MCP identity: an incompatible change here bumps the relay protocol revision.
pub fn discover() -> Value {
    json!({"resultType":"complete","ttlMs":0,"cacheScope":"private",
        "supportedVersions":["2026-07-28","2025-11-25"],
        "capabilities":{"tools":{},"prompts":{},"resources":{},
            "extensions":{super::skills::EXTENSION:{},super::events::EXTENSION:{}}},
        "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"trellis","version":VERSION}}})
}
// Not in the MCP identity: an incompatible change here bumps the relay protocol revision.
pub fn initialize() -> Value {
    json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{},"prompts":{}},
        "serverInfo":{"name":"trellis","version":VERSION}})
}
/// Which schemas `tools/list` advertises (#1590, owner ruling 2026-12-07; inputs #1682).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputSchemas {
    /// Each tool's small, open output envelope (`output_envelope`) and its input schema
    /// without patterns or length and range bounds (`input_envelope`), the default: code-mode
    /// clients turn both into types the model reads. The server still validates every call
    /// against the full input schema.
    #[default]
    Envelope,
    /// Full input and output schemas: `trellis mcp --full-output-schemas`.
    Full,
}
/// The catalog as `tools/list` advertises it. Full schemas come from the inlined
/// catalog built once per process (#1645); an envelope reads the schema as written, which
/// validates exactly the same, so the default path never inlines.
pub fn advertised(schemas: OutputSchemas) -> Vec<Value> {
    advertised_from(&PUBLISHED, schemas)
}
/// `advertised`, with full schemas from `published`.
pub(crate) fn advertised_from(published: &PublishedCatalog, schemas: OutputSchemas) -> Vec<Value> {
    if schemas == OutputSchemas::Full {
        return published.get().to_vec();
    }
    let mut entries = authored();
    for entry in &mut entries {
        entry["inputSchema"] = super::input_envelope::envelope(&entry["inputSchema"]);
        entry["outputSchema"] = super::output_envelope::envelope(&entry["outputSchema"]);
    }
    entries
}
pub fn list(modern: bool, schemas: OutputSchemas) -> Value {
    let tools = advertised(schemas);
    if modern {
        json!({"resultType":"complete","ttlMs":0,"cacheScope":"private","tools":tools})
    } else {
        json!({"tools":tools})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::wire::{CATALOG_BYTES, RESPONSE_BYTES, write_relayed_capped, write_response};

    #[test]
    fn exact_full_catalog_and_bounds() {
        let bless = std::env::var_os("TRELLIS_BLESS_MCP_CATALOG").is_some();
        let golden = |schemas, file: &str, fixture: &str| -> Value {
            if !bless {
                return serde_json::from_str(fixture).unwrap();
            }
            // serde_json's map keeps keys sorted, so the blessed bytes are deterministic.
            let golden = Value::Array(advertised(schemas));
            let path = format!("{}/tests/fixtures/mcp/{file}", env!("CARGO_MANIFEST_DIR"));
            std::fs::write(path, serde_json::to_string_pretty(&golden).unwrap() + "\n").unwrap();
            golden
        };
        let default = golden(
            OutputSchemas::Envelope,
            "default-catalog.json",
            include_str!("../../tests/fixtures/mcp/default-catalog.json"),
        );
        let full = golden(
            OutputSchemas::Full,
            "default-catalog-full.json",
            include_str!("../../tests/fixtures/mcp/default-catalog-full.json"),
        );
        let (full_entries, entries) = (full.as_array().unwrap(), default.as_array().unwrap());
        assert_eq!(
            NAMES.to_vec(),
            entries
                .iter()
                .map(|e| e["name"].as_str().unwrap())
                .collect::<Vec<_>>()
        );
        assert_eq!(full_entries.len(), entries.len());
        // #1590, #1682: only the schemas differ, and each advertised input schema is its full
        // one without bounds.
        for (full, envelope) in full_entries.iter().zip(entries) {
            let mut same = envelope.clone();
            same["outputSchema"] = full["outputSchema"].clone();
            same["inputSchema"] = full["inputSchema"].clone();
            assert_eq!(&same, full);
            assert_eq!(
                envelope["inputSchema"],
                super::super::input_envelope::envelope(&full["inputSchema"])
            );
        }
        for (schemas, golden) in [
            (OutputSchemas::Envelope, default),
            (OutputSchemas::Full, full),
        ] {
            for modern in [false, true] {
                let result = list(modern, schemas);
                assert_eq!(result["tools"], golden);
                assert_eq!(result.get("resultType").is_some(), modern);
                for id in [
                    json!("\u{0000}".repeat(42) + "aa"),
                    json!(9007199254740991_i64),
                    json!(-9007199254740991_i64),
                ] {
                    let mut wire = Vec::new();
                    write_relayed_capped(
                        &mut wire,
                        None,
                        &json!({"jsonrpc":"2.0","id":id,"result":result}),
                        CATALOG_BYTES,
                    )
                    .unwrap();
                    assert!(wire.len() <= CATALOG_BYTES);
                    assert_eq!(wire.last(), Some(&b'\n'));
                }
            }
        }
        // #1437: the version is the package's, and only modern discovery declares the
        // skills extension and `resources`.
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
        assert_eq!(
            discover(),
            json!({"resultType":"complete","ttlMs":0,"cacheScope":"private","supportedVersions":["2026-07-28","2025-11-25"],"capabilities":{"tools":{},"prompts":{},"resources":{},"extensions":{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{}}},"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"trellis","version":env!("CARGO_PKG_VERSION")}}})
        );
        assert_eq!(
            initialize(),
            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{},"prompts":{}},"serverInfo":{"name":"trellis","version":env!("CARGO_PKG_VERSION")}})
        );
        for value in [discover(), initialize()] {
            for id in [
                json!("\u{0000}".repeat(42) + "aa"),
                json!(9007199254740991_i64),
                json!(-9007199254740991_i64),
            ] {
                let mut wire = Vec::new();
                write_response(&mut wire, &json!({"jsonrpc":"2.0","id":id,"result":value}))
                    .unwrap();
                assert!(wire.len() <= RESPONSE_BYTES);
            }
        }
    }
    /// `tools/list` with the largest admitted string ID, 256 bytes as a JSON token.
    fn largest_frame(modern: bool, schemas: OutputSchemas) -> Vec<u8> {
        let id = json!("\u{0000}".repeat(42) + "aa");
        let mut wire = Vec::new();
        write_relayed_capped(
            &mut wire,
            None,
            &json!({"jsonrpc":"2.0","id":id,"result":list(modern, schemas)}),
            CATALOG_BYTES,
        )
        .unwrap();
        wire
    }

    #[test]
    fn explore_catalog_keeps_both_entry_budgets() {
        let size = |value: &Value| serde_json::to_vec(value).unwrap().len();
        let compact_bytes = size(&advertised(OutputSchemas::Envelope)[0]);
        let full_bytes = size(&advertised(OutputSchemas::Full)[0]);
        assert!(compact_bytes <= 3_072, "{compact_bytes}");
        // #1684 (supervisor ruling 2026-12-15, under #1455): 12,288 bytes, from 8,192.
        assert!(full_bytes <= 12_288, "{full_bytes}");
    }

    /// #1744 §4: the advertised frame's budget, and the full schemas' (#1725: a named 16 KiB of
    /// headroom under `CATALOG_BYTES`), both with the largest admitted request ID.
    #[test]
    fn default_catalog_keeps_its_frame_budgets() {
        const FRAME: usize = 16_384;
        for modern in [false, true] {
            let small = largest_frame(modern, OutputSchemas::Envelope);
            assert!(small.len() <= FRAME, "{} bytes", small.len());
            let full = largest_frame(modern, OutputSchemas::Full);
            assert!(
                full.len() <= CATALOG_BYTES - 16 * 1024,
                "{} bytes",
                full.len()
            );
        }
        assert_eq!(CATALOG_BYTES, 524_288);
    }

    /// The shared definitions are closed, each is used, and the codes agents branch on are fixed.
    #[test]
    fn shared_definitions_are_closed_and_used() {
        fn walk(v: &Value) {
            if v.get("type").and_then(Value::as_str) == Some("object") && v.get("$ref").is_none() {
                assert_eq!(v["additionalProperties"], false, "{v}");
                for field in v["required"].as_array().unwrap() {
                    assert!(v["properties"].get(field.as_str().unwrap()).is_some());
                }
            }
            match v {
                Value::Array(a) => a.iter().for_each(walk),
                Value::Object(o) => o.values().for_each(walk),
                _ => (),
            }
        }
        let definitions = definitions();
        definitions.values().for_each(walk);
        let used: std::collections::BTreeSet<String> = authored()
            .iter()
            .flat_map(|tool| tool["outputSchema"]["$defs"].as_object().unwrap().clone())
            .map(|(name, _)| name)
            .collect();
        for name in definitions.keys() {
            // Search states the index status's three fields it answers, not the definition.
            let own = ["ExploreFailure", "SearchIndexStatus"].contains(&name.as_str());
            assert!(own || used.contains(name), "{name}");
        }
        assert_eq!(
            definitions["SearchIndexStatus"]["properties"]["unavailableReason"]["enum"],
            json!([
                null,
                "vector_budget_exceeded",
                "model_not_configured",
                "model_load_failed",
                "model_not_ready",
                "matrix_not_resident"
            ])
        );
        let codes = |failure: &str| {
            definitions[failure]["properties"]["error"]["properties"]["code"]["enum"]
                .as_array()
                .unwrap()
                .clone()
        };
        let mut explore = codes("ExploreFailure");
        explore.retain(|code| code != "rules_not_found");
        assert_eq!(explore, codes("Failure"));
    }

    /// Full schemas are opt-in, stay self-contained, and remain transport-bounded.
    #[test]
    fn catalog_schemas_stay_self_contained() {
        // Every schema is self-contained: MCP clients compile each tool's schema on its
        // own and must not dereference a non-local `$ref`; the default dialect is 2020-12.
        fn local_refs(v: &Value) {
            match v {
                Value::Array(a) => a.iter().for_each(local_refs),
                Value::Object(o) => {
                    if let Some(reference) = o.get("$ref") {
                        assert!(reference.as_str().unwrap().starts_with("#/$defs/"));
                    }
                    o.values().for_each(local_refs);
                }
                _ => (),
            }
        }
        for tool in advertised(OutputSchemas::Full) {
            for side in ["inputSchema", "outputSchema"] {
                assert!(tool[side].get("$schema").is_none());
                local_refs(&tool[side]);
            }
        }
    }
    /// #1645: each published schema validates exactly what its authored schema validates. With
    /// every local reference expanded the two are equal, and nothing else in an entry differs.
    #[test]
    fn published_schemas_expand_to_the_authored_schemas() {
        use crate::mcp::schema_form::expanded;
        let written = authored();
        let published = advertised(OutputSchemas::Full);
        assert_eq!(published.len(), written.len());
        for (published, written) in published.iter().zip(&written) {
            let name = &written["name"];
            let mut same = published.clone();
            same["outputSchema"] = written["outputSchema"].clone();
            assert_eq!(&same, written, "{name}");
            for side in ["inputSchema", "outputSchema"] {
                assert_eq!(
                    expanded(&published[side]),
                    expanded(&written[side]),
                    "{name} {side}"
                );
            }
            // The default envelope reads the schema as written; the published one gives the same.
            assert_eq!(
                crate::mcp::output_envelope::envelope(&published["outputSchema"]),
                crate::mcp::output_envelope::envelope(&written["outputSchema"]),
                "{name}"
            );
            let bytes = |schema: &Value| serde_json::to_vec(schema).unwrap().len();
            assert!(
                bytes(&published["outputSchema"]) < bytes(&written["outputSchema"]),
                "{name}"
            );
        }
    }
    /// #1645: a published catalog is inlined once, however many full listings and MCP identity
    /// computations read it, and gives the process's catalog and identity.
    #[test]
    fn full_schemas_are_inlined_once_per_catalog() {
        let catalog = PublishedCatalog::new();
        let advertise = |schemas| advertised_from(&catalog, schemas);
        for _ in 0..2 {
            assert_eq!(
                advertise(OutputSchemas::Full),
                advertised(OutputSchemas::Full)
            );
        }
        let identity =
            crate::daemon::protocol::identity_of(advertise, crate::daemon::protocol::listed);
        assert_eq!(identity, crate::daemon::protocol::mcp_identity());
        assert_eq!(catalog.builds.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    /// #864: the slimmed schemas change no failure on the wire. A sample of each kind of
    /// failure, built by the server's own constructors, keeps its exact JSON bytes and
    /// validates against every tool that can answer it, through the MCP SDK's validator.
    #[test]
    fn real_failures_keep_their_bytes_and_validate_against_the_slim_schemas() {
        use crate::daemon::registry::SelectionError;
        use crate::mcp::admission::Failure;
        use crate::mcp::tools::{admission_failure, attempted, attributed_root, failure};
        let id = json!(7);
        let root = std::path::Path::new("/w");
        let basis =
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":3});
        let with_basis = |mut envelope: Value| {
            envelope["error"]["currentBasis"] = basis.clone();
            envelope
        };
        let all: &[&str] = &NAMES;
        // Only Explore reads rules, so only it answers the rules codes.
        let explore: &[&str] = &NAMES[..1];
        let pin = crate::model::IndexPin {
            index_generation: "123e4567-e89b-42d3-a456-426614174000".parse().unwrap(),
            index_revision: 3,
        };
        let building = anyhow::Error::new(crate::http::architecture::ArchitectureBuilding {
            pin,
            progress: Some(crate::architecture_core::ArchitectureProgress {
                phase: "measuring",
                completed: 1,
                total: 3,
            }),
            rules: crate::http::architecture::WantedRules::Any,
            proposal: None,
            since: None,
            mappings: None,
        });
        let rules = crate::rules::parse("[layers").err().unwrap();
        let mut invalid_workspace = failure(&id, "invalid_request");
        invalid_workspace["error"]["attemptedWorkspace"] = attempted(&json!([]));
        let samples: Vec<(&[&str], Value)> = vec![
            (all, attributed_root(failure(&id, "not_found"), root, false)),
            (
                all,
                attributed_root(with_basis(failure(&id, "revision_conflict")), root, true),
            ),
            (
                all,
                attributed_root(failure(&id, "store_unavailable"), root, false),
            ),
            (
                all,
                attributed_root(with_basis(failure(&id, "deadline_exceeded")), root, false),
            ),
            (
                all,
                crate::mcp::tools::selection_failure(
                    &id,
                    SelectionError::NotAbsolute,
                    &json!("rel"),
                ),
            ),
            (
                all,
                crate::mcp::tools::selection_failure(
                    &id,
                    SelectionError::Unavailable,
                    &json!("/gone/".repeat(60)),
                ),
            ),
            (all, invalid_workspace),
            (all, failure(&id, "invalid_request")),
            (all, failure(&id, "range_too_large")),
            (
                all,
                admission_failure(&id, Failure::QueueFull, &json!("/w")),
            ),
            (all, admission_failure(&id, Failure::Deadline, &json!(null))),
            // #1321: the message names the bound and the observed total.
            (
                all,
                attributed_root(
                    with_basis(crate::mcp::tools::failure_for(
                        &id,
                        "bounded_work",
                        &anyhow::anyhow!(
                            "bounded_work: architecture stored total: 2400000000 bytes, \
                             over the 2 GiB limit"
                        ),
                    )),
                    root,
                    false,
                ),
            ),
            // #1278: a wait for the architecture build.
            (
                all,
                attributed_root(
                    with_basis(crate::mcp::architecture::failure(&id, &building)),
                    root,
                    false,
                ),
            ),
            // The located rule error (#836 rule 3).
            (
                explore,
                attributed_root(crate::mcp::architecture::failure(&id, &rules), root, false),
            ),
            (
                explore,
                attributed_root(failure(&id, "rules_not_found"), root, false),
            ),
            // #930: a finished answer over the cap, resolved (retryable while catching
            // up) and before resolution.
            (
                all,
                crate::mcp::tools::response_too_large(
                    &id,
                    &json!({"workspace":"/w","catchingUp":true,"evidenceBasis":basis}),
                ),
            ),
            (all, {
                let mut envelope = crate::mcp::tools::response_too_large(&id, &Value::Null);
                envelope["error"]["attemptedWorkspace"] = attempted(&json!("/w"));
                envelope
            }),
        ];
        let golden: Vec<&str> = include_str!("../../tests/fixtures/mcp/failures-864.txt")
            .lines()
            .collect();
        let actual: Vec<String> = samples
            .iter()
            .map(|(_, envelope)| serde_json::to_string(envelope).unwrap())
            .collect();
        assert_eq!(actual, golden, "failure bytes changed");
        let mut rows = Vec::new();
        // #1590: each failure validates against the full schema and the advertised envelope,
        // and (#1645) against the authored schema the full one is published from.
        for ((tool, written), advertised) in advertised(OutputSchemas::Full)
            .iter()
            .zip(authored())
            .zip(advertised(OutputSchemas::Envelope))
        {
            let name = tool["name"].as_str().unwrap();
            for (tools, envelope) in &samples {
                if tools.contains(&name) {
                    for schema in [
                        &tool["outputSchema"],
                        &written["outputSchema"],
                        &advertised["outputSchema"],
                    ] {
                        rows.push(json!({"name":name,"schema":schema,"value":envelope}));
                    }
                }
            }
        }
        assert_eq!(rows.len(), 3 * (3 * samples.len() - 2 * 2));
        let script = r#"const {createRequire} = require('node:module');
          const req = createRequire(process.cwd() + '/tests/mcp/package.json');
          const {AjvJsonSchemaValidator} = req('@modelcontextprotocol/sdk/validation/ajv');
          const sdk = new AjvJsonSchemaValidator();
          const rows = JSON.parse(require('node:fs').readFileSync(0, 'utf8'));
          const bad = rows.filter(row => !sdk.getValidator(row.schema)(row.value).valid)
            .map(row => `${row.name}: ${JSON.stringify(row.value)}`);
          process.stdout.write(JSON.stringify(bad));"#;
        let mut child = std::process::Command::new("node")
            .args(["-e", script])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("Node is required by tools/verify");
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            stdin
                .write_all(serde_json::to_string(&rows).unwrap().as_bytes())
                .unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rejected: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(rejected, json!([]));
    }

    #[test]
    fn advertised_path_and_basis_patterns_match_contract_cases() {
        // Exercise the catalog's published ECMAScript patterns, not a second Rust
        // approximation or only an equality check against a copied golden.
        let mut inputs = Vec::new();
        let paths = json!([
            "src/a:b.rs", // #22: a native path permits a colon.
            "src/a.rs",
            "src/",
            "src//a",
            "./a",
            "src/../a",
            "/a",
            "src/a\\b",
            "src/a\u{0000}b",
            "src\n/../a",
            "src\n/./a",
            "a\r/../b",
            "a\u{2028}/../b",
            "src/a\n/b.rs",
            "src/é\u{2028}/😀.rs",
            "src/.\n",
            "src/..\r",
            "src/a.rs/\n/../b", // Forbidden segment need not follow the first terminator.
            "src/a.rs\n"        // Newline in an ordinary filename is permitted.
        ]);
        let expected = json!([
            true, true, false, false, false, false, false, false, false, false, false, false,
            false, true, true, true, true, false, true
        ]);
        for tool in authored() {
            for side in ["inputSchema", "outputSchema"] {
                let defs = &tool[side]["$defs"];
                if let Some(pattern) = defs["Path"]["pattern"].as_str() {
                    inputs.push(json!({"pattern":pattern,"values":paths,"expected":expected,
                        "where":format!("{} {side} Path",tool["name"])}));
                }
                if let Some(pattern) =
                    defs["Basis"]["properties"]["indexGeneration"]["pattern"].as_str()
                {
                    inputs.push(json!({"pattern":pattern,"values":[
                        "00000000-0000-0000-0000-000000000000",
                        "123e4567-e89b-42d3-a456-426614174000",
                        "123E4567-e89b-42d3-a456-426614174000",
                        "123e4567-e89b-42d3-a456-42661417400g",
                        "123e4567-e89b-42d3-a456-426614174000\n"],
                        "expected":[false,true,false,false,false],
                        "where":format!("{} {side} Basis",tool["name"])}));
                }
            }
        }
        // Explore's and search's output paths; each tool's output basis, and search's and
        // show's input basis.
        assert_eq!(inputs.len(), 7);
        let script = r#"const rows=JSON.parse(process.argv[1]);
          process.stdout.write(JSON.stringify(rows.map(row=>row.values.map(value=>new RegExp(row.pattern).test(value)))));"#;
        let output = std::process::Command::new("node")
            .args(["-e", script, &serde_json::to_string(&inputs).unwrap()])
            .output()
            .expect("Node is required by tools/verify");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
        for (row, result) in inputs.iter().zip(actual.as_array().unwrap()) {
            assert_eq!(&row["expected"], result, "{}", row["where"]);
        }
    }

    /// #1455 shortened three patterns without changing what they accept: the nil-UUID check
    /// reads "only zeros and dashes", and the path patterns drop lookaheads their character
    /// classes already enforce. Each new pattern is run beside its predecessor, with and
    /// without the `u` flag, over valid and invalid values.
    #[test]
    fn slimmed_patterns_accept_exactly_what_their_predecessors_did() {
        let definitions = definitions();
        let basis = &definitions["Basis"]["properties"]["indexGeneration"]["pattern"];
        let path = &definitions["Path"]["pattern"];
        let dots = r"(?![\s\S]*(?:^|/)\.{1,2}(?:/|(?![\s\S])))";
        let uuids = json!([
            "00000000-0000-0000-0000-000000000000",
            "00000000-0000-0000-0000-000000000001",
            "10000000-0000-0000-0000-000000000000",
            "00000000-0000-0000-0000-00000000000",
            "000000000-000-0000-0000-000000000000",
            "000000000000-0000-0000-0000-00000000",
            "00000000-0000-0000-0000-000000000000\n",
            "00000000-0000-0000-0000-0000000000000",
            "123e4567-e89b-42d3-a456-426614174000",
            "123e4567-e89b-42d3-a456-426614174000\n",
            "123E4567-e89b-42d3-a456-426614174000",
            " 123e4567-e89b-42d3-a456-426614174000",
            "------------------------------------",
            "000000000000000000000000000000000000",
            ""
        ]);
        let paths = json!([
            "src/a.rs",
            "a",
            "a:b",
            "src/a:b.rs",
            "",
            "/",
            "/a",
            "a/",
            "a//b",
            ".",
            "..",
            "...",
            ".a",
            "a/.",
            "a/./b",
            "a/../b",
            "a/.../b",
            "a\\b",
            "\\a",
            "a\u{0000}b",
            "\u{0000}",
            "a\nb",
            "a\n/../b",
            "src/.\n",
            "é/😀.rs",
            "a\u{2028}/../b",
            "a/b\n"
        ]);
        let rows = json!([
            {"old": r"^(?!0{8}-0{4}-0{4}-0{4}-0{12}$)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}(?![\s\S])",
             "new": basis, "values": uuids},
            {"old": format!(
                r"^(?!/){dots}(?![\s\S]*[\\\u0000])[^/\\\u0000]+(?:/[^/\\\u0000]+)*(?![\s\S])"),
             "new": path, "values": paths}
        ]);
        for row in rows.as_array().unwrap() {
            assert_ne!(row["old"], row["new"]);
        }
        let script = r#"const rows=JSON.parse(process.argv[1]);
          process.stdout.write(JSON.stringify(rows.map(row=>['','u'].map(flags=>row.values.map(value=>
            [new RegExp(row.old,flags).test(value),new RegExp(row.new,flags).test(value)])))));"#;
        let output = std::process::Command::new("node")
            .args(["-e", script, &serde_json::to_string(&rows).unwrap()])
            .output()
            .expect("Node is required by tools/verify");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
        for (row, by_flags) in rows
            .as_array()
            .unwrap()
            .iter()
            .zip(actual.as_array().unwrap())
        {
            let mut seen = [false, false];
            for results in by_flags.as_array().unwrap() {
                for (value, pair) in row["values"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(results.as_array().unwrap())
                {
                    assert_eq!(pair[0], pair[1], "{} on {value}", row["new"]);
                    seen[usize::from(pair[0] == true)] = true;
                }
            }
            assert_eq!(
                seen,
                [true, true],
                "{} needs accepted and rejected values",
                row["new"]
            );
        }
    }
}
