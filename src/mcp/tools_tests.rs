use super::*;
use crate::mcp::catalog::NAMES;
use crate::mcp::wire::{RESPONSE_BYTES, write_response};
use crate::store::topology::WorkspaceIdentity;
fn context() -> (tempfile::TempDir, OpenedWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("selected");
    std::fs::create_dir(&root).unwrap();
    let opened =
        OpenedWorkspace::new(WorkspaceIdentity::discover(Some(&root), dir.path()).unwrap());
    (dir, opened)
}
fn pin() -> Value {
    json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":9007199254740991_u64})
}
fn sid() -> String {
    format!("sid:v1:{}", "a".repeat(32))
}
fn good(name: &str) -> Value {
    match name {
        "trellis_search" => json!({"schemaVersion":1,"query":"a"}),
        _ => json!({"schemaVersion":1,"target":sid()}),
    }
}

fn check(name: &str, v: &Value, code: &str) {
    assert_eq!(validate(name, Some(v)), Err(code), "{name} {v}");
}

/// #769: every accepted field of every tool has its own static message, short enough
/// for the 512-byte summary, and a bad value of it names it. Graph bounds name the
/// constants they check. Other codes keep their generic message.
#[test]
fn invalid_fields_name_themselves_in_static_messages() {
    let message = |name: &str, v: &Value| {
        super::check(name, Some(v))
            .unwrap_err()
            .message
            .map(Cow::into_owned)
    };
    for name in NAMES {
        let (accepted, required) = fields(name);
        for field in accepted {
            let text = field_message(name, field);
            assert_ne!(text, UNKNOWN_FIELD, "{name} {field}");
            assert!(text.contains(&format!("`{field}`")), "{text}");
            let summary = format!("{name} failed: invalid_request: {text}");
            assert!(summary.len() <= 512);
            if *field == "schemaVersion" {
                continue;
            }
            // A value of the wrong type is rejected and names the field
            // (or the exclusive pair it belongs to).
            let mut bad = good(name);
            bad[*field] = json!({"wrong":"type"});
            let named = message(name, &bad).expect("invalid_request message");
            assert!(
                named.contains(&format!("`{field}`")),
                "{name} {field}: {named}"
            );
            if required.contains(field) {
                let mut missing = good(name);
                missing.as_object_mut().unwrap().remove(*field);
                assert_eq!(
                    message(name, &missing).as_deref(),
                    Some(text),
                    "{name} {field}"
                );
            }
        }
        // #1673: an unknown field is named, with the fields the tool accepts.
        let mut unknown = good(name);
        unknown["unexpected"] = json!(true);
        let text = message(name, &unknown).unwrap();
        assert_eq!(
            text,
            format!(
                "Invalid tool arguments: field \"unexpected\" is not in this tool's inputSchema; accepted: {}",
                accepted.join(", ")
            )
        );
        assert!(format!("{name} failed: invalid_request: {text}").len() <= 512);
        assert_eq!(
            message(name, &json!([])).as_deref(),
            Some("Tool arguments must be a JSON object")
        );
    }
    // An object field sent as a string (a stringifying client) says so.
    for name in NAMES {
        let mut stringified = good(name);
        stringified["expectedBasis"] = json!(json!({"indexGeneration":"x"}).to_string());
        let named = message(name, &stringified).unwrap();
        assert!(
            named.starts_with("`expectedBasis` must be a JSON object (got a string)"),
            "{named}"
        );
    }
    // A numeric cap keeps its own code and generic message.
    let over = super::check(
        "trellis_search",
        Some(&json!({"schemaVersion":1,"query":"a","limit":51})),
    );
    assert_eq!(
        over,
        Err(Rejection {
            code: "range_too_large",
            message: None
        })
    );
}
/// #1673: an unknown field's name is caller text, so it is quoted as JSON (no control
/// characters reach the message) and cut to 64 escaped bytes; the first unknown key in
/// key order is the one named.
#[test]
fn unknown_field_names_are_escaped_and_bounded() {
    let name = "trellis_search";
    let message = |args: Value| {
        super::check(name, Some(&args))
            .unwrap_err()
            .message
            .unwrap()
            .into_owned()
    };
    let mut args = good(name);
    args["includeTests"] = json!(true);
    args["zzz"] = json!(true);
    let text = message(args);
    assert!(
        text.starts_with(
            "Invalid tool arguments: field \"includeTests\" is not in this tool's inputSchema; accepted: schemaVersion, "
        ),
        "{text}"
    );
    assert!(text.contains("match"), "{text}");
    // The quoted name, between `field "` and `" is not`.
    let quoted = |field: String| {
        let mut args = good(name);
        args[field] = json!(1);
        let text = message(args);
        assert!(!text.chars().any(char::is_control), "{text}");
        let start = text.find("field \"").unwrap() + "field \"".len();
        let end = text.find("\" is not in").unwrap();
        text[start..end].to_owned()
    };
    // JSON escapes C0 controls; DEL and the C1 range, which it leaves literal, are escaped too.
    assert_eq!(
        quoted("a\u{0}\n\u{7f}\u{80}\u{85}\u{9f}\"\\".to_owned()),
        "a\\u0000\\n\\u007f\\u0080\\u0085\\u009f\\\"\\\\"
    );
    // At most 64 bytes, the cut marker included, cut between escaped characters.
    assert_eq!(quoted("a".repeat(64)), "a".repeat(64));
    assert_eq!(quoted("a".repeat(65)), "a".repeat(61) + "…");
    assert_eq!(quoted("\u{0}\n".repeat(100)), "\\u0000\\n".repeat(7) + "…");
    assert_eq!(quoted("é".repeat(40)), "é".repeat(30) + "…");
    assert_eq!(quoted("\u{85}".repeat(11)), "\\u0085".repeat(10) + "…");
    for field in [
        "a".repeat(65),
        "é".repeat(40),
        "\u{85}".repeat(11),
        "x\u{0}".repeat(40),
    ] {
        assert!(quoted(field.clone()).len() <= 64, "{field:?}");
    }
}
#[test]
fn closed_application_objects_and_pins() {
    for n in NAMES {
        assert_eq!(validate(n, None), Err("invalid_request"));
        for v in [json!(null), json!([]), json!(true), json!("x")] {
            assert_eq!(validate(n, Some(&v)), Err("invalid_request"));
        }
        let mut v = good(n);
        v["schemaVersion"] = json!(2);
        check(n, &v, "invalid_request");
        let mut v = good(n);
        v["unknown"] = json!(true);
        check(n, &v, "invalid_request");
        for wrong in [
            json!({"schemaVersion":0}),
            json!({"schemaVersion":1.1}),
            json!({"schemaVersion":null}),
        ] {
            let mut v = good(n);
            v["schemaVersion"] = wrong["schemaVersion"].clone();
            check(n, &v, "invalid_request");
        }
        // Without its selector a call names no answer.
        check(n, &json!({"schemaVersion":1}), "invalid_request");
        for wrong in [
            json!(null),
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000"}),
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1,"extra":0}),
            json!({"indexGeneration":"00000000-0000-0000-0000-000000000000","indexRevision":1}),
            json!({"indexGeneration":"123E4567-e89b-42d3-a456-426614174000","indexRevision":1}),
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":-1}),
            json!({"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":9007199254740992_u64}),
        ] {
            let mut v = good(n);
            v["expectedBasis"] = wrong;
            check(n, &v, "invalid_request");
        }
        let mut v = good(n);
        v["expectedBasis"] = pin();
        assert_eq!(validate(n, Some(&v)), Ok(()));
    }
}

