use super::*;
use crate::apps::Outcome;
use crate::indexer::{IndexOptions, index_workspace_bundle};
use crate::store::{SelectedIntegrity, Store};
use rusqlite::Connection;
use std::{fs, sync::atomic::AtomicBool};

fn write(root: &std::path::Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn declaration_grouping_uses_complete_indexed_evidence_and_preserves_default() {
    use serde_json::json;
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "src/lib.rs",
        "pub mod store; pub mod db; pub mod other;\n",
    );
    write(
        root.path(),
        "src/db.rs",
        "pub struct Row; pub fn query() {}\n",
    );
    write(root.path(), "src/other.rs", "pub fn query() {}\n");
    let source = format!(
        "use crate::db::Row;\nstruct Store;\nimpl Store {{\nfn busy() {{\n{}crate::other::query();\n}}\nfn idle() {{ crate::db::query(); }}\n}}\n\
         struct Other;\nimpl Other {{\nfn idle() {{ crate::db::query(); }}\n}}\n\
         fn outer() {{\ncrate::db::query();\nfn inner() {{ crate::db::query(); crate::db::query(); }}\n\
         let _: crate::db::Row;\nlet _f = crate::db::query;\n}}\n",
        "crate::db::query();\n".repeat(65)
    );
    write(root.path(), "src/store.rs", &source);
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[layers.store]\norder=2\npaths=['src/store.rs']\n[layers.db]\norder=1\npaths=['src/db.rs']\n[layers.other]\norder=0\npaths=['src/other.rs']\n",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    for destination in ["src/db.rs", "src/other.rs"] {
        let instance = checked["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["rule"] == "$layers"
                    && row["target"]["path"] == "src/store.rs"
                    && row["destination"]["path"] == destination
            })
            .unwrap();
        let arguments = json!({"rule":"$layers","target":instance["target"],
            "destination":instance["destination"]});
        let default = response
            .architecture_response("explain", &arguments, &mut || Ok(()))
            .unwrap();
        let mut grouped_args = arguments.clone();
        grouped_args["groupBy"] = json!("declaration");
        let mut grouped = response
            .architecture_response("explain", &grouped_args, &mut || Ok(()))
            .unwrap();
        let row = &grouped["instances"][0];
        let summary = &row["declarationGroups"];
        let groups = summary["groups"].as_array().unwrap();
        assert_eq!(summary["referenceCount"], row["referenceCount"]);
        assert_eq!(summary["omittedGroups"], 0);
        assert_eq!(summary["omittedReferences"], 0);
        assert!(groups.iter().all(|g| g["destination"] == row["destination"]
            && g["destinationLayer"] == row["destinationLayer"]));
        if destination == "src/db.rs" {
            assert_eq!(row["referenceCount"], 73, "{row}");
            assert_eq!(
                row["kindCounts"],
                json!({"call":70,"type":0,"import":1,"reference":2})
            );
            assert_eq!(summary["totalGroups"], 6, "{groups:?}");
            let named = |name: &str| {
                groups
                    .iter()
                    .filter(|g| g["declaration"]["name"] == name)
                    .collect::<Vec<_>>()
            };
            assert_eq!(named("busy")[0]["referenceCount"], 65);
            assert_eq!(named("inner")[0]["referenceCount"], 2);
            assert_eq!(named("outer")[0]["referenceCount"], 3);
            let idle = named("idle");
            assert_eq!(idle.len(), 2);
            assert_eq!(idle[0]["referenceCount"], 1);
            assert_eq!(idle[1]["referenceCount"], 1);
            assert_ne!(
                idle[0]["declaration"]["syntaxId"],
                idle[1]["declaration"]["syntaxId"]
            );
            assert_ne!(
                idle[0]["declaration"]["stableLookupKey"],
                idle[1]["declaration"]["stableLookupKey"]
            );
            assert_ne!(
                idle[0]["declaration"]["lines"],
                idle[1]["declaration"]["lines"]
            );
            let file = groups.iter().find(|g| g["attribution"] == "file").unwrap();
            assert_eq!(file["referenceCount"], 1);
            assert_eq!(file["kindCounts"]["import"], 1);
            let busy = &named("busy")[0]["declaration"];
            assert_eq!(busy["lines"], json!({"start":4,"end":71}));
            assert!(busy["qualifiedName"].as_str().unwrap().contains("busy"));
            assert_eq!(busy["document"]["path"], "src/store.rs");
        } else {
            assert_eq!(summary["totalGroups"], 1);
            assert_eq!(groups[0]["declaration"]["name"], "busy");
            assert_eq!(groups[0]["referenceCount"], 1);
        }
        let mut sampled = grouped.clone();
        crate::mcp::architecture::sample_evidence(&mut sampled, 1);
        validate_declaration_group_schema(&sampled["instances"][0]);
        // Grouping is additional evidence only. The original public sample, verdicts,
        // counts and selection are byte-for-byte unchanged after standard sampling.
        grouped.as_object_mut().unwrap().remove("groupBy");
        grouped.as_object_mut().unwrap().remove("page");
        grouped["instances"][0]
            .as_object_mut()
            .unwrap()
            .remove("declarationGroups");
        let mut default = default;
        crate::mcp::architecture::sample_evidence(&mut grouped, 1);
        crate::mcp::architecture::sample_evidence(&mut default, 1);
        assert_eq!(grouped, default);
        let repeated = response
            .architecture_response("explain", &arguments, &mut || Ok(()))
            .unwrap();
        assert!(repeated.get("groupBy").is_none());
        assert!(repeated["instances"][0].get("declarationGroups").is_none());
    }
}

#[test]
fn grouped_explain_attributes_test_path_import_to_its_mod_declaration() {
    use serde_json::json;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let source = "crates/app/src/lib.rs";
    let destination = "spike/helpers.rs";
    let attribute = r#"#[path = "../../../spike/helpers.rs"]"#;
    write(
        root.path(),
        "Cargo.toml",
        "[workspace]\nmembers=['crates/app']\n",
    );
    write(
        root.path(),
        "crates/app/Cargo.toml",
        "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n",
    );
    write(
        root.path(),
        source,
        &format!("{attribute}\n#[cfg(test)]\nmod helpers;\n"),
    );
    write(root.path(), destination, "pub fn helper() {}\n");
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[layers.core]\norder=1\npaths=['crates/**']\n\
         [layers.spike]\nproduction=false\norder=0\npaths=['spike/**']\n",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    let row = checked["testOnly"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$non_production"
                && row["target"]["path"] == source
                && row["destination"]["path"] == destination
        })
        .expect("the path import must retain the test role of its mod item");
    let grouped = response
        .architecture_response(
            "explain",
            &json!({"rule":row["rule"], "target":row["target"],
                "destination":row["destination"], "groupBy":"declaration"}),
            &mut || Ok(()),
        )
        .unwrap();
    let row = &grouped["testOnly"][0];
    // The published range and lines stay the attribute's.
    let evidence = &row["evidence"][0];
    assert_eq!(evidence["range"], json!({"start":0,"end":attribute.len()}));
    assert_eq!(evidence["lines"], json!({"start":1,"end":1}));
    let groups = &row["declarationGroups"];
    assert_eq!(groups["totalGroups"], 1);
    assert_eq!(groups["referenceCount"], 1);
    let group = &groups["groups"][0];
    // #1703: the group is the `mod` declaration, the evidence's public owner.
    assert_eq!(group["attribution"], "declaration");
    let mod_start = attribute.len() + "\n#[cfg(test)]\n".len();
    assert_eq!(
        group["declaration"]["range"],
        json!({"start":mod_start,"end":mod_start + "mod helpers;".len()})
    );
    assert_eq!(group["declaration"]["name"], "helpers");
    assert_eq!(
        group["declaration"]["syntaxId"],
        evidence["owner"]["syntaxId"]
    );
    assert_eq!(group["document"]["path"], source);
    assert_eq!(
        group["kindCounts"],
        json!({"call":0,"type":0,"import":1,"reference":0})
    );
}

