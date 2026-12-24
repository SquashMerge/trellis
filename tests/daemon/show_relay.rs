#![cfg(feature = "test-support")]
//! `trellis_show` on the `preview` set (#1869) through the real relay and daemon.
use crate::daemon_mcp::stop_fixture_daemon;
use crate::text_results::{Cleanup, Peer, index};
use serde_json::{Value, json};
use std::fs;

/// The relay passes its tool set on, and again when it reconnects, so a call that selects a
/// checkout keeps the retargeted contract.
#[test]
fn preview_shows_a_selected_workspace_through_the_relay_and_after_a_reconnect() {
    let home = tempfile::tempdir().unwrap();
    let _cleanup = Cleanup(home.path());
    let [launch, selected] = ["launch", "selected"].map(|name| {
        let root = home.path().join(name);
        // Selecting a checkout asks Git for its common directory.
        let git = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .arg(&root)
            .status();
        assert!(git.unwrap().success());
        fs::write(root.join(format!("{name}.js")), "function f() {}\n").unwrap();
        root.canonicalize().unwrap()
    });
    index(home.path(), &selected);
    let mut peer = Peer::start(home.path(), &launch, &["--tools", "preview"], false);
    let mut show = || {
        let arguments = json!({"schemaVersion":1,"target":"selected.js","line":1,
            "workspace":selected});
        let reply: Value =
            serde_json::from_slice(&peer.settled("trellis_show", &arguments)).unwrap();
        let answer = &reply["result"]["structuredContent"];
        assert_eq!(answer["data"]["outcome"], "no_viewer", "{reply}");
        assert_eq!(answer["workspace"], json!(selected), "{reply}");
    };
    show();
    stop_fixture_daemon(home.path());
    show();
}