#[test]
fn exact_envelopes_identity_precedence_and_complete_wire_bound() {
    let (dir, workspace) = context();
    let max_ids = [
        json!("\u{0000}".repeat(42) + "aa"),
        json!(9007199254740991_i64),
        json!(-9007199254740991_i64),
    ];
    for modern in [false, true] {
        for id in &max_ids {
            for name in NAMES {
                let good = good(name);
                let prepared = prepare(name, Some(&good), id, modern, &workspace);
                let result = &prepared.response;
                assert_eq!(result.get("resultType").is_some(), modern);
                assert_eq!(result["isError"], true);
                assert_eq!(
                    result["content"][0]["text"],
                    format!("{name} failed: index_not_ready: Index is not ready")
                );
                assert_eq!(result["structuredContent"]["requestId"], *id);
                assert_eq!(
                    result["structuredContent"]["error"]["code"],
                    "index_not_ready"
                );
                let mut response = Vec::new();
                write_response(
                    &mut response,
                    &json!({"jsonrpc":"2.0","id":id,"result":result}),
                )
                .unwrap();
                assert!(response.len() <= RESPONSE_BYTES);
                let invalid = prepare(
                    name,
                    Some(&json!({"schemaVersion":1,"unknown":0})),
                    id,
                    modern,
                    &workspace,
                );
                assert_eq!(
                    invalid.response["structuredContent"]["error"]["code"],
                    "invalid_request"
                );
                for code in [
                    "invalid_request",
                    "range_too_large",
                    "unsupported_encoding",
                    "revision_conflict",
                    "index_not_ready",
                    "not_found",
                    "too_many_requests",
                    "deadline_exceeded",
                    "rebuild_in_progress",
                    "root_changed",
                    "store_unavailable",
                ] {
                    let tool = super::result(name, super::failure(id, code), modern);
                    let failure = &tool["structuredContent"]["error"];
                    assert_eq!(
                        tool["content"][0]["text"],
                        format!(
                            "{name} failed: {}: {}",
                            failure["code"].as_str().unwrap(),
                            failure["message"].as_str().unwrap()
                        )
                    );
                    assert!(tool["content"][0]["text"].as_str().unwrap().len() <= 512);
                    let mut wire = Vec::new();
                    write_response(&mut wire, &json!({"jsonrpc":"2.0","id":id,"result":tool}))
                        .unwrap();
                    assert!(wire.len() <= RESPONSE_BYTES);
                    assert_eq!(
                        tool["structuredContent"]["error"]["currentBasis"],
                        Value::Null
                    );
                    assert_eq!(
                        tool["structuredContent"]["error"]["currentContentHash"],
                        Value::Null
                    );
                }
            }
        }
    }
    let mut unsent = prepare(
        "trellis_search",
        Some(&good("trellis_search")),
        &json!("pending"),
        true,
        &workspace,
    );
    assert_eq!(
        unsent.response["structuredContent"]["error"]["code"],
        "index_not_ready"
    );
    let root = dir.path().join("selected");
    std::fs::rename(&root, dir.path().join("moved")).unwrap();
    final_check(&mut unsent, &workspace);
    assert_eq!(
        unsent.response["structuredContent"]["error"]["code"],
        "root_changed"
    );
    for name in NAMES {
        let valid = good(name);
        let mut prepared = prepare(name, Some(&valid), &json!(2), true, &workspace);
        assert_eq!(
            prepared.response["structuredContent"]["error"]["code"],
            "root_changed"
        );
        final_check(&mut prepared, &workspace);
        assert_eq!(
            prepared.response["structuredContent"]["error"]["code"],
            "root_changed"
        );
        let mut invalid = prepare(
            name,
            Some(&json!({"schemaVersion":1,"unknown":0})),
            &json!(2),
            true,
            &workspace,
        );
        final_check(&mut invalid, &workspace);
        assert_eq!(
            invalid.response["structuredContent"]["error"]["code"],
            "invalid_request"
        );
    }
}
#[test]
fn marker_verification_error_is_sanitized_and_does_not_repair() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("git-selected");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    let workspace =
        OpenedWorkspace::new(WorkspaceIdentity::discover(Some(&root), temp.path()).unwrap());
    let mut prepared = prepare(
        "trellis_explore",
        Some(&good("trellis_explore")),
        &json!(5),
        false,
        &workspace,
    );
    assert_eq!(
        prepared.response["structuredContent"]["error"]["code"],
        "index_not_ready"
    );
    let marker = root.join(".git/trellis/workspace-id");
    std::fs::remove_file(&marker).unwrap();
    final_check(&mut prepared, &workspace);
    assert_eq!(
        prepared.response["structuredContent"],
        attributed(failure(&json!(5), "store_unavailable"), &workspace, false)
    );
    assert!(!marker.exists());
    let valid = prepare(
        "trellis_search",
        Some(&good("trellis_search")),
        &json!(6),
        true,
        &workspace,
    );
    assert_eq!(
        valid.response["structuredContent"]["error"]["code"],
        "store_unavailable"
    );
    let invalid = prepare(
        "trellis_search",
        Some(&json!({"schemaVersion":1,"query":""})),
        &json!(7),
        true,
        &workspace,
    );
    assert_eq!(
        invalid.response["structuredContent"]["error"]["code"],
        "invalid_request"
    );
}
#[test]
fn summary_uses_the_singular_for_one_item() {
    let success = |data: Value| json!({"schemaVersion":1,"requestId":1,"data":data,"truncated":false,"truncationReason":null});
    for (hits, text) in [
        (json!([{}]), "1 hit"),
        (json!([]), "0 hits"),
        (json!([{}, {}]), "2 hits"),
    ] {
        assert_eq!(
            result("trellis_search", success(json!({"hits":hits})), true)["content"][0]["text"],
            format!("trellis_search: {text}; full result in structuredContent.")
        );
    }
}