#[test]
fn grouped_explain_large_file_fits_the_request_deadline() {
    use serde_json::json;
    use std::time::Instant;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let source_path = "src/store.rs";
    let destination_path = "src/db.rs";
    const OWNERS: usize = 128;
    const TEST_OWNERS: usize = 8;
    const REFERENCES: usize = 80;
    let body = "    // Keep this query at the storage boundary for the current operation.\n    crate::db::query();\n"
        .repeat(REFERENCES);
    let source: String = (0..OWNERS)
        .map(|i| {
            let attribute = if i >= OWNERS - TEST_OWNERS {
                "#[test]\n"
            } else {
                ""
            };
            format!("{attribute}fn owner_{i}() {{\n{body}}}\n")
        })
        .collect();
    // Comparable to this repository's src/store.rs, with references past both sample bounds.
    assert!(source.len() >= 900_000);
    write(root.path(), source_path, &source);
    write(root.path(), destination_path, "pub fn query() {}");
    write(root.path(), "src/lib.rs", "pub mod store;\npub mod db;\n");
    let rules = "version=1\n[layers.store]\norder=2\npaths=['src/store.rs']\n\
        [layers.db]\norder=1\npaths=['src/db.rs']\n";
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let config = crate::rules::parse(rules).unwrap();
    // The owner builds before the call; the deadline is for answering on its published core.
    let core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    let parsed = EvidenceResponse::architecture_arguments("check", &json!({})).unwrap();
    let checked = response
        .architecture_response_at(
            "check",
            &json!({}),
            &parsed,
            Some(&config),
            &core,
            &mut || Ok(()),
        )
        .unwrap();
    let row = checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["target"]["path"] == source_path && row["destination"]["path"] == destination_path
        })
        .unwrap();
    let mut arguments = json!({"rule":"$layers","target":row["target"],
        "destination":row["destination"],"expectedBasis":pin,"limit":2});
    let explain = |arguments: &serde_json::Value| {
        let parsed = EvidenceResponse::architecture_arguments("explain", arguments).unwrap();
        let deadline = Instant::now() + crate::mcp::CALL_DEADLINE;
        let mut check = || {
            ensure!(
                Instant::now() < deadline,
                "deadline_exceeded: architecture projection"
            );
            Ok(())
        };
        let mut answer = response
            .architecture_response_at(
                "explain",
                arguments,
                &parsed,
                Some(&config),
                &core,
                &mut check,
            )
            .unwrap();
        crate::mcp::architecture::sample_evidence(&mut answer, 2);
        check().unwrap();
        answer
    };
    let default = explain(&arguments);
    arguments["groupBy"] = json!("declaration");
    let mut grouped = explain(&arguments);
    for (field, first, count) in [
        ("instances", 0, OWNERS - TEST_OWNERS),
        ("testOnly", OWNERS - TEST_OWNERS, TEST_OWNERS),
    ] {
        let row = grouped[field][0].as_object_mut().unwrap();
        let summary = row.remove("declarationGroups").unwrap();
        assert_eq!(summary["totalGroups"], count);
        assert_eq!(
            summary["referenceCount"],
            default[field][0]["referenceCount"]
        );
        assert_eq!(summary["referenceCount"], count * REFERENCES);
        assert_eq!(summary["omittedReferences"], (count - 2) * REFERENCES);
        let groups = summary["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        for (i, group) in groups.iter().enumerate() {
            let name = format!("owner_{}", first + i);
            assert_eq!(group["declaration"]["name"], name);
            assert_eq!(
                group["declaration"]["stableLookupKey"],
                format!("{source_path}::{name}")
            );
            assert_eq!(group["referenceCount"], REFERENCES);
            assert_eq!(
                group["kindCounts"],
                json!({"call":REFERENCES,"type":0,"import":0,"reference":0})
            );
        }
    }
    grouped.as_object_mut().unwrap().remove("groupBy");
    grouped.as_object_mut().unwrap().remove("page");
    assert_eq!(grouped, default);
}

#[test]
fn declaration_grouping_skips_local_and_field_initializers() {
    use serde_json::json;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "src/db.ts", "export function query() {}\n");
    write(
        root.path(),
        "src/store.ts",
        "export class Store {\n\
           field = import('./db');\n\
           read() { const local = [import('./db'), import('./db')]; return local; }\n\
         }\n\
         export const moduleItem = import('./db');\n\
         import('./db');\n",
    );
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[layers.store]\norder=2\npaths=['src/store.ts']\n[layers.db]\norder=1\npaths=['src/db.ts']\n",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    let instance = checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$layers"
                && row["target"]["path"] == "src/store.ts"
                && row["destination"]["path"] == "src/db.ts"
        })
        .unwrap();
    let mut arguments = json!({"rule":"$layers","target":instance["target"],
        "destination":instance["destination"],"limit":10});
    let default = response
        .architecture_response("explain", &arguments, &mut || Ok(()))
        .unwrap();
    let row = &default["instances"][0];
    let owners: Vec<_> = row["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|site| site["owner"]["name"].as_str())
        .collect();
    assert!(owners.contains(&"local"), "{row}");
    assert!(owners.contains(&"field"), "{row}");
    assert_eq!(row["referenceCount"], 5);

    arguments["groupBy"] = json!("declaration");
    let mut grouped = response
        .architecture_response("explain", &arguments, &mut || Ok(()))
        .unwrap();
    assert_eq!(
        grouped["page"],
        json!({"offset":0,"nextOffset":null,"total":4})
    );
    let summary = &grouped["instances"][0]["declarationGroups"];
    assert_eq!(summary["referenceCount"], 5);
    assert_eq!(summary["omittedReferences"], 0);
    let groups = summary["groups"].as_array().unwrap();
    let actual: Vec<_> = groups
        .iter()
        .map(|g| {
            (
                g["declaration"]["name"].as_str(),
                g["declaration"]["stableLookupKey"].as_str(),
                g["referenceCount"].as_u64().unwrap(),
                g["kindCounts"]["import"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            (Some("read"), Some("src/store.ts::Store::read"), 2, 2),
            (Some("Store"), Some("src/store.ts::Store"), 1, 1),
            (Some("moduleItem"), Some("src/store.ts::moduleItem"), 1, 1),
            (None, None, 1, 1),
        ]
    );
    assert_eq!(groups[3]["attribution"], "file");
    assert_eq!(groups[3]["declaration"], serde_json::Value::Null);
    grouped.as_object_mut().unwrap().remove("groupBy");
    grouped.as_object_mut().unwrap().remove("page");
    grouped["instances"][0]
        .as_object_mut()
        .unwrap()
        .remove("declarationGroups");
    assert_eq!(grouped, default);
}

#[test]
fn declaration_group_pages_keep_all_default_package_manifest_evidence() {
    assert_declaration_group_package_parity(false);
    assert_declaration_group_package_parity(true);
}

fn assert_declaration_group_package_parity(compact: bool) {
    use crate::mcp::architecture::{self, Paging};
    use serde_json::json;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "Cargo.toml",
        "[workspace]\nmembers=['a','b']\nresolver='2'\n",
    );
    for member in ["a", "b"] {
        write(
            root.path(),
            &format!("{member}/Cargo.toml"),
            &format!(
                "[package]\nname='{member}'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nserde_json='1'\n"
            ),
        );
        let source: String = (0..23)
            .map(|i| {
                format!("pub fn f{i}() {{ serde_json::from_str::<bool>(\"true\").unwrap(); }}\n")
            })
            .collect();
        write(root.path(), &format!("{member}/src/lib.rs"), &source);
    }
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[external_policy]\ndeny=[{language='rust',package='serde_json',stdlib=false}]\n",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    let instance = checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$external"
                && row["target"]["path"] == "a/src/lib.rs"
                && row["destination"]["package"] == "serde_json"
        })
        .expect("fixture must resolve the external package");
    // Keep sampled reference evidence small so the default wire page can fit its
    // package descriptor alongside the rule instance. The source still has >20 groups.
    const PAGE_SIZE: usize = 5;
    let mut args = json!({"rule":"$external", "target":instance["target"],
        "destination":instance["destination"], "limit":PAGE_SIZE, "compact":compact});
    let explain = |args: &serde_json::Value| {
        let store_args = architecture::store_arguments("trellis_rules_explain", args);
        let mut payload = response
            .architecture_response("explain", &store_args, &mut || Ok(()))
            .unwrap();
        let semantic = architecture::uses_semantic_evidence(&payload);
        architecture::sample_evidence(&mut payload, PAGE_SIZE);
        let id = json!(1);
        let result = architecture::capped(
            &id,
            "trellis_rules_explain",
            architecture::envelope_with(&id, payload, semantic),
            Some(Paging::from_arguments("trellis_rules_explain", Some(args))),
            true,
        );
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    };
    let mut default = explain(&args);
    assert!(default["data"]["page"]["nextOffset"].is_null(), "{default}");
    let witnesses = default["data"]["externalPackages"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|package| package["identity"] == instance["destination"])
        })
        .and_then(|package| package["evidence"].as_array())
        .unwrap_or_else(|| panic!("default explain omitted the package descriptor: {default}"));
    for path in ["a/Cargo.toml", "b/Cargo.toml"] {
        let witness = witnesses
            .iter()
            .find(|row| row["path"] == path)
            .unwrap_or_else(|| panic!("missing {path} in {witnesses:?}"));
        for field in ["contentHash", "dependencyHash", "nativeRevisionId"] {
            assert_eq!(witness.get(field).is_some(), !compact, "{path}: {field}");
        }
    }
    args["groupBy"] = json!("declaration");
    args["expectedBasis"] = default["evidenceBasis"].clone();
    let mut names = Vec::new();
    let mut count = 0;
    let reference_count = default["data"]["instances"][0]["referenceCount"]
        .as_u64()
        .unwrap();
    default["data"].as_object_mut().unwrap().remove("page");
    for offset in (0..23).step_by(PAGE_SIZE) {
        args["offset"] = json!(offset);
        let mut page = explain(&args);
        let end = (offset + PAGE_SIZE).min(23);
        let size = end - offset;
        assert_eq!(
            page["data"]["page"],
            json!({"offset":offset,"nextOffset":(end < 23).then_some(end),"total":23})
        );
        assert_eq!(
            page["data"]["externalPackages"],
            default["data"]["externalPackages"]
        );
        page["data"].as_object_mut().unwrap().remove("page");
        page["data"].as_object_mut().unwrap().remove("groupBy");
        let summary = page["data"]["instances"][0]
            .as_object_mut()
            .unwrap()
            .remove("declarationGroups")
            .unwrap();
        assert_eq!(summary["totalGroups"], 23);
        let groups = summary["groups"].as_array().unwrap();
        assert_eq!(groups.len(), size);
        assert_eq!(summary["omittedGroups"], 23 - size);
        let shown: u64 = groups
            .iter()
            .map(|group| group["referenceCount"].as_u64().unwrap())
            .sum();
        assert_eq!(summary["referenceCount"], reference_count);
        assert_eq!(summary["omittedReferences"], reference_count - shown);
        for group in groups {
            names.push(group["declaration"]["name"].as_str().unwrap().to_owned());
        }
        count += shown;
        assert_eq!(page, default, "compact={compact}, offset={offset}");
    }
    assert_eq!(names, (0..23).map(|i| format!("f{i}")).collect::<Vec<_>>());
    assert_eq!(count, reference_count);
}

