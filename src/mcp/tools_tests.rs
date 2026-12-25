use super::*;
use crate::mcp::wire::{RESPONSE_BYTES, write_response};
use crate::store::topology::WorkspaceIdentity;
fn context() -> (tempfile::TempDir, OpenedWorkspace) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("selected");
    std::fs::create_dir(&root).unwrap();
    let opened =
        OpenedWorkspace::new(WorkspaceIdentity::discover(Some(&root), dir.path()).unwrap())
            .with_tool_set(crate::mcp::catalog::ToolSet::Classic);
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
        "trellis_metrics" => json!({"schemaVersion":1,"metric":"cognitive"}),
        "trellis_workspace_describe" => json!({"schemaVersion":1}),
        "trellis_find_symbols" | "trellis_search_symbols" => {
            json!({"schemaVersion":1,"query":"a"})
        }
        "trellis_references" | "trellis_rules_check" | "trellis_endpoints" => {
            json!({"schemaVersion":1})
        }
        "trellis_rules_explain" => json!({"schemaVersion":1,"rule":"rule-a",
            "target":{"sourceSetId":"app","language":"rust","path":"src/a.rs","sid":sid()}}),
        "trellis_declaration"
        | "trellis_outgoing_calls"
        | "trellis_incoming_calls"
        | "trellis_call_graph" => {
            json!({"schemaVersion":1,"symbolId":sid()})
        }
        "trellis_show" => json!({"schemaVersion":1,"view":"sequence","symbolId":sid()}),
        "trellis_rules_diff" => json!({"schemaVersion":1,"base":
            {"indexGeneration":"123e4567-e89b-42d3-a456-426614174000","indexRevision":1}}),
        "trellis_rules_for" => json!({"schemaVersion":1,"paths":["src/a.rs"]}),
        _ => json!({"schemaVersion":1,"path":"src/a.rs","startLine":1,"endLine":1}),
    }
}

#[test]
fn metrics_ranked_validation() {
    let name = "trellis_metrics";
    let source = format!("source-set:v1:path-{}", "a".repeat(64));
    for metric in ["cognitive", "cyclomatic", "loc", "parameters"] {
        assert_eq!(
            validate(name, Some(&json!({"schemaVersion":1,"metric":metric}))),
            Ok(())
        );
    }
    let directory = json!({"schemaVersion":1,"metric":"loc","scope":"directory","sourceSetId":source,"path":""});
    for path in ["", "src", ".hidden/lib"] {
        let mut args = directory.clone();
        args["path"] = json!(path);
        assert_eq!(validate(name, Some(&args)), Ok(()), "{args}");
    }
    for path in [
        "/src",
        "../src",
        "src/../lib",
        "src/",
        "src//lib",
        "a\\b",
        "a:b",
        "a\0b",
    ] {
        let mut args = directory.clone();
        args["path"] = json!(path);
        check(name, &args, "invalid_request");
        assert_eq!(
            super::check(name, Some(&args))
                .unwrap_err()
                .message
                .as_deref(),
            Some(field_message(name, "path"))
        );
    }
    for (field, bad) in [
        ("metric", json!("sloc")),
        ("scope", json!("file")),
        ("role", json!("any")),
        ("sourceSetId", json!("app")),
        ("path", json!("src")),
        ("app", json!("")),
        ("min", json!(-1)),
        ("min", json!(0.1)),
        ("min", json!(9007199254740992_u64)),
        ("offset", json!(-1)),
        ("limit", json!(1.5)),
        ("aggregate", json!("sum")),
    ] {
        let mut args = good(name);
        args[field] = bad;
        check(name, &args, "invalid_request");
    }
    for (field, _) in good(name).as_object().unwrap() {
        let mut args = good(name);
        args[field] = Value::Null;
        check(name, &args, "invalid_request");
    }
    for field in [
        "workspace",
        "expectedBasis",
        "scope",
        "app",
        "sourceSetId",
        "path",
        "role",
        "min",
        "limit",
        "offset",
    ] {
        let mut args = good(name);
        args[field] = Value::Null;
        check(name, &args, "invalid_request");
    }
    for limit in [0, 51, 9007199254740991_u64] {
        let mut args = good(name);
        args["limit"] = json!(limit);
        check(name, &args, "range_too_large");
    }
    for spelling in ["1.0", "1e0", "0", "9007199254740991"] {
        let mut args = good(name);
        args["min"] = serde_json::from_str(spelling).unwrap();
        args["offset"] = args["min"].clone();
        args["expectedBasis"] = pin();
        assert_eq!(validate(name, Some(&args)), Ok(()));
    }
    // The first page may be unpinned; every nonzero continuation needs a basis.
    for (offset, expected) in [
        (0, Ok(())),
        (1, Err("invalid_request")),
        (9007199254740991_u64, Err("invalid_request")),
    ] {
        let mut args = good(name);
        args["offset"] = json!(offset);
        assert_eq!(validate(name, Some(&args)), expected, "{args}");
        if offset != 0 {
            assert_eq!(
                super::check(name, Some(&args))
                    .unwrap_err()
                    .message
                    .as_deref(),
                Some(
                    "A nonzero `offset` needs `expectedBasis`: pass the first page's `evidenceBasis`."
                )
            );
        }
    }
    let mut app_directory = directory.clone();
    app_directory["app"] = json!("web");
    check(name, &app_directory, "invalid_request");
    for field in ["sourceSetId", "path"] {
        let mut missing = directory.clone();
        missing.as_object_mut().unwrap().remove(field);
        check(name, &missing, "invalid_request");
    }
    let mut args = good(name);
    args["app"] = json!("web/package.json");
    args["expectedBasis"] = pin();
    assert_eq!(validate(name, Some(&args)), Ok(()));
}
fn check(name: &str, v: &Value, code: &str) {
    assert_eq!(validate(name, Some(v)), Err(code), "{name} {v}");
}