/// #1869: show takes an Explore target; each view takes its own fields (#818).
#[test]
fn show_takes_an_explore_target() {
    let n = "trellis_show";
    let targets = |v: &Value| validate(n, Some(v));
    let classic = json!({"schemaVersion":1,"view":"sequence","symbolId":sid()});
    assert_eq!(targets(&classic), Err("invalid_request"));
    for v in [
        json!({"schemaVersion":1,"target":"src/a.rs::A"}),
        json!({"schemaVersion":1,"target":sid(),"kind":"symbol","expectedBasis":pin()}),
        json!({"schemaVersion":1,"target":"src/a.rs::A","view":"sequence"}),
        json!({"schemaVersion":1,"target":"src/a.rs::A","kind":"symbol","view":"class"}),
        json!({"schemaVersion":1,"target":"src/a.rs","line":1}),
        json!({"schemaVersion":1,"target":"src/a.rs","kind":"file","view":"source","line":9}),
    ] {
        assert_eq!(targets(&v), Ok(()), "{v}");
    }
    let targeted = |v: Value| {
        let rejected = super::check(n, Some(&v)).unwrap_err();
        assert_eq!(rejected.code, "invalid_request", "{v}");
        rejected.message
    };
    let line = field_message(n, "line:target");
    for (v, message) in [
        (json!({"schemaVersion":1}), field_message(n, "target")),
        (
            json!({"schemaVersion":1,"target":""}),
            field_message(n, "target"),
        ),
        (
            json!({"schemaVersion":1,"target":"f","kind":"directory"}),
            field_message(n, "kind"),
        ),
        (
            json!({"schemaVersion":1,"target":"f","view":"calls"}),
            field_message(n, "view"),
        ),
        (
            json!({"schemaVersion":1,"target":"f","line":0}),
            field_message(n, "line"),
        ),
        (
            json!({"schemaVersion":1,"target":"src/a.rs","kind":"file"}),
            line,
        ),
        (
            json!({"schemaVersion":1,"target":"src/a.rs","view":"source"}),
            line,
        ),
        (
            json!({"schemaVersion":1,"target":"f","kind":"symbol","line":1}),
            line,
        ),
        (
            json!({"schemaVersion":1,"target":"f","view":"class","line":1}),
            line,
        ),
    ] {
        assert_eq!(targeted(v).as_deref(), Some(message));
    }
    let envelope = json!({"schemaVersion":1,"requestId":1,"truncated":false,
        "data":{"outcome":"no_viewer","view":"class","generation":null,"message":"m"}});
    assert_eq!(
        result(n, envelope, false)["content"][0]["text"],
        "trellis_show: no_viewer class; full result in structuredContent."
    );
}