// Exact source selection must not interpret route-directory brackets as globs.
#[test]
#[cfg(feature = "test-support")]
fn declaration_grouping_accepts_bracketed_paths_and_reports_bounded_work() {
    use serde_json::json;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(
        root.path(),
        "web/app/[id]/page.js",
        "import { query } from '../../db.js';\nexport function page() { query(); query(); }\n",
    );
    write(root.path(), "web/db.js", "export function query() {}\n");
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[layers.web]\norder=2\npaths=['web/app/**']\n[layers.db]\norder=1\npaths=['web/db.js']\n",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    let instance = checked["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["rule"] == "$layers"
                && row["target"]["path"] == "web/app/[id]/page.js"
                && row["destination"]["path"] == "web/db.js"
        })
        .expect("fixture must reach the selected rule instance");
    let args = json!({"rule":"$layers", "target":instance["target"],
        "destination":instance["destination"], "groupBy":"declaration"});
    let grouped = response
        .architecture_response("explain", &args, &mut || Ok(()))
        .unwrap();
    assert_eq!(instance["referenceCount"], 1);
    assert_eq!(
        grouped["instances"][0]["declarationGroups"]["referenceCount"],
        instance["referenceCount"]
    );
    let parsed = EvidenceResponse::architecture_arguments("explain", &args).unwrap();
    let config = response
        .architecture_config("explain", &parsed)
        .unwrap()
        .unwrap();
    let pin = response.selected_pin(None).unwrap();
    let core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    // A warm answer needs neither a snapshot reload nor a replay of reference resolution.
    let warm = {
        let _read_a = crate::store::ArchitectureByteLimits::set_for_tests(
            crate::store::ArchitectureByteLimits {
                stored: 0,
                ..crate::store::ArchitectureByteLimits::READ_A
            },
        );
        let _sites = crate::references::set_site_limit_for_tests(0);
        response
            .architecture_response_at("explain", &args, &parsed, Some(&config), &core, &mut || {
                Ok(())
            })
            .unwrap()
    };
    assert_eq!(warm, grouped);
    let _guard = crate::references::set_site_limit_for_tests(0);
    let error = response
        .architecture_response("explain", &args, &mut || Ok(()))
        .unwrap_err();
    assert!(format!("{error:#}").contains("bounded_work"), "{error:#}");
}

#[test]
fn declaration_grouping_returns_not_found_for_a_missing_target() {
    use serde_json::json;

    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "a.js", "import './b.js';");
    write(root.path(), "b.js", "export function f() {}");
    write(
        root.path(),
        ".trellis/rules.toml",
        "version=1\n[layers.a]\norder=1\npaths=['*.js']",
    );
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let checked = response
        .architecture_response("check", &json!({}), &mut || Ok(()))
        .unwrap();
    let row = &checked["instances"][0];
    assert_eq!(row["target"]["path"], "a.js");
    let mut target = row["target"].clone();
    target["path"] = json!("missing.js");
    let args = json!({"rule":row["rule"],"target":target,
        "destination":row["destination"],"groupBy":"declaration"});
    let error = response
        .architecture_response("explain", &args, &mut || Ok(()))
        .unwrap_err();
    assert_eq!(error.to_string(), "not_found: rule instance");
}

#[test]
fn declaration_grouping_does_not_read_oversized_source_rows() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "a.js", "export function f() {}");
    let store = publish(&state, root.path());
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let _limit =
        crate::store::ArchitectureByteLimits::set_for_tests(crate::store::ArchitectureByteLimits {
            document: 0,
            ..crate::store::ArchitectureByteLimits::READ_A
        });
    assert!(
        response
            .explanation_document(pin, "a.js", &mut || Ok(()))
            .unwrap()
            .is_none()
    );
}

fn validate_declaration_group_schema(row: &serde_json::Value) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let entry = crate::mcp::architecture::entries()
        .into_iter()
        .find(|entry| entry["name"] == "trellis_rules_explain")
        .unwrap();
    let script = r#"
const {createRequire} = require('node:module');
const local = createRequire(process.cwd() + '/tests/mcp/package.json');
const Ajv = local('ajv/dist/2020.js').default;
const [defs, row] = JSON.parse(require('node:fs').readFileSync(0, 'utf8'));
const validate = new Ajv({strict:false}).compile({$defs:defs,$ref:'#/$defs/RuleInstance'});
if (!validate(row)) throw Error(JSON.stringify(validate.errors));
row.declarationGroups.groups[0].unexpected = true;
if (validate(row)) throw Error('group schema accepted an unknown field');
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
            &serde_json::to_vec(&serde_json::json!([entry["outputSchema"]["$defs"], row])).unwrap(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A checkout with a root workspace, a member, and nested and non-member manifests.
fn published(root_package_json: bool) -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write(dir, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    write(
        dir,
        "crates/alpha/Cargo.toml",
        "[package]\nname = \"alpha\"\n",
    );
    write(dir, "crates/alpha/src/main.rs", SERVER);
    write(dir, "tools/loose/Cargo.toml", "this is not toml [\n");
    write(dir, "tools/loose/src/lib.rs", "pub fn f() {}\n");
    write(dir, "web/package.json", "{\"name\":\"web-app\"}\n");
    write(dir, "web/app.js", CLIENT);
    if root_package_json {
        write(dir, "package.json", "{\"name\":\"root\"}\n");
    }
    write(dir, "a.js", "function a() {}\n");
    let store = publish(&state, dir);
    (state, root, store)
}

fn publish(state: &tempfile::TempDir, dir: &std::path::Path) -> Store {
    let store = crate::testing::retry_admission(|| Store::open_for_tests(state.path(), dir));
    let cancel = Arc::new(AtomicBool::new(false));
    let (graph, native, capture) = index_workspace_bundle(
        &IndexOptions::new(dir.into()),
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
    store
}

const SERVER: &str = "async fn h() {}\nfn router() -> Router {\n    Router::new().route(\"/health\", get(h))\n}\nfn main() {}\n";
const CLIENT: &str =
    "async function app(api) {\n  await api(\"/health\");\n  await api(\"/missing\");\n}\n";

/// A checkout with one app only, so that interfaces have nothing to relate.
fn published_single_app() -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "web/package.json", "{\"name\":\"web-app\"}\n");
    write(root.path(), "web/app.js", CLIENT);
    write(root.path(), "src/lib.rs", SERVER);
    let store = publish(&state, root.path());
    (state, root, store)
}

fn core_with_rules(store: &Store) -> Result<ArchitectureCore> {
    let config = crate::rules::parse("version = 1\n").unwrap();
    let response = store.evidence_response()?;
    let pin = response.selected_pin(None)?;
    response.architecture_core_at(
        pin,
        Some(&config),
        false,
        &mut || Ok(()),
        &|_: ArchitectureProgress| {},
    )
}

fn core(store: &Store) -> Result<ArchitectureCore> {
    let response = store.evidence_response()?;
    let pin = response.selected_pin(None)?;
    response.architecture_core_at(
        pin,
        None,
        false,
        &mut || Ok(()),
        &|_: ArchitectureProgress| {},
    )
}

fn captured_context(store: &Store) -> ArchitectureContext {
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
    // Fixture publication does the same preparation as the owner, before the read.
    EvidenceResponse::app_assignment_at(configuration.config.as_ref(), &core, &mut || Ok(()))
        .unwrap();
    ArchitectureContext::from_published(configuration, core, &mut || Ok(())).unwrap()
}

#[test]
fn explore_context_endpoint_witness_keeps_opposite_side() {
    let (_state, _root, store) = published(false);
    let context = captured_context(&store);
    let inventory = context.endpoints(&mut || Ok(())).unwrap();
    let endpoint = inventory
        .items
        .iter()
        .find(|endpoint| endpoint.value["pathTemplate"] == "/health")
        .unwrap();
    assert!(endpoint.witnessed_by(&BTreeSet::from(["web/app.js".into()])));
    assert!(endpoint.witnessed_by(&BTreeSet::from(["crates/alpha/src/main.rs".into()])));
    assert!(!endpoint.witnessed_by(&BTreeSet::from(["a.js".into()])));
    let row = endpoint.row(false);
    assert_eq!(row["handler"]["path"], "crates/alpha/src/main.rs");
    assert_eq!(row["callSites"][0]["path"], "web/app.js");
    assert_eq!(row["callSiteCount"], 1);
    assert!(
        endpoint
            .scoped_sites(&BTreeSet::from(["crates/alpha/src/main.rs".into()]))
            .is_empty()
    );
}