#[test]
fn rules_explain_declaration_grouping_is_opt_in_and_closed() {
    let name = "trellis_rules_explain";
    let mut args = good(name);
    assert!(validate(name, Some(&args)).is_ok());
    args["groupBy"] = json!("declaration");
    assert!(validate(name, Some(&args)).is_ok());
    for invalid in [
        json!("file"),
        json!("directory"),
        json!("package"),
        json!(""),
        json!(null),
        json!(1),
    ] {
        args["groupBy"] = invalid;
        assert!(validate(name, Some(&args)).is_err(), "{args}");
    }
    let entry = super::super::architecture::entries()
        .into_iter()
        .find(|entry| entry["name"] == name)
        .unwrap();
    assert_eq!(
        entry["inputSchema"]["properties"]["groupBy"]["enum"],
        json!(["declaration"])
    );
    assert_eq!(
        entry["outputSchema"]["$defs"]["RuleInstance"]["properties"]["declarationGroups"],
        json!({"$ref":"#/$defs/DeclarationGroups"})
    );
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
    for name in TOOLS {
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
            if *field == "lookupKey" {
                bad.as_object_mut().unwrap().remove("symbolId");
                bad.as_object_mut().unwrap().remove("query");
            }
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
    use crate::graph_query::{MAX_CALLS, MAX_DEPTH, MAX_NODES};
    for (field, range) in [
        ("depth", format!("from 0 to {MAX_DEPTH}")),
        ("maxNodes", format!("from 1 to {MAX_NODES}")),
        ("maxCalls", format!("from 0 to {MAX_CALLS}")),
    ] {
        assert!(field_message("trellis_call_graph", field).ends_with(&range));
    }
    // An object field sent as a string (a stringifying client) says so.
    for (name, field) in [
        ("trellis_rules_explain", "target"),
        ("trellis_rules_explain", "destination"),
        ("trellis_rules_explain", "expectedBasis"),
        ("trellis_find_symbols", "expectedBasis"),
    ] {
        let mut stringified = good(name);
        let object = json!({"indexGeneration":"x"}).to_string();
        stringified[field] = json!(object);
        if field == "destination" {
            stringified["rule"] = json!("$layers");
        }
        let named = message(name, &stringified).unwrap();
        assert!(
            named.starts_with(&format!("`{field}` must be a JSON object (got a string)")),
            "{named}"
        );
    }
    // A numeric cap keeps its own code and generic message.
    let over = super::check(
        "trellis_rules_check",
        Some(&json!({"schemaVersion":1,"limit":51})),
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
    let name = "trellis_incoming_calls";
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
            "Invalid tool arguments: field \"includeTests\" is not in this tool's inputSchema; accepted: schemaVersion, symbolId, lookupKey, "
        ),
        "{text}"
    );
    assert!(text.contains("includeElsewhere"), "{text}");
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
/// #1376: `trellis_rules_for` takes 1 to 20 distinct file paths that are not globs, and no
/// pin or other field; a bad list names `paths`.
#[test]
fn rules_for_takes_one_to_twenty_distinct_file_paths() {
    let name = "trellis_rules_for";
    let args = |paths: Value| json!({"schemaVersion":1,"paths":paths});
    let twenty: Vec<String> = (0..20).map(|index| format!("src/{index}.rs")).collect();
    for paths in [
        json!(["src/a.rs"]),
        json!(twenty),
        json!(["src/new/file.py", "a:b.ts"]),
    ] {
        assert_eq!(
            validate(name, Some(&args(paths.clone()))),
            Ok(()),
            "{paths}"
        );
    }
    let mut many = twenty.clone();
    many.push("src/20.rs".into());
    for paths in [
        json!([]),
        json!(many),
        json!(["src/a.rs", "src/a.rs"]),
        json!(["src/*.rs"]),
        json!(["src/a?.rs"]),
        json!(["src/../a.rs"]),
        json!(["./a.rs"]),
        json!(["/a.rs"]),
        json!(["src//a.rs"]),
        json!(["src\\a.rs"]),
        json!([""]),
        json!(["a".repeat(4097)]),
        json!([7]),
        json!("src/a.rs"),
        Value::Null,
    ] {
        let rejected = super::check(name, Some(&args(paths.clone()))).unwrap_err();
        assert_eq!(rejected.code, "invalid_request", "{paths}");
        assert_eq!(
            rejected.message.as_deref(),
            Some(field_message(name, "paths")),
            "{paths}"
        );
    }
    let pinned = json!({"schemaVersion":1,"paths":["src/a.rs"],"expectedBasis":pin()});
    assert_eq!(
        super::check(name, Some(&pinned))
            .unwrap_err()
            .message
            .as_deref(),
        Some(
            "Invalid tool arguments: field \"expectedBasis\" is not in this tool's inputSchema; accepted: schemaVersion, workspace, paths"
        )
    );
}
#[test]
fn closed_application_objects_and_pins() {
    let n = "trellis_workspace_describe";
    assert_eq!(validate(n, Some(&good(n))), Ok(()));
    for v in [
        json!({}),
        json!({"schemaVersion":0}),
        json!({"schemaVersion":1,"other":true}),
        json!({"schemaVersion":1.1}),
        json!({"schemaVersion":null}),
    ] {
        check(n, &v, "invalid_request")
    }
    for n in TOOLS {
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
        // #1376: rules_for answers at the head and takes no pin.
        if n == "trellis_workspace_describe" || n == "trellis_rules_for" {
            continue;
        }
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
fn stable_lookup_selectors_are_exclusive_and_nonempty() {
    for name in [
        "trellis_find_symbols",
        "trellis_declaration",
        "trellis_outgoing_calls",
        "trellis_incoming_calls",
        "trellis_call_graph",
    ] {
        let other = if name == "trellis_find_symbols" {
            "query"
        } else {
            "symbolId"
        };
        let mut args = json!({"schemaVersion":1,"lookupKey":"src/store.rs::Store::read"});
        assert_eq!(validate(name, Some(&args)), Ok(()));
        // No new per-field cap: only the existing transport request bound applies.
        args["lookupKey"] = json!("x".repeat(9000));
        assert_eq!(validate(name, Some(&args)), Ok(()));
        for invalid in [json!(""), json!(null), json!(1), json!([])] {
            args["lookupKey"] = invalid;
            check(name, &args, "invalid_request");
        }
        args["lookupKey"] = json!("src/store.rs::Store::read");
        args[other] = good(name)[other].clone();
        check(name, &args, "invalid_request");
        check(name, &json!({"schemaVersion":1}), "invalid_request");
    }
    check(
        "trellis_search_symbols",
        &json!({"schemaVersion":1,"lookupKey":"src/a.rs::a"}),
        "invalid_request",
    );
}

#[test]
fn candidate_summaries_precede_operation_fields() {
    for name in [
        "trellis_declaration",
        "trellis_outgoing_calls",
        "trellis_incoming_calls",
        "trellis_call_graph",
    ] {
        let envelope = json!({"schemaVersion":1,"requestId":1,"data":{"lookupKey":"src/a.rs::a","candidates":[{},{}]},"truncated":false});
        let summary = result(name, envelope, true);
        assert_eq!(summary["isError"], false);
        assert_eq!(
            summary["content"][0]["text"],
            format!("{name}: 2 candidates; full result in structuredContent.")
        );
    }
}

#[test]
fn find_and_inspect_boundaries() {
    let n = "trellis_find_symbols";
    for q in ["", &"é".repeat(129), &"x".repeat(257)] {
        let mut v = good(n);
        v["query"] = json!(q);
        check(n, &v, "invalid_request");
    }
    for q in [&"x".repeat(256), &"é".repeat(128), "  a  "] {
        let mut v = good(n);
        v["query"] = json!(q);
        assert_eq!(validate(n, Some(&v)), Ok(()));
    }
    let mut v = good(n);
    v["query"] = json!(null);
    check(n, &v, "invalid_request");
    for name in [
        "trellis_find_symbols",
        "trellis_outgoing_calls",
        "trellis_incoming_calls",
    ] {
        let original = good(name);
        for (number, expected) in [
            (json!(0), Some("range_too_large")),
            (json!(1), None),
            (json!(50), None),
            (json!(51), Some("range_too_large")),
            (json!(null), Some("invalid_request")),
            (json!(1.5), Some("invalid_request")),
            (json!(-1), Some("invalid_request")),
            (json!(9007199254740992_u64), Some("invalid_request")),
            (json!("1"), Some("invalid_request")),
        ] {
            let mut v = original.clone();
            v["limit"] = number;
            assert_eq!(validate(name, Some(&v)).err(), expected, "{name} {v}");
        }
    }
    let n = "trellis_declaration";
    for (include_body, expected) in [
        (json!(true), Ok(())),
        (json!(false), Ok(())),
        (Value::Null, Err("invalid_request")),
        (json!("true"), Err("invalid_request")),
    ] {
        let mut args = good(n);
        args["includeBody"] = include_body;
        assert_eq!(validate(n, Some(&args)), expected);
    }
    for view in [
        "incoming_calls",
        "call_paths",
        "usages",
        "type_hierarchy",
        "implementations",
        "coverage",
        "other",
    ] {
        let mut v = good(n);
        v["view"] = json!(view);
        check(n, &v, "invalid_request");
    }
    let mut v = good(n);
    v["limit"] = json!(1);
    check(n, &v, "invalid_request");
    let mut v = good("trellis_outgoing_calls");
    v["view"] = json!("outgoing_calls");
    check("trellis_outgoing_calls", &v, "invalid_request");
    for wrong in [
        "sid:v1:ABCDEF0123456789abcdef0123456789",
        "sid:v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "sid:v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaag",
        "occ:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "occ:v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    ] {
        let mut v = good(n);
        v["symbolId"] = json!(wrong);
        check(n, &v, "invalid_request");
    }
}
#[test]
fn search_is_closed_and_bounds_decoded_utf8_bytes() {
    let name = "trellis_search_symbols";
    assert_eq!(super::super::search::DEFAULT_LIMIT, 10);
    for query in [
        "x".repeat(1024),
        "é".repeat(512),
        "  a  ".into(),
        "\n".into(),
    ] {
        assert_eq!(
            validate(name, Some(&json!({"schemaVersion":1,"query":query}))),
            Ok(())
        );
    }
    for query in [
        json!(""),
        json!("x".repeat(1025)),
        json!("é".repeat(513)),
        json!(null),
        json!(1),
    ] {
        check(
            name,
            &json!({"schemaVersion":1,"query":query}),
            "invalid_request",
        );
    }
    for field in [
        "filter", "filters", "backend", "score", "scores", "debug", "cursor", "index", "view",
    ] {
        let mut args = good(name);
        args[field] = json!(true);
        check(name, &args, "invalid_request");
    }
    for (limit, expected) in [
        (json!(1), Ok(())),
        (json!(50), Ok(())),
        (json!(0), Err("range_too_large")),
        (json!(51), Err("range_too_large")),
        (json!(-1), Err("invalid_request")),
        (json!(1.5), Err("invalid_request")),
        (json!(null), Err("invalid_request")),
        (json!("10"), Err("invalid_request")),
    ] {
        assert_eq!(
            validate(
                name,
                Some(&json!({"schemaVersion":1,"query":"q","limit":limit}))
            ),
            expected
        );
    }
}

#[test]
fn search_role_is_optional_closed_and_does_not_change_find() {
    let name = "trellis_search_symbols";
    assert_eq!(validate(name, Some(&good(name))), Ok(()));
    for role in ["any", "production", "test"] {
        let mut args = good(name);
        args["role"] = json!(role);
        assert_eq!(validate(name, Some(&args)), Ok(()));
        check("trellis_find_symbols", &args, "invalid_request");
    }
    for role in [
        json!(""),
        json!("Any"),
        json!("tests"),
        json!(" production"),
        json!("test "),
        json!(null),
        json!(true),
        json!(1),
        json!([]),
        json!({}),
    ] {
        let mut args = good(name);
        args["role"] = role;
        check(name, &args, "invalid_request");
    }
}

#[test]
fn source_path_hash_and_line_matrix() {
    let n = "trellis_read_source";
    for path in [
        "",
        "/a",
        "../a",
        "a/../b",
        "a/./b",
        "./a",
        "a//b",
        "a/",
        "a\\b",
        "a:b",
        "a\0b",
        &"x".repeat(4097),
    ] {
        let mut v = good(n);
        v["path"] = json!(path);
        check(n, &v, "invalid_request");
    }
    for path in [&"x".repeat(4096), ".hidden/file", "a/é"] {
        let mut v = good(n);
        v["path"] = json!(path);
        assert_eq!(validate(n, Some(&v)), Ok(()));
    }
    for hash in ["A".repeat(64), "z".repeat(64), "a".repeat(63)] {
        let mut v = good(n);
        v["expectedContentHash"] = json!(hash);
        check(n, &v, "invalid_request");
    }
    let mut v = good(n);
    v["expectedContentHash"] = json!("a".repeat(64));
    v["expectedBasis"] = pin();
    assert_eq!(validate(n, Some(&v)), Ok(()));
    for field in ["startLine", "endLine"] {
        for wrong in [
            json!(0),
            json!(-1),
            json!(null),
            json!(1.1),
            json!(9007199254740992_u64),
            json!("1"),
        ] {
            let mut v = good(n);
            v[field] = wrong;
            check(n, &v, "invalid_request");
        }
    }
    let mut v = good(n);
    v["endLine"] = json!(200);
    assert_eq!(validate(n, Some(&v)), Ok(()));
    v["endLine"] = json!(201);
    check(n, &v, "range_too_large");
    v["startLine"] = json!(202);
    check(n, &v, "invalid_request");
}
#[test]
fn exact_envelopes_identity_precedence_and_complete_wire_bound() {
    let (dir, workspace) = context();
    let max_ids = [
        json!("\u{0000}".repeat(42) + "aa"),
        json!(9007199254740991_i64),
        json!(-9007199254740991_i64),
    ];
    let describe_expected = json!({"schemaVersion":1,"requestId":7,"evidenceBasis":null,"data":{
        "workspaceLabel":"selected","indexState":"unavailable","progress":null,"watcherDegraded":false,"languages":[],"toolVersion":90,"schemaVersion":1,
        "searchIndex":{"backend":null,"unavailableReason":null},
        "apps":{"state":"unavailable","items":[],"noApp":null},
        "limits":{"requestBytes":16384,"responseBytes":65536,"sourceBytes":16384,"sourceLines":200,"defaultLimit":20,"callDefaultLimit":6,"maxLimit":50,"pageBytes":24576,"calleeTextBytes":1024,"hintWorkMs":1000,"deadlineMs":5000,"concurrency":8}},
        "warnings":[],"partial":true,"truncated":false,"truncationReason":null});
    assert_eq!(describe(&json!(7), workspace.label()), describe_expected);
    for modern in [false, true] {
        for id in &max_ids {
            for name in TOOLS {
                let good = good(name);
                let prepared = prepare(
                    name,
                    Some(&good),
                    id,
                    modern,
                    workspace.tool_set,
                    &workspace,
                );
                let result = &prepared.response;
                assert_eq!(result.get("resultType").is_some(), modern);
                assert_eq!(result["isError"], name != "trellis_workspace_describe");
                assert_eq!(
                    result["content"][0]["text"],
                    if name == "trellis_workspace_describe" {
                        format!("{name}: 1 workspace; full result in structuredContent.")
                    } else {
                        format!("{name} failed: index_not_ready: Index is not ready")
                    }
                );
                assert_eq!(result["structuredContent"]["requestId"], *id);
                if name != "trellis_workspace_describe" {
                    assert_eq!(
                        result["structuredContent"]["error"]["code"],
                        "index_not_ready"
                    );
                }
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
                    workspace.tool_set,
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
        "trellis_workspace_describe",
        Some(&good("trellis_workspace_describe")),
        &json!("pending"),
        true,
        workspace.tool_set,
        &workspace,
    );
    assert_eq!(unsent.response["isError"], false);
    let root = dir.path().join("selected");
    std::fs::rename(&root, dir.path().join("moved")).unwrap();
    final_check(&mut unsent, &workspace);
    assert_eq!(
        unsent.response["structuredContent"]["error"]["code"],
        "root_changed"
    );
    for name in TOOLS {
        let valid = good(name);
        let mut prepared = prepare(
            name,
            Some(&valid),
            &json!(2),
            true,
            workspace.tool_set,
            &workspace,
        );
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
            workspace.tool_set,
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
        OpenedWorkspace::new(WorkspaceIdentity::discover(Some(&root), temp.path()).unwrap())
            .with_tool_set(crate::mcp::catalog::ToolSet::Classic);
    let mut prepared = prepare(
        "trellis_workspace_describe",
        Some(&good("trellis_workspace_describe")),
        &json!(5),
        false,
        workspace.tool_set,
        &workspace,
    );
    assert_eq!(prepared.response["isError"], false);
    let marker = root.join(".git/trellis/workspace-id");
    std::fs::remove_file(&marker).unwrap();
    final_check(&mut prepared, &workspace);
    assert_eq!(
        prepared.response["structuredContent"],
        attributed(failure(&json!(5), "store_unavailable"), &workspace, false)
    );
    assert!(!marker.exists());
    let valid = prepare(
        "trellis_find_symbols",
        Some(&good("trellis_find_symbols")),
        &json!(6),
        true,
        workspace.tool_set,
        &workspace,
    );
    assert_eq!(
        valid.response["structuredContent"]["error"]["code"],
        "store_unavailable"
    );
    let invalid = prepare(
        "trellis_find_symbols",
        Some(&json!({"schemaVersion":1,"query":""})),
        &json!(7),
        true,
        workspace.tool_set,
        &workspace,
    );
    assert_eq!(
        invalid.response["structuredContent"]["error"]["code"],
        "invalid_request"
    );
}
#[test]
fn call_graph_bounds_are_exact_and_unclamped() {
    let name = "trellis_call_graph";
    for (field, valid, invalid) in [
        ("depth", vec![0, 2, 5], vec![json!(6), json!(-1)]),
        ("maxNodes", vec![1, 150], vec![json!(0), json!(151)]),
        ("maxCalls", vec![0, 500], vec![json!(501), json!(-1)]),
    ] {
        for n in valid {
            let mut v = good(name);
            v[field] = json!(n);
            assert_eq!(validate(name, Some(&v)), Ok(()), "{field} {n}");
        }
        for n in invalid.into_iter().chain([
            json!(null),
            json!(1.5),
            json!("2"),
            json!(9007199254740992_u64),
        ]) {
            let mut v = good(name);
            v[field] = n;
            check(name, &v, "invalid_request");
        }
    }
    for producer in [json!(""), json!(1), json!(true), json!([])] {
        let mut v = good(name);
        v["semanticProducerId"] = producer;
        check(name, &v, "invalid_request");
    }
    for producer in [json!(null), json!("p")] {
        let mut v = good(name);
        v["semanticProducerId"] = producer;
        assert_eq!(validate(name, Some(&v)), Ok(()));
    }
    for direction in [json!("callees"), json!("callers")] {
        let mut v = good(name);
        v["direction"] = direction;
        assert_eq!(validate(name, Some(&v)), Ok(()));
    }
    for direction in [json!(null), json!("incoming"), json!(true)] {
        let mut v = good(name);
        v["direction"] = direction;
        check(name, &v, "invalid_request");
    }
    for field in ["view", "limit", "revisionId", "sourceSetId"] {
        let mut v = good(name);
        v[field] = json!(1);
        check(name, &v, "invalid_request");
    }
    let mut v = good(name);
    v["workspace"] = json!("x".repeat(4097));
    check(name, &v, "invalid_request");
    for field in ["includeExternal", "includeTests"] {
        for flag in [false, true] {
            let mut v = good(name);
            v[field] = json!(flag);
            assert_eq!(validate(name, Some(&v)), Ok(()));
            let query = call_graph_query(&v);
            assert_eq!(
                if field == "includeExternal" {
                    query.include_external
                } else {
                    query.include_tests
                },
                flag
            );
        }
        for invalid in [json!(null), json!(0), json!("true"), json!([]), json!({})] {
            let mut v = good(name);
            v[field] = invalid;
            check(name, &v, "invalid_request");
        }
    }
    let defaults = call_graph_query(&good(name));
    assert!(!defaults.include_external && !defaults.include_tests);
    assert_eq!(
        (
            defaults.depth,
            defaults.max_nodes,
            defaults.max_calls,
            defaults.semantic_producer_id
        ),
        (2, 8, 10, None)
    );
    // #665: compact answers are smaller, so their default limits are larger.
    let mut v = good(name);
    v["compact"] = json!(true);
    let compact = call_graph_query(&v);
    assert_eq!((compact.max_nodes, compact.max_calls), (50, 60));
    v["maxNodes"] = json!(150);
    v["maxCalls"] = json!(500);
    let compact = call_graph_query(&v);
    assert_eq!((compact.max_nodes, compact.max_calls), (150, 500));
    let mut v = good(name);
    v["semanticProducerId"] = json!("p");
    v["depth"] = json!(0);
    v["maxNodes"] = json!(1);
    v["maxCalls"] = json!(0);
    let query = call_graph_query(&v);
    assert_eq!((query.depth, query.max_nodes, query.max_calls), (0, 1, 0));
    assert_eq!(query.semantic_producer_id.as_deref(), Some("p"));
    assert_eq!(query.root_syntax_id, sid());
}
#[test]
fn incoming_is_prepared_and_catalogued() {
    let name = "trellis_incoming_calls";
    assert!(TOOLS.contains(&name));
    let mut valid = json!({"schemaVersion":1,"symbolId":sid(),"limit":20,
        "expectedBasis":pin()});
    assert_eq!(validate(name, Some(&valid)), Ok(()));
    for field in ["view", "other"] {
        valid[field] = json!("invalid");
        check(name, &valid, "invalid_request");
        valid.as_object_mut().unwrap().remove(field);
    }
    for field in ["workspace", "expectedBasis", "limit"] {
        valid[field] = Value::Null;
        check(name, &valid, "invalid_request");
        valid.as_object_mut().unwrap().remove(field);
    }
    for limit_value in [json!(0), json!(51), json!(51_u64)] {
        valid["limit"] = limit_value;
        check(name, &valid, "range_too_large");
    }
    for limit_value in [json!(-1), json!(1.5), json!("1")] {
        valid["limit"] = limit_value;
        check(name, &valid, "invalid_request");
    }
    valid.as_object_mut().unwrap().remove("limit");
    valid["symbolId"] = json!("sid:v1:BAD");
    check(name, &valid, "invalid_request");
    valid["symbolId"] = json!("x".repeat(8193));
    check(name, &valid, "invalid_request");
    valid["symbolId"] = json!(sid());
    let (_dir, workspace) = context();
    let prepared = prepare(
        name,
        Some(&valid),
        &json!(1),
        true,
        workspace.tool_set,
        &workspace,
    );
    assert!(prepared.valid_arguments);
}
/// #467: the call tools take an optional explicit producer of 1..=512 bytes; anything
/// else, including an explicit null, is `invalid_request` before any read.
#[test]
fn call_tools_bound_the_explicit_semantic_producer() {
    for name in ["trellis_outgoing_calls", "trellis_incoming_calls"] {
        let mut valid = good(name);
        for producer in [json!("scip-typescript"), json!("p".repeat(512))] {
            valid["semanticProducerId"] = producer;
            assert_eq!(validate(name, Some(&valid)), Ok(()), "{name}");
        }
        for producer in [
            Value::Null,
            json!(""),
            json!("p".repeat(513)),
            json!("a\u{0}b"),
            json!(7),
            json!(["scip-typescript"]),
        ] {
            valid["semanticProducerId"] = producer;
            check(name, &valid, "invalid_request");
        }
    }
}
/// `compact` is an optional boolean on call, symbol and rules check/explain tools
/// (query and lookup-key find alike); unsupported tools still reject it.
#[test]
fn compact_is_a_closed_boolean_on_the_call_and_symbol_tools() {
    let lookup = json!({"schemaVersion":1,"lookupKey":"src/a.rs::a"});
    for (name, base) in [
        ("trellis_outgoing_calls", good("trellis_outgoing_calls")),
        ("trellis_incoming_calls", good("trellis_incoming_calls")),
        ("trellis_call_graph", good("trellis_call_graph")),
        ("trellis_find_symbols", good("trellis_find_symbols")),
        ("trellis_find_symbols", lookup),
        ("trellis_search_symbols", good("trellis_search_symbols")),
        ("trellis_rules_check", good("trellis_rules_check")),
        ("trellis_rules_explain", good("trellis_rules_explain")),
    ] {
        let mut valid = base;
        for compact in [json!(true), json!(false)] {
            valid["compact"] = compact;
            assert_eq!(validate(name, Some(&valid)), Ok(()), "{name}");
        }
        for compact in [Value::Null, json!(1), json!("true"), json!([true])] {
            valid["compact"] = compact;
            check(name, &valid, "invalid_request");
        }
    }
    for name in ["trellis_declaration", "trellis_read_source"] {
        let mut other = good(name);
        other["compact"] = json!(true);
        check(name, &other, "invalid_request");
    }
    // #665: outgoing calls also take a closed `includeExternal`; incoming does not.
    let name = "trellis_outgoing_calls";
    let mut valid = good(name);
    for include in [json!(true), json!(false)] {
        valid["includeExternal"] = include;
        assert_eq!(validate(name, Some(&valid)), Ok(()));
    }
    for include in [Value::Null, json!(1), json!("true")] {
        valid["includeExternal"] = include;
        check(name, &valid, "invalid_request");
    }
    let mut other = good("trellis_incoming_calls");
    other["includeExternal"] = json!(true);
    check("trellis_incoming_calls", &other, "invalid_request");
    // #1638: incoming calls take a closed `includeElsewhere`; outgoing calls do not.
    let name = "trellis_incoming_calls";
    let mut valid = good(name);
    for include in [json!(true), json!(false)] {
        valid["includeElsewhere"] = include;
        assert_eq!(validate(name, Some(&valid)), Ok(()));
    }
    for include in [Value::Null, json!(1), json!("true")] {
        valid["includeElsewhere"] = include;
        check(name, &valid, "invalid_request");
    }
    let mut other = good("trellis_outgoing_calls");
    other["includeElsewhere"] = json!(true);
    check("trellis_outgoing_calls", &other, "invalid_request");
}
#[test]
fn summary_uses_the_singular_for_one_item() {
    let success = |data: Value| json!({"schemaVersion":1,"requestId":1,"data":data,"truncated":false,"truncationReason":null});
    for (name, data, text) in [
        ("trellis_find_symbols", json!({"symbols":[{}]}), "1 symbol"),
        ("trellis_find_symbols", json!({"symbols":[]}), "0 symbols"),
        ("trellis_search_symbols", json!({"hits":[{}]}), "1 hit"),
        ("trellis_search_symbols", json!({"hits":[]}), "0 hits"),
        ("trellis_outgoing_calls", json!({"calls":[{}]}), "1 call"),
        ("trellis_incoming_calls", json!({"callers":[{}]}), "1 call"),
        ("trellis_incoming_calls", json!({"callers":[]}), "0 calls"),
        (
            "trellis_outgoing_calls",
            json!({"calls":[{},{}]}),
            "2 calls",
        ),
        (
            "trellis_read_source",
            json!({"startLine":4,"endLine":4}),
            "1 line",
        ),
        (
            "trellis_read_source",
            json!({"startLine":4,"endLine":5}),
            "2 lines",
        ),
        ("trellis_declaration", json!({}), "1 declaration"),
        ("trellis_workspace_describe", json!({}), "1 workspace"),
    ] {
        assert_eq!(
            result(name, success(data), true)["content"][0]["text"],
            format!("{name}: {text}; full result in structuredContent.")
        );
    }
}
#[test]
fn architecture_inputs_are_closed_and_prompt_is_private() {
    let identity = json!({"sourceSetId":"app","language":"rust","path":"src/a.rs","sid":sid()});
    for name in ["trellis_references", "trellis_rules_check"] {
        assert_eq!(
            validate(name, Some(&json!({"schemaVersion":1,"paths":["src/**"]}))),
            Ok(())
        );
        for paths in [
            json!(null),
            json!("src/**"),
            json!(["src/[ab].rs"]),
            json!(["src/**bad"]),
            json!(["../src"]),
            json!(["/src"]),
            json!([true]),
        ] {
            assert_eq!(
                validate(name, Some(&json!({"schemaVersion":1,"paths":paths}))),
                Err("invalid_request")
            );
        }
    }
    assert_eq!(
        validate(
            "trellis_references",
            Some(&json!({"schemaVersion":1,"limit":51}))
        ),
        Err("range_too_large")
    );
    // #448: every architecture tool pages with `offset` and bounds samples with `limit`.
    for name in ["trellis_references", "trellis_rules_check"] {
        assert_eq!(
            validate(
                name,
                Some(&json!({"schemaVersion":1,"limit":1,"offset":9007199254740991_u64}))
            ),
            Ok(())
        );
        assert_eq!(
            validate(name, Some(&json!({"schemaVersion":1,"limit":0}))),
            Err("range_too_large")
        );
        for offset in [json!(-1), json!(1.5), json!("1"), json!(null)] {
            assert_eq!(
                validate(name, Some(&json!({"schemaVersion":1,"offset":offset}))),
                Err("invalid_request")
            );
        }
    }
    // #725: check alone takes a nonempty, duplicate-free status filter.
    for status in [
        json!(["deviates"]),
        json!(["deviates", "unknown"]),
        json!(["conforms", "deviates", "unknown"]),
    ] {
        assert_eq!(
            validate(
                "trellis_rules_check",
                Some(&json!({"schemaVersion":1,"status":status}))
            ),
            Ok(())
        );
    }
    for status in [
        json!(null),
        json!("deviates"),
        json!([]),
        json!(["violates"]),
        json!(["deviates", "deviates"]),
        json!([1]),
    ] {
        assert_eq!(
            validate(
                "trellis_rules_check",
                Some(&json!({"schemaVersion":1,"status":status}))
            ),
            Err("invalid_request"),
            "{status}"
        );
    }
    for name in ["trellis_references", "trellis_rules_explain"] {
        let mut arguments = json!({"schemaVersion":1,"status":["deviates"]});
        if name == "trellis_rules_explain" {
            arguments["rule"] = json!("$layers");
            arguments["target"] = identity.clone();
        }
        assert_eq!(validate(name, Some(&arguments)), Err("invalid_request"));
    }
    assert_eq!(
        validate(
            "trellis_rules_explain",
            Some(
                &json!({"schemaVersion":1,"rule":"$layers","target":identity,"limit":50,"offset":2})
            )
        ),
        Ok(())
    );
    assert_eq!(
        validate(
            "trellis_rules_explain",
            Some(&json!({"schemaVersion":1,"rule":"$layers","target":identity,"limit":51}))
        ),
        Err("range_too_large")
    );
    assert_eq!(
        validate(
            "trellis_rules_explain",
            Some(&json!({"schemaVersion":1,"rule":"$layers","target":identity}))
        ),
        Ok(())
    );
    // #1266: any rule's instance may carry a destination.
    assert_eq!(
        validate(
            "trellis_rules_explain",
            Some(
                &json!({"schemaVersion":1,"rule":"named","target":identity,"destination":identity})
            )
        ),
        Ok(())
    );
    assert_eq!(
        validate(
            super::super::architecture::PROMPT_NAME,
            Some(&json!({"schemaVersion":1}))
        ),
        Err("invalid_request")
    );
}

/// #818: each view takes its own target fields and nothing else.
#[test]
fn show_arguments_are_closed_per_view() {
    let n = "trellis_show";
    let ok = |v: Value| assert_eq!(validate(n, Some(&v)), Ok(()), "{v}");
    for view in ["sequence", "class"] {
        ok(json!({"schemaVersion":1,"view":view,"symbolId":sid()}));
        ok(json!({"schemaVersion":1,"view":view,"lookupKey":"src/a.rs::A","expectedBasis":pin()}));
        for v in [
            json!({"schemaVersion":1,"view":view}),
            json!({"schemaVersion":1,"view":view,"symbolId":sid(),"lookupKey":"k"}),
            json!({"schemaVersion":1,"view":view,"symbolId":sid(),"line":1}),
            json!({"schemaVersion":1,"view":view,"symbolId":sid(),"path":"a.rs"}),
            json!({"schemaVersion":1,"view":view,"symbolId":"sid:v1:short"}),
            json!({"schemaVersion":1,"view":view,"lookupKey":""}),
        ] {
            check(n, &v, "invalid_request");
        }
    }
    ok(json!({"schemaVersion":1,"view":"source","path":"src/a.rs","line":1}));
    ok(json!({"schemaVersion":1,"view":"source","path":"src/a.rs","line":9007199254740991_u64}));
    for v in [
        json!({"schemaVersion":1,"view":"source","path":"src/a.rs"}),
        json!({"schemaVersion":1,"view":"source","line":3}),
        json!({"schemaVersion":1,"view":"source","path":"src/a.rs","line":0}),
        json!({"schemaVersion":1,"view":"source","path":"src/a.rs","line":1.5}),
        json!({"schemaVersion":1,"view":"source","path":"/abs.rs","line":1}),
        json!({"schemaVersion":1,"view":"source","path":"../a.rs","line":1}),
        json!({"schemaVersion":1,"view":"source","path":"a.rs","line":1,"symbolId":sid()}),
        json!({"schemaVersion":1,"view":"source","path":"a.rs","line":1,"lookupKey":"k"}),
        json!({"schemaVersion":1,"view":"architecture","symbolId":sid()}),
        json!({"schemaVersion":1,"view":null,"symbolId":sid()}),
    ] {
        check(n, &v, "invalid_request");
    }
    let envelope = json!({"schemaVersion":1,"requestId":1,"truncated":false,
        "data":{"outcome":"no_viewer","view":"class","generation":null,"message":"m"}});
    assert_eq!(
        result(n, envelope, false)["content"][0]["text"],
        "trellis_show: no_viewer class; full result in structuredContent."
    );
}

/// #1869: show takes an Explore target, and the older one keeps #818's fields.
#[test]
fn show_takes_an_explore_target_in_the_default_set() {
    use crate::mcp::catalog::ToolSet;
    let n = "trellis_show";
    let targets = |v: &Value| validate_in(n, Some(v), ToolSet::Default);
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
        assert_eq!(
            validate_in(n, Some(&v), ToolSet::Classic),
            Err("invalid_request"),
            "{v}"
        );
    }
    let targeted = |v: Value| {
        let rejected = check_in(n, Some(&v), ToolSet::Default).unwrap_err();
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
}

/// #780: describe's `coverageDocuments` is an optional closed object; its bounds are
/// typed, and a bad request never falls back to a plain describe.
#[test]
fn describe_coverage_documents_request_is_closed_and_bounded() {
    let n = "trellis_workspace_describe";
    let with = |request: Value| json!({"schemaVersion":1,"coverageDocuments":request});
    for request in [
        json!({}),
        json!({"language":"rust"}),
        json!({"language":"typescript","limit":50,"offset":9007199254740991_u64}),
        json!({"limit":1,"offset":0}),
    ] {
        assert_eq!(
            validate(n, Some(&with(request.clone()))),
            Ok(()),
            "{request}"
        );
    }
    for (request, code) in [
        (json!(null), "invalid_request"),
        (json!(true), "invalid_request"),
        (json!("rust"), "invalid_request"),
        (json!({"language":"go"}), "invalid_request"),
        (json!({"language":null}), "invalid_request"),
        (json!({"state":"failed"}), "invalid_request"),
        (json!({"limit":"5"}), "invalid_request"),
        (json!({"offset":-1}), "invalid_request"),
        (json!({"limit":0}), "range_too_large"),
        (json!({"limit":51}), "range_too_large"),
    ] {
        assert_eq!(
            validate(n, Some(&with(request.clone()))),
            Err(code),
            "{request}"
        );
    }
    assert!(
        super::check(n, Some(&with(json!({"language":"go"}))))
            .unwrap_err()
            .message
            .unwrap()
            .contains("coverageDocuments")
    );
}

/// #775: references `groupBy` is closed, and `depth` is bounded and only for
/// `directory`. Check takes neither.
#[test]
fn references_group_by_is_closed_and_depth_needs_directory() {
    let n = "trellis_references";
    let with = |extra: Value| {
        let mut arguments = json!({"schemaVersion":1});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        arguments
    };
    for ok in [
        json!({"groupBy":"file"}),
        json!({"groupBy":"directory"}),
        json!({"groupBy":"directory","depth":1}),
        json!({"groupBy":"directory","depth":32,"limit":50,"offset":3}),
        json!({"groupBy":"package","paths":["src/**"]}),
    ] {
        assert_eq!(validate(n, Some(&with(ok.clone()))), Ok(()), "{ok}");
    }
    for (bad, code) in [
        (json!({"groupBy":"module"}), "invalid_request"),
        (json!({"groupBy":null}), "invalid_request"),
        (json!({"groupBy":["directory"]}), "invalid_request"),
        (json!({"depth":2}), "invalid_request"),
        (json!({"groupBy":"file","depth":2}), "invalid_request"),
        (json!({"groupBy":"package","depth":2}), "invalid_request"),
        (
            json!({"groupBy":"directory","depth":"2"}),
            "invalid_request",
        ),
        (
            json!({"groupBy":"directory","depth":1.5}),
            "invalid_request",
        ),
        (json!({"groupBy":"directory","depth":0}), "range_too_large"),
        (json!({"groupBy":"directory","depth":33}), "range_too_large"),
    ] {
        assert_eq!(validate(n, Some(&with(bad.clone()))), Err(code), "{bad}");
    }
    assert_eq!(
        validate(
            "trellis_rules_check",
            Some(&json!({"schemaVersion":1,"groupBy":"directory"}))
        ),
        Err("invalid_request")
    );
}

/// #837: references `prefix` is a checkout-relative directory with every `groupBy`;
/// anything else is a typed `invalid_request` that names it. Check takes no prefix.
#[test]
fn references_prefix_is_a_relative_directory() {
    let n = "trellis_references";
    let with = |extra: Value| {
        let mut arguments = json!({"schemaVersion":1});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        arguments
    };
    let longest = "a/".repeat(2047) + "b";
    assert_eq!(longest.len(), 4095);
    for ok in [
        json!({"prefix":"src"}),
        json!({"prefix":"src/store/"}),
        json!({"prefix":"src/store","groupBy":"file"}),
        json!({"prefix":"src/","groupBy":"directory","depth":2}),
        json!({"prefix":"src/store","groupBy":"package","paths":["src/**"]}),
        json!({"prefix":"a b/$x.y"}),
        json!({"prefix":longest.clone() + "/"}),
    ] {
        assert_eq!(validate(n, Some(&with(ok.clone()))), Ok(()), "{ok}");
    }
    for bad in [
        json!(""),
        json!("/"),
        json!("/src"),
        json!("src//store"),
        json!("src/../etc"),
        json!(".."),
        json!("./src"),
        json!("."),
        json!("src\\store"),
        json!("c:/src"),
        json!("src\u{0}"),
        json!("src//"),
        json!(longest.clone() + "cc"),
        json!(null),
        json!(1),
        json!(["src"]),
    ] {
        let rejection = super::check(n, Some(&with(json!({"prefix":bad.clone()})))).unwrap_err();
        assert_eq!(rejection.code, "invalid_request", "{bad}");
        assert!(rejection.message.unwrap().contains("`prefix`"), "{bad}");
    }
    assert_eq!(
        validate(
            "trellis_rules_check",
            Some(&json!({"schemaVersion":1,"prefix":"src"}))
        ),
        Err("invalid_request")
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
/// #1744: the default set lists and accepts Explore, search and show, and none of the older
/// tools, each of which the relay still knows.
#[test]
fn the_default_set_lists_and_accepts_only_its_three_tools() {
    use super::super::catalog::{self, OutputSchemas, ToolSet};
    let default = ["trellis_explore", "trellis_search", "trellis_show"];
    for schemas in [OutputSchemas::Envelope, OutputSchemas::Full] {
        let names: Vec<_> = catalog::advertised(schemas, ToolSet::Default)
            .iter()
            .map(|entry| entry["name"].clone())
            .collect();
        assert_eq!(names, default);
    }
    let implemented: Vec<_> = SPECS
        .iter()
        .chain([&EXPLORE_SPEC, &TARGET_SEARCH_SPEC])
        .map(|spec| spec.name)
        .collect();
    assert!(implemented.iter().all(|name| catalog::known(name)));
    assert_eq!(implemented.len(), catalog::NAMES.len() + 2);
    for name in implemented {
        assert_eq!(
            ToolSet::Default.allows(name),
            default.contains(&name),
            "{name}"
        );
    }
}

/// #1584: Explore's entry is a small fraction of the older catalog. The advertised
/// entry (name, description, annotations, input schema and envelope) is at most 3 KiB, and
/// names the envelope the issue asks for with each section typed loosely.
#[test]
fn explore_entry_stays_within_its_budget() {
    use super::super::catalog::{self, OutputSchemas, ToolSet};
    let size = |value: &Value| serde_json::to_vec(value).unwrap().len();
    let advertised = catalog::advertised(OutputSchemas::Envelope, ToolSet::Default);
    let full = catalog::advertised(OutputSchemas::Full, ToolSet::Default);
    let classic = catalog::advertised(OutputSchemas::Envelope, ToolSet::Classic);
    eprintln!(
        "explore advertised {} full {} older catalog {}",
        size(&advertised[0]),
        size(&full[0]),
        size(&json!(classic))
    );
    assert!(size(&advertised[0]) <= 3072, "{}", size(&advertised[0]));
    // The full schema carries the shared Failure schema, as every full entry does, and
    // #1684's closed producer-reference DTOs: 12,288 bytes since #1684 (8,192 before).
    assert!(size(&full[0]) <= 12_288, "{}", size(&full[0]));
    assert!(size(&advertised[0]) * 10 <= size(&json!(classic)));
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

/// #1684 (supervisor ruling 2026-12-15): the full schema's last `oneOf` branch is still the
/// architecture tools' shared `Failure`, with its nested DTOs and every definition it uses
/// unchanged. Only the failure codes and #1639's lookup fields are Explore's own.
#[test]
fn explore_failure_branch_is_the_shared_failure() {
    let explore = crate::mcp::explore::entry();
    let schema = &explore["outputSchema"];
    let branches = schema["oneOf"].as_array().expect("success and failure");
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[1], json!({"$ref":"#/$defs/Failure"}));
    let rules_check = crate::mcp::architecture::entries()
        .into_iter()
        .find(|entry| entry["name"] == "trellis_rules_check")
        .unwrap();
    let shared = rules_check["outputSchema"]["$defs"].as_object().unwrap();
    for (name, definition) in crate::mcp::catalog::definition_closure(shared, ["Failure"]) {
        let ours = &schema["$defs"][&name];
        if name != "Failure" {
            assert_eq!(*ours, definition, "{name}");
            continue;
        }
        let (mut ours, mut theirs) = (ours.clone(), definition);
        let original_error = &theirs["properties"]["error"];
        let error = &mut ours["properties"]["error"];
        assert_eq!(
            error["then"]["properties"]["progress"],
            json!({"$ref":"#/$defs/BuildingProgress"})
        );
        assert_eq!(
            schema["$defs"]["BuildingProgress"],
            original_error["properties"]["progress"]
        );
        assert_eq!(error["then"]["properties"]["indexState"], false);
        // Every branch types `progress` or forbids it, so the property itself is open.
        assert_eq!(error["properties"]["progress"], json!({}));
        assert_eq!(
            error["else"]["then"]["properties"]["progress"],
            json!({"$ref":"#/$defs/StartupProgress"})
        );
        assert_eq!(error["else"]["if"], json!({"required":["indexState"]}));
        assert_eq!(
            error["else"]["then"]["properties"]["code"],
            json!({"const":"index_not_ready"})
        );
        assert_eq!(
            error["else"]["then"]["properties"]["retryable"],
            json!({"const":true})
        );
        assert_eq!(error["else"]["then"]["required"], json!(["progress"]));
        assert_eq!(error["else"]["else"], original_error["else"]);
        error["properties"]["progress"] = original_error["properties"]["progress"].clone();
        error["properties"]
            .as_object_mut()
            .unwrap()
            .remove("indexState");
        error["then"] = original_error["then"].clone();
        error["else"] = original_error["else"].clone();
        let own = [
            "code",
            "acceptedKinds",
            "attemptedKind",
            "candidates",
            "alternative",
            "tool",
        ];
        for failure in [&mut ours, &mut theirs] {
            let error = failure["properties"]["error"]["properties"]
                .as_object_mut()
                .unwrap();
            error.retain(|field, _| !own.contains(&field.as_str()));
        }
        assert_eq!(ours, theirs);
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
    for name in [crate::mcp::explore::NAME, "trellis_declaration"] {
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

/// #1744 §5: nothing the default set's tools publish or refuse with names a tool it lacks:
/// their catalog entries, each field's message, each code's message.
#[test]
fn default_texts_name_no_tool_the_set_lacks() {
    use super::super::catalog::{NAMES, OutputSchemas, ToolSet, advertised};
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
    let set = ToolSet::Default;
    {
        let clean = |text: &str| {
            for name in NAMES {
                assert!(set.allows(name) || !text.contains(name), "{name}: {text}");
            }
        };
        for schemas in [OutputSchemas::Envelope, OutputSchemas::Full] {
            for entry in advertised(schemas, set) {
                clean(&entry.to_string());
                let name = entry["name"].as_str().unwrap();
                let spec = spec_in(name, set).unwrap();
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
}

/// #1744: a rejected argument of a listed tool never points to a tool that was removed.
#[test]
fn messages_of_the_listed_tools_name_only_listed_tools() {
    use super::super::catalog::{self, ToolSet};
    let listed = catalog::advertised(catalog::OutputSchemas::Envelope, ToolSet::Default);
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
                    !word.starts_with("trellis_") || ToolSet::Default.allows(word),
                    "{name}.{field} names {word}"
                );
            }
        }
    }
}