/// The spec table is the catalog's tools, in catalog order.
#[test]
fn spec_table_names_are_the_catalog_names() {
    assert_eq!(SPECS.map(|spec| spec.name), crate::mcp::catalog::NAMES);
}

/// #1321: an Architecture tool's `bounded_work` names the bound it hit and the observed
/// value, as `input_bounds_exceeded` names its bound (#1119 follow-up).
#[test]
fn bounded_work_names_its_bound() {
    let bound = "architecture stored total: 2400000000 bytes, over the 2 GiB limit";
    let error = anyhow::anyhow!("bounded_work: {bound}");
    let named = format!("Architecture projection work bound exceeded: {bound}");
    let envelope = crate::mcp::architecture::failure(&json!(7), &error);
    assert_eq!(envelope["error"]["code"], "bounded_work");
    assert_eq!(envelope["error"]["message"], named);
    assert_eq!(envelope["error"]["retryable"], false);
    // Other codes keep their fixed messages.
    assert_eq!(
        failure_for(&json!(7), "store_unavailable", &error)["error"]["message"],
        "Store is unavailable"
    );
}
/// #1744: the catalog lists Explore, search and show, and a removed tool's name is unknown.
#[test]
fn the_catalog_lists_only_its_three_tools() {
    use super::super::catalog::{self, OutputSchemas};
    for schemas in [OutputSchemas::Envelope, OutputSchemas::Full] {
        let names: Vec<_> = catalog::advertised(schemas)
            .iter()
            .map(|entry| entry["name"].clone())
            .collect();
        assert_eq!(names, ["trellis_explore", "trellis_search", "trellis_show"]);
    }
    assert!(NAMES.iter().all(|name| catalog::known(name)));
    for removed in ["trellis_find_symbols", "trellis_rules_check"] {
        assert!(!catalog::known(removed), "{removed}");
    }
}

