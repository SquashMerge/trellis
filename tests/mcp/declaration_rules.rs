#![cfg(feature = "test-support")]
//! #1269: Cargo dependency-declaration instances through the daemon-socket MCP session.
//! `trellis_rules_check` lists a declared, never imported package as a `$declarations`
//! deviation, `trellis_rules_explain` selects it by its destination and carries the package's
//! manifest evidence, and `trellis_rules_diff` reports a declaration added since the base as new.
//! Every answer is validated against its catalog schema.
use crate::mcp_protocol::{
    architecture_built, classic_session, modern, next_reply, published_inactive_checkout, tool,
    validate_structured_content,
};
use crate::rules_diff::republish;
use serde_json::{Value, json};
use std::{fs, io::Write};
use trellis::daemon::registry::CheckoutRegistry;

const RULES: &str = "version = 1\n[external_policy]\ndeny = [{ language = \"rust\", package = \"axum\", stdlib = false, declarations = true }]\n";
const ROOT: &str = "[workspace]\nmembers = [\"crates/*\"]\n";
const APP: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const LIB: &str = "crates/app/src/lib.rs";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declarations_check_explain_and_diff_with_their_package_destination() {
    let temp = tempfile::tempdir().unwrap();
    let (identity, topology) = published_inactive_checkout(
        temp.path(),
        &[
            ("Cargo.toml", ROOT),
            ("crates/app/Cargo.toml", APP),
            (LIB, "pub fn run() {}\n"),
            (".trellis/rules.toml", RULES),
        ],
    );
    let base = {
        let store = trellis::testing::retry_admission(|| {
            trellis::store::Store::open_for_tests(temp.path(), &identity.root)
        });
        store.index_baseline().unwrap()
    };
    // The member declares axum and never imports it.
    fs::write(
        identity.root.join("crates/app/Cargo.toml"),
        format!("{APP}[dependencies]\naxum = \"0.7\"\n"),
    )
    .unwrap();
    let head = republish(temp.path(), &identity.root);
    let mut registry = CheckoutRegistry::with_roots(topology);
    registry.attach_launch(1269, &identity).unwrap();
    let registry = std::sync::Arc::new(tokio::sync::Mutex::new(registry));
    architecture_built(&registry, &identity).await;
    let (mut client, mut reader, session) = classic_session(&identity, &registry, 1269, None);
    let mut structured = Vec::new();
    let mut next = 0;
    let mut ask = |name: &str, arguments: Value| -> Value {
        // A diff's base is an older revision built on request: retry `building`.
        loop {
            next += 1;
            let frame = modern(
                json!(next),
                "tools/call",
                json!({"name":name,"arguments":arguments}),
            );
            writeln!(client, "{frame}").unwrap();
            let reply = next_reply(&mut reader);
            let envelope = reply["result"]["structuredContent"].clone();
            structured.push(json!({"name":name,"structuredContent":envelope}));
            if envelope["error"]["code"] == "building" {
                std::thread::sleep(std::time::Duration::from_millis(250));
                continue;
            }
            tool(&reply, None, true);
            return envelope["data"].clone();
        }
    };
    let checked = ask(
        "trellis_rules_check",
        json!({"schemaVersion":1,"status":["deviates"]}),
    );
    assert_eq!(checked["counts"]["deviates"], 1, "{checked}");
    let row = &checked["instances"][0];
    assert_eq!(row["rule"], "$declarations", "{checked}");
    assert_eq!(row["target"]["path"], LIB);
    assert_eq!(row["destination"]["kind"], "externalPackage");
    assert_eq!(row["destination"]["package"], "axum");
    assert_eq!(row["evidence"], json!([]));
    assert_eq!(row["omittedEvidence"], 0);
    // Nothing is omitted, so check points to no further call.
    assert!(row.get("nextCall").is_none(), "{row}");
    // 6. Explain carries the destination, and the package's manifest evidence.
    let explained = ask(
        "trellis_rules_explain",
        json!({"schemaVersion":1,"rule":"$declarations","target":row["target"],
            "destination":row["destination"]}),
    );
    let rows = explained["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{explained}");
    assert_eq!(rows[0]["destination"], row["destination"]);
    let packages = explained["externalPackages"].as_array().unwrap();
    assert_eq!(packages.len(), 1, "{explained}");
    assert_eq!(packages[0]["identity"], row["destination"]);
    let evidence = &packages[0]["evidence"][0];
    assert_eq!(evidence["kind"], "manifest");
    assert_eq!(evidence["path"], "crates/app/Cargo.toml");
    assert_eq!(evidence["section"], "dependencies");
    assert_eq!(evidence["key"], "axum");
    assert_eq!(evidence["versionConstraint"], "0.7");
    // The diff reports the declaration added since the base as new; its hint explains it.
    let diff = ask(
        "trellis_rules_diff",
        json!({"schemaVersion":1,"base":serde_json::to_value(base).unwrap()}),
    );
    assert_eq!(diff["counts"]["new"], 1, "{diff}");
    let change = &diff["new"][0];
    assert_eq!(change["rule"], "$declarations");
    assert_eq!(change["source"]["path"], LIB);
    assert_eq!(change["destination"]["package"], "axum");
    let arguments = change["nextCall"]["arguments"].clone();
    assert_eq!(arguments["destination"], row["destination"]);
    assert_eq!(
        arguments["expectedBasis"],
        serde_json::to_value(head).unwrap()
    );
    let explained = ask("trellis_rules_explain", arguments);
    assert_eq!(explained["instances"].as_array().unwrap().len(), 1);
    drop(ask);
    validate_structured_content(&structured);
    drop(reader);
    drop(client);
    session.join().unwrap().unwrap();
}