fn explore_fixture(
    files: &[(&str, &str)],
    rules: Option<&str>,
) -> (tempfile::TempDir, tempfile::TempDir, Store) {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in files {
        write(root.path(), path, text);
    }
    if let Some(rules) = rules {
        write(root.path(), crate::rules::RULES_PATH, rules);
    }
    let store = publish(&state, root.path());
    (state, root, store)
}

#[test]
fn explore_context_capture_governance_reuses_bytes_after_edit() {
    let original = "version=1\n[layers.api]\norder=1\npaths=['src/**']\n";
    let (_state, root, store) = explore_fixture(
        &[
            ("src/a.js", "export function a() {}\n"),
            ("src/b.js", "export function b() {}\n"),
        ],
        Some(original),
    );
    let response = store.evidence_response().unwrap();
    let capture = response.capture_architecture_configuration(true).unwrap();
    let expected = response
        .rules_for(&serde_json::json!({"paths":["src/a.js"]}), &mut || Ok(()))
        .unwrap();
    let descriptor = capture.descriptor().unwrap();
    assert_eq!(descriptor["path"], ".trellis/rules.toml");
    assert_eq!(descriptor["source"], "checkout-config");
    assert_eq!(capture.text(), Some(original));
    write(root.path(), crate::rules::RULES_PATH, "invalid = [");
    let data = response
        .rules_for_configuration(&capture, &["src/a.js".into()], &mut || Ok(()))
        .unwrap();
    assert_eq!(data, expected);
    assert_eq!(capture.descriptor(), Some(descriptor));
    assert!(response.capture_architecture_configuration(true).is_err());
    assert!(
        response
            .capture_architecture_configuration(false)
            .unwrap()
            .descriptor()
            .is_none()
    );
}

#[test]
fn explore_context_capture_absence_and_admission_are_frozen() {
    let (_state, root, store) = explore_fixture(&[("a.js", "export function a() {}\n")], None);
    let response = store.evidence_response().unwrap();
    let capture = response.capture_architecture_configuration(true).unwrap();
    write(root.path(), crate::rules::RULES_PATH, "version=1\n");
    assert!(capture.descriptor().is_none());
    assert!(capture.text().is_none());
    let error = response
        .rules_for_configuration(&capture, &["a.js".into()], &mut || Ok(()))
        .unwrap_err();
    assert_eq!(error.to_string(), "rules_not_found");
    let (_other_state, _other_root, other) =
        explore_fixture(&[("a.js", "export function a() {}\n")], None);
    let other = other.evidence_response().unwrap();
    let error = other
        .rules_for_configuration(&capture, &["a.js".into()], &mut || Ok(()))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("architecture admission mismatch")
    );
}

/// A published core whose owner kept no app part (#1562: a failure it does not keep) gets
/// the part computed at first use, as ordinary reads do, and keeps it. Answering
/// `building` instead would only retry until the call's deadline.
#[test]
fn explore_context_computes_a_missing_app_part_once() {
    let (_state, _root, store) = published(false);
    let response = store.evidence_response().unwrap();
    let capture = response.capture_architecture_configuration(true).unwrap();
    let core = Arc::new(core(&store).unwrap());
    assert!(core.app_part(None).is_none());
    #[cfg(feature = "test-support")]
    let handle = ArchitectureCore::test_handle(core.clone());
    #[cfg(feature = "test-support")]
    let before = handle.whole_projections();
    let context =
        ArchitectureContext::from_published(capture, core.clone(), &mut || Ok(())).unwrap();
    assert!(core.app_part(None).is_some());
    let again = response.capture_architecture_configuration(true).unwrap();
    ArchitectureContext::from_published(again, core.clone(), &mut || Ok(())).unwrap();
    #[cfg(feature = "test-support")]
    assert_eq!(handle.whole_projections(), before + 1);
    assert!(!context.memberships().is_empty());
}