/// #1584: Explore's entry stays small. The advertised
/// entry (name, description, annotations, input schema and envelope) is at most 3 KiB, and
/// names the envelope the issue asks for with each section typed loosely.
#[test]
fn explore_entry_stays_within_its_budget() {
    use super::super::catalog::{self, OutputSchemas};
    let size = |value: &Value| serde_json::to_vec(value).unwrap().len();
    let advertised = catalog::advertised(OutputSchemas::Envelope);
    let full = catalog::advertised(OutputSchemas::Full);
    eprintln!(
        "explore advertised {} full {}",
        size(&advertised[0]),
        size(&full[0])
    );
    assert!(size(&advertised[0]) <= 3072, "{}", size(&advertised[0]));
    // The full schema carries the shared Failure schema, as every full entry does, and
    // #1684's closed producer-reference DTOs: 12,288 bytes since #1684 (8,192 before).
    assert!(size(&full[0]) <= 12_288, "{}", size(&full[0]));
    let output = &advertised[0]["outputSchema"];
    let text = output.to_string();
    assert!(!text.contains("$ref") && !text.contains("$defs"), "{text}");
    for field in ["schemaVersion", "catchingUp", "basis", "data", "error"] {
        assert!(output["properties"].get(field).is_some(), "{field}: {text}");
    }
    // #1672: the full schema says where a field that a compact row leaves out is read.
    let sections = "/outputSchema/oneOf/0/properties/data/properties/sections/description";
    let described = full[0].pointer(sections).and_then(Value::as_str);
    assert!(
        described
            .is_some_and(|text| text.contains("leave out a field equal to")
                && text.contains("meta.defaults")),
        "{described:?}"
    );
    // #1698: the advertised `data` names its top-level keys with coarse types.
    let object = json!({"type":"object"});
    let objects = json!({"type":"array","items":object});
    assert_eq!(
        output["properties"]["data"],
        json!({"type":"object","properties":{"resolved":{"type":["null","object"]},
            "candidates":objects,"sections":objects,"omitted":objects,"page":object}})
    );
}

#[test]
fn explore_metrics_1775_schema_and_validation() {
    let name = crate::mcp::explore::NAME;
    let base = json!({"schemaVersion":1,"target":".","kind":"workspace","aspects":["metrics"]});
    assert_eq!(validate(name, Some(&base)), Ok(()));
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        let mut args = base.clone();
        args["metric"] = json!(metric);
        assert_eq!(validate(name, Some(&args)), Ok(()));
    }
    for bad in [
        json!({"schemaVersion":1,"target":".","metric":"loc"}),
        json!({"schemaVersion":1,"target":".","metric":"loc","aspects":["declaration"]}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"metric":null}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"metric":"sloc"}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"offset":1}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"min":0}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"role":"all"}),
        json!({"schemaVersion":1,"target":".","aspects":["metrics"],"sourceSetId":"app"}),
    ] {
        check(name, &bad, "invalid_request");
    }
    let message = |args: Value| {
        let rejection = super::check(name, Some(&args)).unwrap_err();
        assert_eq!(rejection.code, "invalid_request");
        rejection.message.unwrap().into_owned()
    };
    let kinds = message(json!({"schemaVersion":1,"target":".","kind":"Workspace"}));
    for kind in crate::mcp::explore::KINDS {
        assert!(kinds.contains(kind), "{kind}: {kinds}");
    }
    let unpinned =
        message(json!({"schemaVersion":1,"target":".","aspects":["metrics"],"offset":20}));
    assert!(unpinned.contains("`expectedBasis`"), "{unpinned}");
    let authored = crate::mcp::explore::entry();
    assert_eq!(
        authored["inputSchema"]["properties"]["metric"],
        json!({"enum":["cognitive","cyclomatic","loc","parameters"],"default":"cognitive"})
    );
    // The budget trim only reuses the already identical integer definition. Expansion
    // preserves each bound, including the startup-progress exception and section pages.
    let output = crate::mcp::schema_form::expanded(&authored["outputSchema"]);
    let uint = json!({"type":"integer","minimum":0,"maximum":9007199254740991_u64});
    for field in ["offset", "total"] {
        assert_eq!(
            output["oneOf"][0]["properties"]["data"]["properties"]["page"]["properties"][field],
            uint
        );
    }
    let startup = crate::mcp::schema_form::expanded(&json!({
        "$defs":authored["outputSchema"]["$defs"],"$ref":"#/$defs/StartupProgress"}));
    assert_eq!(startup["type"], json!(["object", "null"]));
    assert_eq!(startup["properties"]["completed"], uint);
    assert_eq!(startup["properties"]["total"]["anyOf"][0], uint);
    assert_eq!(
        authored["inputSchema"]["properties"]["limit"],
        json!({"type":"integer","minimum":1,"maximum":50,"description":"At most 50."})
    );
}

/// #1783: `depth` needs explicit `structure`, and an endpoint instance needs its basis and
/// exactly a candidate's identity.
#[test]
fn explore_structure_and_endpoint_instance_validation() {
    let name = crate::mcp::explore::NAME;
    let with = |fields: Value| {
        let mut args = json!({"schemaVersion":1,"target":"src"});
        args.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        args
    };
    for depth in [1, 32] {
        for aspects in [json!(["structure"]), json!(["declaration", "structure"])] {
            assert_eq!(
                validate(name, Some(&with(json!({"aspects":aspects,"depth":depth})))),
                Ok(())
            );
        }
    }
    for bad in [
        json!({"depth":1}),
        json!({"depth":1,"aspects":["references"]}),
        json!({"depth":0,"aspects":["structure"]}),
        json!({"depth":33,"aspects":["structure"]}),
        json!({"depth":"1","aspects":["structure"]}),
        json!({"depth":null,"aspects":["structure"]}),
    ] {
        check(name, &with(bad), "invalid_request");
    }
    let basis = json!({"indexGeneration":"00000000-0000-4000-8000-000000000001","indexRevision":1});
    let hash = "0123456789abcdef".repeat(4);
    let rules = json!({"path":".trellis/rules.toml","source":"checkout-config",
        "contentHash":hash});
    let configured = json!({"ordinal":1,"configuration":rules});
    for instance in [&configured, &json!({"ordinal":0,"configuration":null})] {
        assert_eq!(
            validate(
                name,
                Some(&with(
                    json!({"kind":"endpoint","instance":instance,"expectedBasis":basis})
                ))
            ),
            Ok(())
        );
    }
    for bad in [
        json!({"kind":"endpoint","instance":configured}),
        json!({"kind":"endpoint","instance":{"ordinal":1},"expectedBasis":basis}),
        json!({"kind":"endpoint","instance":{"configuration":null},"expectedBasis":basis}),
        json!({"kind":"endpoint","instance":{"ordinal":-1,"configuration":null},
            "expectedBasis":basis}),
        json!({"kind":"endpoint","instance":{"ordinal":1,"configuration":{}},
            "expectedBasis":basis}),
        json!({"kind":"endpoint","instance":{"ordinal":1,"configuration":null,"x":1},
            "expectedBasis":basis}),
        json!({"kind":"file","instance":configured,"expectedBasis":basis}),
        json!({"instance":configured,"expectedBasis":basis}),
    ] {
        check(name, &with(bad), "invalid_request");
    }
    // The configuration is exactly the descriptor a candidate carries.
    for (field, value) in [
        ("contentHash", json!("")),
        ("contentHash", json!(hash.to_uppercase())),
        ("contentHash", json!(&hash[1..])),
        ("contentHash", Value::Null),
        ("path", json!("other/rules.toml")),
        ("source", json!("elsewhere")),
        ("extra", json!(1)),
    ] {
        let mut rules = rules.clone();
        rules[field] = value;
        check(
            name,
            &with(json!({"kind":"endpoint","expectedBasis":basis,
                "instance":{"ordinal":1,"configuration":rules}})),
            "invalid_request",
        );
    }
}