/// Only the selected source layer is evaluated against every destination: among many
/// unrelated layers its work is one candidate per layer, not the whole layer matrix.
/// Candidate pairs are charged whether or not the policy allows them.
#[test]
fn explore_context_dependencies_evaluate_only_the_selected_source() {
    const LAYERS: usize = 40;
    let mut rules = String::from("version=1\n");
    let mut files = Vec::new();
    for layer in 0..LAYERS {
        rules.push_str(&format!(
            "[layers.l{layer:02}]\norder={}\npaths=['l{layer:02}.js']\n",
            layer + 1
        ));
        files.push((
            format!("l{layer:02}.js"),
            format!("export function f{layer}() {{}}\n"),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let (_state, _root, store) = explore_fixture(&files, Some(&rules));
    let context = captured_context(&store);
    assert_eq!(context.layers().len(), LAYERS);
    let source = context
        .layers()
        .iter()
        .find(|layer| layer.name == "l20")
        .unwrap()
        .ordinal;
    let all = context
        .dependencies(None, None, usize::MAX, &mut || Ok(()))
        .unwrap();
    let expected: Vec<_> = all
        .iter()
        .filter(|pair| pair.source == source)
        .cloned()
        .collect();
    assert!(!expected.is_empty());
    // The selected source needs LAYERS candidates plus its rows; the whole matrix needs
    // LAYERS² candidates, so the same bound fails it.
    let work = LAYERS + expected.len();
    assert_eq!(
        context
            .dependencies(Some(source), None, work, &mut || Ok(()))
            .unwrap(),
        expected
    );
    let whole = context
        .dependencies(None, None, work, &mut || Ok(()))
        .unwrap_err();
    assert_eq!(
        whole.to_string(),
        "bounded_work: configured dependency rows"
    );
    // Rejected candidates are charged too: a bound below the candidate count fails before
    // any row is emitted.
    let error = context
        .dependencies(Some(source), None, LAYERS - 1, &mut || Ok(()))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "bounded_work: configured dependency rows"
    );
}

#[test]
fn explore_context_source_direction_uses_complete_destination_map_and_roles() {
    let (_state, _root, store) = explore_fixture(
        &[
            ("target.js", "export function target() {}\n"),
            (
                "inside.js",
                "import {target} from './target.js'; import unknown from './missing.js'; export function run() { target(); unknown(); }\n",
            ),
            (
                "inside.test.js",
                "import {target} from './target.js'; export function test() { target(); }\n",
            ),
            (
                "outside.js",
                "import {target} from './target.js'; target();\n",
            ),
        ],
        None,
    );
    let context = captured_context(&store);
    let sources = BTreeSet::from(["inside.js".into(), "inside.test.js".into()]);
    let target = BTreeSet::from(["target.js".into()]);
    let (out, incoming) = context
        .references(&sources, &target, 1, &mut || Ok(()))
        .unwrap();
    assert!(out["production"].as_array().unwrap().is_empty());
    assert!(out["tests"].as_array().unwrap().is_empty());
    assert!(
        !incoming["production"].as_array().unwrap().is_empty(),
        "{incoming}"
    );
    assert!(
        !incoming["tests"].as_array().unwrap().is_empty(),
        "{incoming}"
    );
    for field in ["production", "tests"] {
        for edge in incoming[field].as_array().unwrap() {
            assert!(sources.contains(edge["source"]["path"].as_str().unwrap()));
            assert_eq!(edge["target"]["path"], "target.js");
        }
    }
    assert!(incoming["unresolved"].as_array().unwrap().is_empty());
    assert_eq!(incoming["counts"]["scannedDocuments"], 2);
    let (out, _) = context
        .references(
            &sources,
            &BTreeSet::from(["inside.js".into()]),
            1,
            &mut || Ok(()),
        )
        .unwrap();
    assert!(
        out["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|module| module["identity"]["path"] == "target.js")
    );
    assert!(!out["unresolved"].as_array().unwrap().is_empty(), "{out}");
    assert_eq!(out["groupBy"], "file");
}

#[test]
fn explore_context_policy_uses_checker_predicate_and_full_membership() {
    let rules = "version=1\n[layer_policy]\npeers='allow'\nshared_outbound='allow'\n\
        [apps.front]\nroots=['front']\nmay_use={back=['storage']}\n[apps.back]\nroots=['back']\n\
        [layers.ui]\norder=1\napp='front'\npaths=['front/ui.js']\n\
        [layers.peer]\norder=1\napp='front'\npaths=['front/peer.js']\n\
        [layers.storage]\norder=2\napp='back'\npaths=['back/storage.js']\n\
        [layers.shared]\nshared=true\napps=['front','back']\npaths=['shared.js']\n";
    let (_state, _root, store) = explore_fixture(
        &[
            (
                "front/ui.js",
                "import {store} from '../back/storage.js'; export function ui() { store(); }\n",
            ),
            ("front/peer.js", "export function peer() {}\n"),
            ("back/storage.js", "export function store() {}\n"),
            ("shared.js", "export function shared() {}\n"),
            ("idle.js", "export function idle() {}\n"),
        ],
        Some(rules),
    );
    let context = captured_context(&store);
    let layer = |name: &str| {
        context
            .layers()
            .iter()
            .find(|layer| layer.name == name)
            .unwrap()
            .ordinal
    };
    let dependencies = context
        .dependencies(None, None, usize::MAX, &mut || Ok(()))
        .unwrap();
    assert!(dependencies.windows(2).all(|pair| {
        let key = |dependency: &ArchitectureDependency| {
            (
                dependency.source,
                dependency.source_app,
                dependency.destination,
                dependency.destination_app,
            )
        };
        key(&pair[0]) <= key(&pair[1])
    }));
    let allows = |source, destination| {
        dependencies
            .iter()
            .any(|pair| pair.source == layer(source) && pair.destination == layer(destination))
    };
    assert!(allows("ui", "storage"), "declared may_use");
    assert!(
        !allows("storage", "ui"),
        "undeclared cross-app is not a permission"
    );
    assert!(allows("ui", "peer"), "actual peers policy");
    assert!(allows("shared", "storage"), "actual shared-outbound policy");
    assert_eq!(context.layers()[layer("shared")].apps.len(), 2);
    assert_eq!(
        dependencies
            .iter()
            .filter(|pair| pair.source == layer("shared") && pair.destination == layer("shared"))
            .count(),
        4
    );
    let selected = BTreeSet::from(["front/ui.js".into()]);
    let check = context.rules(&selected, &mut || Ok(())).unwrap();
    let same = context
        .rules_matching(&selected, &mut |_| true, &mut || Ok(()))
        .unwrap();
    assert_eq!(same["counts"], check["counts"]);
    assert_eq!(same["apps"], check["apps"]);
    assert_eq!(same["noApp"], check["noApp"]);
    assert!(
        check["instances"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["rule"] == "$layers" && row["status"] == "conforms"),
        "{check}"
    );
    let empty = context.rules(&BTreeSet::new(), &mut || Ok(())).unwrap();
    assert!(empty["instances"].as_array().unwrap().is_empty());
    assert_eq!(empty["unassignedFileCount"], check["unassignedFileCount"]);
    assert_eq!(empty["unassignedFileCount"], 1);
    assert_eq!(context.memberships().len(), 5);
    assert_eq!(
        context
            .dependencies(None, None, usize::MAX, &mut || Ok(()))
            .unwrap(),
        dependencies
    );
    // A source layer or app selects its rows before they are enumerated and charged.
    let shared = layer("shared");
    let from_shared = context
        .dependencies(Some(shared), None, usize::MAX, &mut || Ok(()))
        .unwrap();
    let expected: Vec<_> = dependencies
        .iter()
        .filter(|pair| pair.source == shared)
        .cloned()
        .collect();
    assert_eq!(from_shared, expected);
    let front = context.layers()[layer("ui")].apps[0];
    let from_front = context
        .dependencies(None, Some(front), usize::MAX, &mut || Ok(()))
        .unwrap();
    let expected: Vec<_> = dependencies
        .iter()
        .filter(|pair| pair.source_app == Some(front))
        .cloned()
        .collect();
    assert_eq!(from_front, expected);
    // One source layer's candidate pairs (one per destination layer) and its rows are
    // charged; one unit less fails typed, never with part of the relation.
    let work = context.layers().len() + from_shared.len();
    let error = context
        .dependencies(Some(shared), None, work - 1, &mut || Ok(()))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "bounded_work: configured dependency rows"
    );
    assert_eq!(
        context
            .dependencies(Some(shared), None, work, &mut || Ok(()))
            .unwrap(),
        from_shared
    );
    let response = store.evidence_response().unwrap();
    let governance = context
        .governance(
            &response,
            &["front/ui.js".into(), "back/storage.js".into()],
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(governance.len(), 2);
    assert!(!governance.is_empty());
    assert_eq!(governance.paths().len(), 2);
    assert_eq!(
        governance.row(0).unwrap()["paths"][0]["layer"]["name"],
        "ui"
    );
    let expected = response
        .rules_for_configuration(
            context.configuration(),
            &["front/ui.js".into()],
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(
        governance.row(0).unwrap(),
        expected,
        "retained governance is the whole DTO"
    );
    assert!(governance.row(2).is_none());
}

#[test]
fn explore_context_endpoint_witness_after_list_sample_and_full_inventory_order() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "Cargo.toml", "[package]\nname='server'\n");
    write(root.path(), "src/main.rs", SERVER);
    write(root.path(), "web/package.json", "{\"name\":\"client\"}");
    for index in 0..7 {
        write(
            root.path(),
            &format!("web/c{index}.js"),
            &format!("export function c{index}() {{ return fetch('/health'); }}\n"),
        );
    }
    write(
        root.path(),
        "web/unmatched.js",
        "export function missing() { return fetch('/missing'); }\n",
    );
    let store = publish(&state, root.path());
    let context = captured_context(&store);
    let inventory = context.endpoints(&mut || Ok(())).unwrap();
    let endpoint = inventory
        .items
        .iter()
        .find(|endpoint| endpoint.value["pathTemplate"] == "/health")
        .unwrap();
    let late = BTreeSet::from(["web/c6.js".into()]);
    assert_eq!(
        endpoint.row(false)["callSites"].as_array().unwrap().len(),
        5
    );
    assert_eq!(endpoint.row(false)["callSiteCount"], 7);
    assert!(endpoint.witnessed_by(&late));
    assert_eq!(endpoint.scoped_sites(&late).len(), 1);
    assert_eq!(endpoint.row(true)["callSites"].as_array().unwrap().len(), 7);
    assert_eq!(endpoint.row(false), endpoint.value);
    assert!(endpoint.sites.iter().all(|site| {
        site.caller
            .as_ref()
            .is_some_and(|caller| caller["document"]["path"] == site.document.path)
    }));
    for (ordinal, endpoint) in inventory.items.iter().enumerate() {
        assert_eq!(endpoint.ordinal, ordinal);
    }
    let missing = inventory
        .items
        .iter()
        .find(|endpoint| endpoint.value["pathTemplate"] == "/missing")
        .unwrap();
    assert!(missing.handler.is_none());
    assert_eq!(missing.value["list"], "clientOnly");
    assert!(missing.witnessed_by(&BTreeSet::from(["web/unmatched.js".into()])));
}

#[test]
fn explore_context_policy_retained_check_bases_and_samples_are_page_local() {
    let basis = |revision| serde_json::json!({"indexGeneration":"g","indexRevision":revision});
    let header = serde_json::json!({
        "counts":{"deviates":9}, "unassignedFileCount":12,
        "semanticDocumentStatus":{"olderBasis":2,"catchingUp":3,"needsReimport":4},
        "instances":[], "testOnly":[], "unassigned":[], "externalPackages":[],
        "rulesFile":{"path":".trellis/rules.toml","source":"checkout-config","contentHash":"hash"}
    });
    let first = serde_json::json!({
        "rule":"one", "status":"deviates", "target":null, "destination":null,
        "referenceCount":4,
        "evidence":[{"basis":basis(1)},{"basis":basis(3)}],
        "constraints":[{"evidence":[{"basis":basis(2)}]}]
    });
    let rows = vec![("instances", first)];
    let projected = crate::mcp::architecture::retained_check(&header, &rows);
    assert_eq!(projected["instances"][0]["omittedEvidence"], 3);
    assert_eq!(
        projected["instances"][0]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(projected["semanticBases"].as_array().unwrap().len(), 2);
    assert_eq!(projected["instances"][0]["evidence"][0]["basisRef"], 0);
    assert_eq!(
        projected["instances"][0]["constraints"][0]["evidence"][0]["basisRef"],
        1
    );
    assert_eq!(projected["counts"], header["counts"]);
    assert_eq!(
        projected["semanticDocumentStatus"],
        header["semanticDocumentStatus"]
    );
    let empty = crate::mcp::architecture::retained_check(&header, &[]);
    assert_eq!(empty["semanticBases"], serde_json::json!([]));
    assert_eq!(empty["unassignedFileCount"], 12);
    let mut sequence = header.clone();
    sequence["instances"] = (0..21)
        .map(|index| {
            serde_json::json!({
                "rule":index.to_string(), "status":if index == 20 { "deviates" } else { "conforms" }
            })
        })
        .collect();
    sequence["testOnly"] = serde_json::json!([{"rule":"test","status":"unknown"}]);
    sequence["unassigned"] = serde_json::json!([{"sourceSetId":"root","language":"rust","path":"src/unassigned.rs","sid":"module"}]);
    let sequence = crate::mcp::architecture::check_rows(&sequence);
    assert_eq!(
        sequence.len(),
        23,
        "complete facts, not an independently capped tool page"
    );
    assert_eq!(sequence[0].1["rule"], "20");
    assert_eq!(sequence[1].1["rule"], "0", "stable order inside a verdict");
    assert_eq!(sequence[21].0, "testOnly");
    assert_eq!(sequence[22].0, "unassigned");
    let references = serde_json::json!({"counts":{"mappedSites":40}, "production":[{"count":40}], "tests":[], "modules":[], "externalPackages":[], "unresolved":[]});
    let retained = crate::mcp::architecture::retained_references(&references, &[]);
    assert_eq!(retained["counts"]["mappedSites"], 40);
    assert_eq!(retained["production"], serde_json::json!([]));
    assert_eq!(
        crate::mcp::architecture::reference_rows(&references).len(),
        1
    );
    assert!(!crate::mcp::architecture::retained_semantic_evidence(&[]));
    assert!(crate::mcp::architecture::retained_semantic_evidence(&[(
        "production",
        serde_json::json!({"semanticSites":2})
    )]));
    assert!(crate::mcp::architecture::retained_semantic_evidence(&[(
        "testOnly",
        serde_json::json!({"evidence":[{"kind":"semanticBinding"}]})
    )]));
}

#[test]
fn nested_manifests_reach_core_app_candidates_with_their_outcomes() {
    let (_state, _root, store) = published(true);
    let core = core(&store).unwrap();
    let found = core.app_candidates().unwrap();
    let outcomes: BTreeMap<&str, &Outcome> = found
        .manifests
        .iter()
        .map(|(path, outcome)| (path.as_str(), outcome))
        .collect();
    let Outcome::App(member) = outcomes["crates/alpha/Cargo.toml"] else {
        panic!("{outcomes:?}");
    };
    assert_eq!(
        (member.name.as_str(), member.roots[0].as_str()),
        ("alpha", "crates/alpha")
    );
    let Outcome::App(web) = outcomes["web/package.json"] else {
        panic!("{outcomes:?}");
    };
    assert_eq!(web.name, "web-app");
    assert!(matches!(outcomes["package.json"], Outcome::App(_)));
    assert_eq!(outcomes["Cargo.toml"], &Outcome::NotApp);
    // Not a workspace member: never parsed, so its malformed bytes are not `Unread`.
    assert_eq!(outcomes["tools/loose/Cargo.toml"], &Outcome::NotApp);
}

#[test]
fn an_absent_root_package_json_is_not_an_app() {
    let (_state, _root, store) = published(false);
    let core = core(&store).unwrap();
    let found = core.app_candidates().unwrap();
    let root = found
        .manifests
        .iter()
        .find(|(path, _)| path == "package.json")
        .unwrap();
    assert_eq!(root.1, Outcome::NotApp);
}

#[test]
fn a_corrupt_retained_nested_entry_is_a_typed_selected_integrity_failure() {
    let (_state, _root, store) = published(true);
    let db = Connection::open(store.index_db_path_for_tests()).unwrap();
    let retained: String = db
        .query_row("SELECT retained_config FROM native_revisions", [], |row| {
            row.get(0)
        })
        .unwrap();
    let mut entries: Vec<serde_json::Value> = serde_json::from_str(&retained).unwrap();
    let entry = entries
        .iter_mut()
        .find(|entry| entry["path"] == "web/package.json")
        .expect("nested manifest is retained");
    entry["byteLength"] = serde_json::json!(1);
    db.execute(
        "UPDATE native_revisions SET retained_config=?1",
        [serde_json::to_string(&entries).unwrap()],
    )
    .unwrap();
    drop(db);
    let error = core(&store).err().expect("corrupt entry fails the read");
    assert!(
        error
            .chain()
            .any(|cause| cause.downcast_ref::<SelectedIntegrity>().is_some()),
        "{error:#}"
    );
    assert!(
        error
            .to_string()
            .contains("corrupt retained web/package.json length"),
        "{error:#}"
    );
}

#[test]
fn a_duplicated_retained_nested_manifest_is_a_typed_selected_integrity_failure() {
    let (_state, _root, store) = published(true);
    let db = Connection::open(store.index_db_path_for_tests()).unwrap();
    let retained: String = db
        .query_row("SELECT retained_config FROM native_revisions", [], |row| {
            row.get(0)
        })
        .unwrap();
    let mut entries: Vec<serde_json::Value> = serde_json::from_str(&retained).unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry["path"] == "web/package.json")
        .expect("nested manifest is retained")
        .clone();
    entries.push(entry);
    db.execute(
        "UPDATE native_revisions SET retained_config=?1",
        [serde_json::to_string(&entries).unwrap()],
    )
    .unwrap();
    drop(db);
    let error = core(&store).err().expect("duplicate entry fails the read");
    assert!(
        error
            .chain()
            .any(|cause| cause.downcast_ref::<SelectedIntegrity>().is_some()),
        "{error:#}"
    );
    assert!(
        error
            .to_string()
            .contains("incompatible_index: duplicate retained nested manifest"),
        "{error:#}"
    );
}

#[test]
fn two_apps_extract_routes_and_match_their_client_calls() {
    let (_state, _root, store) = published(false);
    let core = core_with_rules(&store).unwrap();
    let found = core.interfaces().unwrap();
    let routes: Vec<&str> = found
        .routes
        .iter()
        .map(|route| route.path_template.as_str())
        .collect();
    assert_eq!(routes, ["/health"]);
    let paths: Vec<_> = found
        .calls
        .iter()
        .map(|call| call.path_template.as_deref())
        .collect();
    assert_eq!(paths, [Some("/health"), Some("/missing")]);
    assert_eq!(
        found.matched[0].map(|m| m.confidence),
        Some(crate::interfaces::Confidence::Exact)
    );
    assert!(found.matched[1].is_none());
}

#[test]
fn one_app_has_empty_interfaces_without_extracting() {
    let (_state, _root, store) = published_single_app();
    let core = core_with_rules(&store).unwrap();
    let found = core.interfaces().unwrap();
    assert!(found.routes.is_empty() && found.calls.is_empty() && found.matched.is_empty());
}

/// #851: without a rules file every detected manifest is an app, so two of them extract the
/// same interfaces a rules file's core does, for `trellis_endpoints`.
#[test]
fn a_core_without_rules_extracts_the_interfaces_of_two_detected_apps() {
    let (_state, _root, store) = published(false);
    let unruled = core(&store).unwrap();
    let ruled = core_with_rules(&store).unwrap();
    let (found, expected) = (unruled.interfaces().unwrap(), ruled.interfaces().unwrap());
    let routes = |found: &crate::interfaces::Extraction| -> Vec<String> {
        found
            .routes
            .iter()
            .map(|route| route.path_template.clone())
            .collect()
    };
    assert_eq!(routes(found), ["/health"]);
    assert_eq!(routes(found), routes(expected));
    assert_eq!(found.matched, expected.matched);
}

/// App detection that exhausts its work budget fails the interfaces part with the same
/// typed failure; it is never a successful, empty extraction (#843 review).
#[test]
fn failed_app_detection_fails_the_interfaces_part() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write(dir, "Cargo.toml", "[package]\nname = \"srv\"\n");
    write(dir, "src/main.rs", SERVER);
    let manifest = format!(
        "{{\"name\":\"web-app\",\"padding\":\"{}\"}}",
        "x".repeat(8_000_000)
    );
    write(dir, "web/package.json", &manifest);
    write(dir, "web/app.js", CLIENT);
    let store = publish(&state, dir);
    let core = core_with_rules(&store).unwrap();
    let candidates = core.app_candidates().expect_err("detection fails");
    assert_eq!(
        candidates.to_string(),
        "bounded_work: app manifest parsing",
        "{candidates:#}"
    );
    let interfaces = core.interfaces().expect_err("interfaces part fails");
    assert_eq!(
        interfaces.to_string(),
        "bounded_work: app manifest parsing",
        "{interfaces:#}"
    );
}

/// mimir's layout (#807): a root Python service and a root Vite frontend, plus a Python
/// plugin with its own `pyproject.toml`.
const MIMIR: &[(&str, &str)] = &[
    (
        "pyproject.toml",
        "[project]\nname = \"mimir-agent\"\n[project.scripts]\nmimir = \"mimir.main:main\"\n",
    ),
    (
        "package.json",
        "{\"name\":\"mimir-frontend\",\"private\":true}\n",
    ),
    (
        "plugins/cultivate/pyproject.toml",
        "[project]\nname = \"mimir-cultivate\"\n",
    ),
    ("mimir/__init__.py", ""),
    ("mimir/main.py", "def main():\n    return 1\n"),
    (
        "plugins/cultivate/cultivate/__init__.py",
        "def grow():\n    return 2\n",
    ),
    (
        "src/main.ts",
        "export function start(): number { return 1; }\n",
    ),
    // Not above any Python source, so capture does not retain it.
    ("docs/pyproject.toml", "[project]\nname = \"docs\"\n"),
    ("docs/guide.md", "# guide\n"),
];

#[test]
fn a_captured_mimir_layout_reaches_core_app_candidates_as_three_apps() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in MIMIR {
        write(root.path(), path, text);
    }
    let store = publish(&state, root.path());
    let found = core(&store).unwrap().app_candidates().unwrap().clone();
    let outcomes: BTreeMap<&str, &Outcome> = found
        .manifests
        .iter()
        .map(|(path, outcome)| (path.as_str(), outcome))
        .collect();
    let Outcome::App(agent) = outcomes["pyproject.toml"] else {
        panic!("{outcomes:?}");
    };
    assert_eq!(
        (agent.kind, agent.entries.as_slice()),
        (
            Some(crate::apps::AppKind::Python),
            &["mimir.main".to_owned()][..]
        )
    );
    assert!(
        !outcomes.contains_key("docs/pyproject.toml"),
        "{outcomes:?}"
    );
    let detected = crate::apps::detect(&found, &mut |_, _| Ok(false), &[], &mut || Ok(())).unwrap();
    let apps: Vec<(&str, crate::apps::AppKind, &str)> = detected
        .apps
        .iter()
        .map(|app| (app.name.as_str(), app.kind.unwrap(), app.roots[0].as_str()))
        .collect();
    use crate::apps::AppKind::{Npm, Python};
    assert_eq!(
        apps,
        [
            ("mimir-frontend", Npm, "."),
            ("mimir-cultivate", Python, "plugins/cultivate"),
            ("mimir-agent", Python, "."),
        ]
    );
    assert_eq!(detected.unread, 0);
}