/// #1671: a client that surfaces only a failure's text (code mode drops
/// `structuredContent`) still gets the lookup candidates and alternative, in ranked
/// order and within the summary bound; `structuredContent` is unchanged.
#[test]
fn failure_text_carries_lookup_candidates_within_the_summary_bound() {
    let id = json!(1);
    let name = crate::mcp::explore::NAME;
    let text = |envelope: &Value| {
        let tool = result(name, envelope.clone(), true);
        assert_eq!(tool["structuredContent"], *envelope);
        assert_eq!(tool["isError"], true);
        let text = tool["content"][0]["text"].as_str().unwrap().to_owned();
        assert!(text.len() <= SUMMARY_BYTES, "{} bytes: {text}", text.len());
        text
    };

    let plain = failure(&id, "not_found");
    assert_eq!(text(&plain), format!("{name} failed: not_found: Not found"));
    let mut empty = plain.clone();
    empty["error"]["candidates"] = json!([]);
    assert_eq!(text(&empty), format!("{name} failed: not_found: Not found"));

    let candidates: Vec<Value> = (0..4)
        .map(|n| json!({"kind":"symbol","target":format!("sid:v1:{n:032x}")}))
        .chain([json!({"kind":"file","target":"src/lib.rs"})])
        .collect();
    let mut found = plain.clone();
    found["error"]["candidates"] = json!(candidates);
    let shown = candidates
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(
        text(&found),
        format!("{name} failed: not_found: Not found; candidates (kind, target): {shown}")
    );

    // Long selectors keep the ranked prefix that fits and count the rest.
    let long: Vec<Value> = (0..5)
        .map(|n| json!({"kind":"file","target":format!("src/{n}/{}.rs", "p".repeat(240))}))
        .collect();
    let mut crowded = plain.clone();
    crowded["error"]["candidates"] = json!(long);
    let crowded = text(&crowded);
    assert!(crowded.contains(&long[0].to_string()), "{crowded}");
    assert!(!crowded.contains(&long[1].to_string()), "{crowded}");
    assert!(
        crowded.ends_with(" (+4 more in structuredContent)"),
        "{crowded}"
    );
    // A valid 254-byte selector whose JSON escaping alone overflows the room is counted, not
    // cut.
    let quoted = format!("src/{}.rs", "\"".repeat(247));
    assert_eq!(quoted.len(), 254);
    for (count, notice) in [
        (1, "; 1 candidate omitted (see structuredContent)"),
        (2, "; 2 candidates omitted (see structuredContent)"),
    ] {
        let mut overflowing = plain.clone();
        overflowing["error"]["candidates"] =
            json!(vec![json!({"kind":"file","target":quoted}); count]);
        assert_eq!(
            text(&overflowing),
            format!("{name} failed: not_found: Not found{notice}")
        );
    }

    let mut unsupported = failure(&id, "unsupported_target");
    unsupported["error"]["message"] =
        json!("For an indexed directory, pass its path without the trailing slash");
    unsupported["error"]["alternative"] = json!({"kind":"directory","target":"src"});
    assert_eq!(
        text(&unsupported),
        format!(
            "{name} failed: unsupported_target: For an indexed directory, pass its path \
             without the trailing slash; alternative (kind, target): \
             {{\"kind\":\"directory\",\"target\":\"src\"}}"
        )
    );
}

/// #1702: labelled symbol candidates are copied whole into the failure text. Long labels
/// keep the 512-byte bound: the ranked prefix that fits is shown and the rest are counted,
/// and a label is never cut.
#[test]
fn failure_text_keeps_the_bound_with_long_candidate_labels() {
    let id = json!(1);
    let text = |name: &str, envelope: &Value| {
        let tool = result(name, envelope.clone(), true);
        assert_eq!(tool["structuredContent"], *envelope);
        let text = tool["content"][0]["text"].as_str().unwrap().to_owned();
        assert!(text.len() <= SUMMARY_BYTES, "{} bytes: {text}", text.len());
        text
    };
    let labelled = |n: usize, label: String| json!({"kind":"symbol","target":format!("sid:v1:{n:032x}"),"label":label});
    for name in [crate::mcp::explore::NAME, crate::mcp::show::NAME] {
        let short: Vec<Value> = (0..2)
            .map(|n| labelled(n, format!("src/x.rs::Type::method_{n}")))
            .collect();
        let mut found = failure(&id, "not_found");
        found["error"]["candidates"] = json!(short);
        assert_eq!(
            text(name, &found),
            format!(
                "{name} failed: not_found: Not found; candidates (kind, target): {}, {}",
                short[0], short[1]
            )
        );

        let long: Vec<Value> = (0..5)
            .map(|n| labelled(n, format!("src/{}.rs::Owner::item_{n}", "m".repeat(80))))
            .collect();
        let mut crowded = failure(&id, "not_found");
        crowded["error"]["candidates"] = json!(long);
        let crowded = text(name, &crowded);
        assert!(crowded.contains(&long[0].to_string()), "{crowded}");
        assert!(crowded.contains(&long[1].to_string()), "{crowded}");
        assert!(!crowded.contains("item_2"), "{crowded}");
        assert!(
            crowded.ends_with(" (+3 more in structuredContent)"),
            "{crowded}"
        );

        let huge = vec![labelled(0, format!("src/{}.rs::f", "h".repeat(480)))];
        let mut overflowing = failure(&id, "not_found");
        overflowing["error"]["candidates"] = json!(huge);
        assert_eq!(
            text(name, &overflowing),
            format!(
                "{name} failed: not_found: Not found; 1 candidate omitted (see structuredContent)"
            )
        );
    }
}