/// #854: a Maven multi-module build and a Gradle multi-module build in one checkout. Capture
/// retains the nested module manifests above Java sources, and each runnable module is an app.
const JAVA_BUILDS: &[(&str, &str)] = &[
    (
        "shop/pom.xml",
        "<project><artifactId>shop</artifactId><packaging>pom</packaging><modules><module>api</module><module>core</module></modules></project>\n",
    ),
    (
        "shop/api/pom.xml",
        "<project><artifactId>shop-api</artifactId><packaging>war</packaging></project>\n",
    ),
    (
        "shop/core/pom.xml",
        "<project><artifactId>shop-core</artifactId></project>\n",
    ),
    (
        "shop/api/src/main/java/shop/Api.java",
        "package shop; public class Api {}\n",
    ),
    (
        "shop/core/src/main/java/shop/Core.java",
        "package shop; public class Core {}\n",
    ),
    (
        "settings.gradle",
        "rootProject.name = 'tools'\ninclude 'cli', 'lib'\n",
    ),
    (
        "cli/build.gradle.kts",
        "plugins { application }\napplication { mainClass.set(\"tools.Cli\") }\n",
    ),
    ("lib/build.gradle.kts", "plugins { `java-library` }\n"),
    (
        "cli/src/main/java/tools/Cli.java",
        "package tools; public class Cli {}\n",
    ),
    (
        "lib/src/main/java/tools/Lib.java",
        "package tools; public class Lib {}\n",
    ),
    // Not above any Java source, so capture does not retain it.
    (
        "docs/pom.xml",
        "<project><artifactId>docs</artifactId><packaging>war</packaging></project>\n",
    ),
    ("docs/guide.md", "# guide\n"),
];