/// #1744 §5: nothing the tools publish or refuse with names a tool that doesn't exist: their
/// catalog entries, each field's message, each code's message.
#[test]
fn texts_name_no_unknown_tool() {
    use super::super::catalog::{OutputSchemas, advertised};
    fn codes(value: &Value, found: &mut Vec<String>) {
        if let Some(listed) = value["properties"]["code"]["enum"].as_array() {
            found.extend(listed.iter().map(|code| code.as_str().unwrap().to_owned()));
        }
        match value {
            Value::Object(fields) => fields.values().for_each(|field| codes(field, found)),
            Value::Array(items) => items.iter().for_each(|item| codes(item, found)),
            _ => {}
        }
    }
    let clean = |text: &str| {
        for word in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            assert!(
                !word.starts_with("trellis_")
                    || NAMES.contains(&word)
                    || word == super::super::architecture::PROMPT_NAME,
                "{word}: {text}"
            );
        }
    };
    for schemas in [OutputSchemas::Envelope, OutputSchemas::Full] {
        for entry in advertised(schemas) {
            clean(&entry.to_string());
            let name = entry["name"].as_str().unwrap();
            let spec = super::spec(name).unwrap();
            for field in spec.fields {
                let text = field_message(name, field);
                assert_ne!(text, UNKNOWN_FIELD, "{name} {field}");
                assert!(text.contains(&format!("`{field}`")), "{text}");
                assert!(format!("{name} failed: invalid_request: {text}").len() <= 512);
                clean(text);
            }
            for field in [
                "arguments",
                "expectedBasis:string",
                "query:name",
                "role:name",
                "line:target",
            ] {
                clean(field_message(name, field));
            }
            clean(&unknown_field("unexpected", spec.fields));
            let mut failures = Vec::new();
            codes(&entry["outputSchema"], &mut failures);
            assert!(schemas == OutputSchemas::Envelope || !failures.is_empty());
            failures.iter().for_each(|code| clean(details(code).0));
        }
    }
}

/// #1744: a rejected argument of a listed tool never points to a tool that was removed.
#[test]
fn messages_of_the_listed_tools_name_only_listed_tools() {
    use super::super::catalog;
    let listed = catalog::advertised(catalog::OutputSchemas::Envelope);
    for entry in &listed {
        let name = entry["name"].as_str().unwrap();
        for field in entry["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
        {
            for word in field_message(name, field).split(|c: char| c != '_' && !c.is_alphanumeric())
            {
                assert!(
                    !word.starts_with("trellis_") || catalog::known(word),
                    "{name}.{field} names {word}"
                );
            }
        }
    }
}

/// #2143, #2183: only a question without `paths` about callers, or about what a folder references,
/// is told to narrow by them.
#[test]
fn a_late_answer_names_paths_only_where_they_narrow() {
    use super::super::explore::{NAME, narrower};
    let (callers, folder) = (
        Some("For callers"),
        Some("For `references` of a large folder"),
    );
    for (tool, args, hint) in [
        (NAME, json!({"aspects":["callers"]}), callers),
        (
            NAME,
            json!({"kind":"symbol","aspects":["callees","callers"],"paths":[]}),
            callers,
        ),
        (NAME, json!({"kind":"symbol"}), callers),
        (NAME, json!({}), callers),
        (NAME, json!({"kind":"file"}), None),
        (
            NAME,
            json!({"kind":"file","aspects":["structure","callers"]}),
            None,
        ),
        (
            NAME,
            json!({"kind":"endpoint","aspects":["callers"]}),
            callers,
        ),
        (NAME, json!({"kind":"endpoint"}), None),
        (NAME, json!({"aspects":["callees"]}), None),
        (
            NAME,
            json!({"kind":"symbol","aspects":["references"]}),
            callers,
        ),
        (NAME, json!({"kind":"file","aspects":["references"]}), None),
        (
            NAME,
            json!({"aspects":["callers"],"paths":["src/**"]}),
            None,
        ),
        (NAME, json!({"aspects":["references"]}), folder),
        (
            NAME,
            json!({"kind":"directory","aspects":["references"]}),
            folder,
        ),
        (NAME, json!({"kind":"directory"}), folder),
        (NAME, json!({"kind":"directory","aspects":["rules"]}), None),
        (NAME, json!({"kind":"directory","paths":["src/**"]}), None),
        (NAME, json!({"kind":"app","aspects":["references"]}), None),
        ("trellis_search", json!({"query":"callers"}), None),
    ] {
        let said = narrower(tool, Some(&args));
        assert_eq!(said.is_some(), hint.is_some(), "{tool} {args}");
        assert!(
            said.is_none_or(|said| said.starts_with(hint.unwrap())),
            "{tool} {args}"
        );
    }
    assert!(narrower(NAME, None).is_none());
}