#[test]
fn captured_maven_and_gradle_multi_module_builds_reach_core_as_runnable_modules() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for (path, text) in JAVA_BUILDS {
        write(root.path(), path, text);
    }
    let store = publish(&state, root.path());
    let found = core(&store).unwrap().app_candidates().unwrap().clone();
    let outcomes: BTreeMap<&str, &Outcome> = found
        .manifests
        .iter()
        .map(|(path, outcome)| (path.as_str(), outcome))
        .collect();
    assert!(!outcomes.contains_key("docs/pom.xml"), "{outcomes:?}");
    for not_app in [
        "shop/pom.xml",
        "shop/core/pom.xml",
        "lib/build.gradle.kts",
        "settings.gradle",
    ] {
        assert_eq!(
            outcomes.get(not_app),
            Some(&&Outcome::NotApp),
            "{not_app}: {outcomes:?}"
        );
    }
    let detected = crate::apps::detect(&found, &mut |_, _| Ok(false), &[], &mut || Ok(())).unwrap();
    let apps: Vec<(&str, crate::apps::AppKind, &str, &[String])> = detected
        .apps
        .iter()
        .map(|app| {
            (
                app.name.as_str(),
                app.kind.unwrap(),
                app.roots[0].as_str(),
                app.entries.as_slice(),
            )
        })
        .collect();
    use crate::apps::AppKind::{Gradle, Maven};
    assert_eq!(
        apps,
        [
            ("cli", Gradle, "cli", &["tools.Cli".to_owned()][..]),
            ("shop-api", Maven, "shop/api", &[][..]),
        ]
    );
    assert_eq!(detected.unread, 0);
}

/// #851 review (Prime, PR #868): one detected app and one authored app make a ruled core
/// extract interfaces. Once the rules file is removed, that core's extraction must not answer
/// an endpoints read: the owner hands such a read only a core built without rules
/// (`CoreRules::Exactly(None)`), and the endpoint stage refuses a core of another rules file
/// rather than projecting it. The fresh unruled core answers no rows.
#[test]
fn review_removed_rules_must_not_reuse_old_interface_extraction() {
    let (_state, _root, store) = published_single_app();
    let config = crate::rules::parse("version = 1\n[apps.server]\nroots = [\"src\"]\n").unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let old = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    let fresh = response
        .architecture_core_at(pin, None, false, &mut || Ok(()), &|_| {})
        .unwrap();
    let arguments = serde_json::json!({});
    let parsed = EvidenceResponse::architecture_arguments("endpoints", &arguments).unwrap();
    let stale = response.architecture_response_at(
        "endpoints",
        &arguments,
        &parsed,
        None,
        &old,
        &mut || Ok(()),
    );
    let fresh_answer = response
        .architecture_response_at("endpoints", &arguments, &parsed, None, &fresh, &mut || {
            Ok(())
        })
        .unwrap();
    // Controls: the core of the file answers that file, and the fresh unruled core is empty.
    let ruled = response
        .architecture_response_at(
            "endpoints",
            &arguments,
            &parsed,
            Some(&config),
            &old,
            &mut || Ok(()),
        )
        .unwrap();
    assert_eq!(ruled["extracted"], true);
    assert_eq!(ruled["endpoints"].as_array().unwrap().len(), 2);
    assert_eq!(fresh_answer["extracted"], false);
    assert_eq!(fresh_answer["endpoints"], serde_json::json!([]));
    // #851 requires no endpoints when fewer than two detected plus authored apps remain.
    match stale {
        Ok(stale_answer) => {
            assert_eq!(stale_answer["extracted"], false);
            assert_eq!(
                stale_answer["endpoints"],
                serde_json::json!([]),
                "#851 requires no endpoints when fewer than two detected plus authored apps remain"
            );
        }
        Err(error) => assert!(
            error
                .to_string()
                .starts_with("store_unavailable: architecture core of another rules file"),
            "{error:#}"
        ),
    }
}

/// #988: the rules file's `test_features` reaches the check and the references read, which
/// loads no rules file of its own.
#[test]
fn test_features_move_gated_references_out_of_the_production_check() {
    const RULES: &str = "version = 1\n[layers.low]\norder = 2\npaths = [\"src/low.rs\"]\n\
                         [layers.high]\norder = 1\npaths = [\"src/high.rs\"]\n";
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write(dir, "Cargo.toml", "[package]\nname = \"one\"\n");
    write(dir, "src/lib.rs", "mod high;\nmod low;\n");
    write(dir, "src/high.rs", "pub fn hook() {}\n");
    write(
        dir,
        "src/low.rs",
        "fn f() {\n    #[cfg(feature = \"test-support\")]\n    crate::high::hook();\n}\n",
    );
    let store = publish(&state, dir);
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let answer = |kind: &str, rules: &str, loaded: bool| {
        write(dir, ".trellis/rules.toml", rules);
        let config = crate::rules::parse(rules).unwrap();
        let core = response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap();
        let arguments = serde_json::json!({});
        let parsed = EvidenceResponse::architecture_arguments(kind, &arguments).unwrap();
        response
            .architecture_response_at(
                kind,
                &arguments,
                &parsed,
                loaded.then_some(&config),
                &core,
                &mut || Ok(()),
            )
            .unwrap()
    };
    let named = format!("test_features = [\"test-support\"]\n{RULES}");

    let plain = answer("check", RULES, true);
    assert_eq!(plain["counts"]["deviates"], 1, "{plain}");
    assert_eq!(plain["testCounts"]["deviates"], 0, "{plain}");
    let check = answer("check", &named, true);
    assert_eq!(check["counts"]["deviates"], 0, "{check}");
    assert_eq!(check["testCounts"]["deviates"], 1, "{check}");

    let plain = answer("references", RULES, false);
    assert_eq!(plain["production"].as_array().unwrap().len(), 1, "{plain}");
    assert!(plain["tests"].as_array().unwrap().is_empty(), "{plain}");
    let references = answer("references", &named, false);
    assert!(
        references["production"].as_array().unwrap().is_empty(),
        "{references}"
    );
    assert_eq!(
        references["tests"][0]["sites"][0]["role"], "test",
        "{references}"
    );
}

/// #1562: what the core keeps of an app assignment. A read stopped at its deadline keeps
/// nothing, so the next read computes it; a computed assignment is kept; a failure the
/// revision repeats is kept and answered without computing again. A stop, a deadline or
/// contention is never kept, even over a cause that would repeat.
#[test]
fn the_core_keeps_an_app_assignment_and_only_a_repeating_failure() {
    let (_state, _root, store) = published_single_app();
    let config = crate::rules::parse("version = 1\n[apps.server]\nroots = [\"src\"]\n").unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let build = || {
        response
            .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
            .unwrap()
    };
    let core = build();
    let stopped = EvidenceResponse::app_assignment_at(Some(&config), &core, &mut || {
        anyhow::bail!("deadline_exceeded: architecture projection")
    });
    assert!(stopped.is_err());
    assert!(core.app_part(Some(&config)).is_none());
    let (assignment, part) =
        EvidenceResponse::app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
    assert_eq!(assignment.apps().len(), part.apps.len());
    assert!(!part.modules.is_empty());
    // Kept: this read takes it although its own check would stop any computation.
    let (_, kept) = EvidenceResponse::app_assignment_at(Some(&config), &core, &mut || {
        anyhow::bail!("deadline_exceeded: architecture projection")
    })
    .unwrap();
    assert!(Arc::ptr_eq(&part, &kept));
    // A core of another rules file keeps and answers none of it.
    assert!(core.app_part(None).is_none());

    let failed = build();
    failed.remember_app_part(
        Some(&config),
        Err(architecture_core::CoreFailure::of(&anyhow::anyhow!(
            "bounded_work: rules selection budget"
        ))),
    );
    let error = EvidenceResponse::app_assignment_at(Some(&config), &failed, &mut || {
        panic!("a kept failure computes nothing")
    })
    .err()
    .unwrap();
    assert!(error.to_string().starts_with("bounded_work"), "{error:#}");

    let integrity = || anyhow::Error::from(SelectedIntegrity("corrupt".into()));
    assert!(keeps_app_failure(&integrity()));
    assert!(keeps_app_failure(&anyhow::anyhow!("bounded_work: budget")));
    assert!(!keeps_app_failure(
        &integrity().context("cancelled: architecture build stopped")
    ));
    assert!(!keeps_app_failure(
        &integrity().context("deadline_exceeded: architecture projection")
    ));
    assert!(!keeps_app_failure(&anyhow::Error::from(
        crate::store::topology::StorageBusy
    )));
    assert!(!keeps_app_failure(&anyhow::anyhow!("store_unavailable: x")));
}

/// #1569, slice 3: a proved nested workspace is an app of the effective inventory, so an axum
/// route in it and a `reqwest` call to it from the outer app are one `interfaces[]` pair, and
/// `trellis_endpoints` lists the route under the nested app's `app` filter. `rules for` finds
/// the nested app from the head's manifests alone.
#[test]
fn a_nested_app_serves_an_interface_pair_and_its_endpoints() {
    let state = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    write(
        dir,
        "Cargo.toml",
        "[package]\nname = \"outer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nreqwest = \"0.12\"\n",
    );
    write(
        dir,
        "src/main.rs",
        "use reqwest::Client;\nasync fn call(client: &Client) { client.get(\"/health\").send().await; }\nfn main() {}\n",
    );
    write(
        dir,
        "inner/Cargo.toml",
        "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[dependencies]\naxum = \"0.7\"\n",
    );
    write(dir, "inner/src/main.rs", SERVER);
    let store = publish(&state, dir);
    let config = crate::rules::parse("version = 1\n").unwrap();
    let response = store.evidence_response().unwrap();
    let pin = response.selected_pin(None).unwrap();
    let core = response
        .architecture_core_at(pin, Some(&config), false, &mut || Ok(()), &|_| {})
        .unwrap();
    let (_, part) =
        EvidenceResponse::app_assignment_at(Some(&config), &core, &mut || Ok(())).unwrap();
    let names: Vec<&str> = part.apps.iter().map(|app| app.name.as_str()).collect();
    assert_eq!(names, ["outer", "inner"]);
    let layers: BTreeMap<&str, Option<&str>> = part
        .layers
        .iter()
        .map(|(path, layer)| (path.as_str(), layer.as_deref()))
        .collect();
    let scope = crate::rules::AppScope::new(&config, &part.apps);
    let pairs =
        crate::interfaces::project(core.interfaces().unwrap(), &scope, &layers, &mut || Ok(()))
            .unwrap()
            .summary();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(
        (&pairs[0]["client"], &pairs[0]["server"]),
        (&serde_json::json!("outer"), &serde_json::json!("inner")),
        "{pairs:?}"
    );
    let arguments = serde_json::json!({"app": "inner"});
    let parsed = EvidenceResponse::architecture_arguments("endpoints", &arguments).unwrap();
    let answer = response
        .architecture_response_at(
            "endpoints",
            &arguments,
            &parsed,
            Some(&config),
            &core,
            &mut || Ok(()),
        )
        .unwrap();
    let endpoints = answer["endpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1, "{answer}");
    assert!(endpoints[0].to_string().contains("/health"), "{answer}");
    // `rules for` reads the head's manifests, with no core.
    let manifests = response.head_manifests(&mut || Ok(())).unwrap();
    let facts = [crate::rules::PathFacts {
        path: "inner/src/main.rs".into(),
        stored: None,
    }];
    let answer = crate::rules::rules_for(
        &crate::rules::parse("version = 1\n[layers.all]\norder = 1\npaths = [\"**\"]\n").unwrap(),
        &facts,
        &manifests,
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(answer["paths"][0]["layer"]["name"], "inner");
}

/// Review of #1634: `rules for` reads the head's retained inputs only after their stored
/// length passes the architecture read's bound, and decodes only `Cargo.toml` files.
#[test]
fn head_manifests_are_bounded_before_they_are_read_and_cargo_only() {
    let (_state, _root, store) = published(true);
    let response = store.evidence_response().unwrap();
    let manifests = response.head_manifests(&mut || Ok(())).unwrap();
    let paths: Vec<&str> = manifests.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "Cargo.toml",
            "crates/alpha/Cargo.toml",
            "tools/loose/Cargo.toml"
        ]
    );
    let _limits =
        crate::store::ArchitectureByteLimits::set_for_tests(crate::store::ArchitectureByteLimits {
            document: 1024,
            stored: 16,
        });
    let error = response.head_manifests(&mut || Ok(())).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("bounded_work: architecture stored total"),
        "{error:#}"
    );
}

/// Review of #1634: keeping an app's rows checks every row against the assignment's shared
/// index, so a stop during a long list stops the read.
#[test]
fn rows_kept_for_an_app_are_checked_one_by_one() {
    let config =
        crate::rules::parse("version = 1\n[layers.a]\norder = 1\npaths = [\"a/**\"]\n").unwrap();
    let apps = vec![crate::apps::App::detected(
        "x".into(),
        crate::apps::AppKind::Cargo,
        "a/Cargo.toml",
        Vec::new(),
    )];
    let layers = BTreeMap::from([("a/x.rs".to_owned(), Some("a".to_owned()))]);
    let assignment = crate::rules::AppAssignment::of(Some(&config), apps, layers);
    let row = serde_json::json!({"rule":"$layers","sourceLayer":"a","destinationLayer":"a",
        "target":{"path":"a/x.rs"}});
    let payload = || {
        serde_json::json!({"instances":[row.clone(), row.clone(), row.clone()],"testOnly":[],
            "unassigned":[{"path":"a/x.rs"}]})
    };
    let named = BTreeSet::from([0]);
    let mut checks = 0;
    let mut kept = payload();
    EvidenceResponse::check_rows_in(&mut kept, &assignment, &named, &mut || {
        checks += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(kept["instances"].as_array().unwrap().len(), 3);
    assert_eq!(kept["unassigned"].as_array().unwrap().len(), 1);
    assert!(checks >= 4, "{checks}");
    let mut calls = 0;
    let stopped = EvidenceResponse::check_rows_in(&mut payload(), &assignment, &named, &mut || {
        calls += 1;
        anyhow::ensure!(calls < 2, "deadline_exceeded: stop");
        Ok(())
    });
    assert!(stopped.is_err());
}

/// #1634 review (#1584 with #1569): Explore's checker context lists a nested app's implicit
/// layer as `rules check` and `rules for` see it: its membership and app, and the
/// configured dependency into it, allowed only when the source's authored app declares
/// `may_use`. The added pair is a candidate under the same per-pair bound.
#[test]
fn explore_context_lists_a_nested_apps_implicit_layer() {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"outer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ninner = { path = \"inner\" }\n",
        ),
        ("src/lib.rs", "pub fn shared() {}\n"),
        (
            "inner/Cargo.toml",
            "[package]\nname = \"inner\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        ),
        ("inner/src/lib.rs", "pub fn run() {}\n"),
    ];
    let plain = "version=1\n[apps.core]\nroots=['src']\n[layers.all]\napp='core'\norder=1\npaths=['src/**']\n";
    let declared = "version=1\n[apps.core]\nroots=['src']\nmay_use={ inner = ['inner'] }\n[layers.all]\napp='core'\norder=1\npaths=['src/**']\n";
    for (rules, allowed) in [(plain, false), (declared, true)] {
        let (_state, _root, store) = explore_fixture(&files, Some(rules));
        let context = captured_context(&store);
        let names: Vec<&str> = context
            .layers()
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        assert_eq!(names, ["all", "inner"]);
        let inner = &context.layers()[1];
        let app = context.apps()["items"]
            .as_array()
            .unwrap()
            .iter()
            .position(|app| app["name"] == "inner")
            .unwrap();
        assert_eq!(inner.apps, [app]);
        let member = context
            .memberships()
            .iter()
            .find(|member| member.document.path == "inner/src/lib.rs")
            .unwrap();
        assert_eq!((member.layer, member.app), (Some(1), Some(app)));
        let from_all = context
            .dependencies(Some(0), None, usize::MAX, &mut || Ok(()))
            .unwrap();
        let into_inner: Vec<_> = from_all
            .iter()
            .filter(|pair| pair.destination == 1)
            .collect();
        assert_eq!(into_inner.len(), usize::from(allowed), "{rules}");
        if allowed {
            assert_eq!(into_inner[0].destination_app, Some(app));
        }
        // The nested app declares no `may_use`: nothing of it reaches the root layer.
        let from_inner = context
            .dependencies(Some(1), None, usize::MAX, &mut || Ok(()))
            .unwrap();
        assert!(
            from_inner.iter().all(|pair| pair.destination == 1),
            "{from_inner:?}"
        );
        // Two candidates from `all` (its own layer and `inner`) plus its rows: one short of
        // that fails typed.
        let work = 2 + from_all.len();
        context
            .dependencies(Some(0), None, work, &mut || Ok(()))
            .unwrap();
        let error = context
            .dependencies(Some(0), None, work - 1, &mut || Ok(()))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "bounded_work: configured dependency rows"
        );
    }
}
