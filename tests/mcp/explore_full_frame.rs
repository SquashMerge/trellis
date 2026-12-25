#![cfg(feature = "test-support")]
//! #1699: a full-detail Explore page always advances. Near the 49,152-byte full-detail
//! frame, a one-row page that is cut by bytes carries the byte-cut labels and an
//! `over_budget` omission. A row that fits only without them must be refused as
//! `range_too_large`, never answered with zero rows and its own offset as `nextOffset`,
//! which a caller would follow forever.
//!
//! Each file has two lines: a comment of `width` U+0001 bytes (JSON writes each as six
//! bytes), and `pub fn f() {}` with a comment long enough that the second row costs more
//! than the cut's metadata. A first checkout measures how a reply grows with the width; a
//! second has a file every three units of width across the frame boundary, so both rows
//! fit, or only the first with the omission, or the first only without it, or not even
//! that, whatever the temporary path adds.
use crate::explore_catalog::{Checkout, Session, section};
use crate::graph_fixtures::{Publisher, Spec};
use serde_json::{Value, json};
use trellis::{
    mcp::catalog::ToolSet,
    store::topology::{TopologyRoots, WorkspaceIdentity},
};

/// The bytes a full-detail reply stays within on the wire, LF included.
const FULL_FRAME: usize = 49_152;

fn text(width: usize) -> String {
    format!(
        "// {}\npub fn f() {{}} // {}\n",
        "\u{1}".repeat(width),
        "x".repeat(600)
    )
}

/// A published checkout with one file per width, `src/p{index:03}.rs` (equal-length paths).
async fn checkout(widths: &[usize]) -> Checkout {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("checkout");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let identity = WorkspaceIdentity::discover(Some(&root), &root)
        .unwrap()
        .attach_marker()
        .unwrap();
    let mut files = vec![
        (
            "Cargo.toml".to_owned(),
            "[package]\nname = \"wide\"\nversion = \"0.1.0\"\n".to_owned(),
        ),
        (
            ".trellis/rules.toml".to_owned(),
            "version = 1\n[layers.core]\norder = 1\npaths = [\"src/**\"]\n".to_owned(),
        ),
    ];
    let mut lib = String::new();
    for (index, width) in widths.iter().enumerate() {
        lib.push_str(&format!("pub mod p{index:03};\n"));
        files.push((format!("src/p{index:03}.rs"), text(*width)));
    }
    files.push(("src/lib.rs".to_owned(), lib));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let mut publisher = Publisher::open(temp.path(), &root);
    publisher
        .store
        .mcp_prepare_virgin_queue_for_tests()
        .unwrap();
    publisher.publish(&Spec::new(&borrowed));
    drop(publisher);
    let topology =
        TopologyRoots::isolated_for_tests(temp.path().join("cache"), temp.path().join("data"));
    Checkout::published(temp, identity, topology).await
}

/// A full-detail `source` page of `src/p{index:03}.rs`, and its reply's bytes on the wire.
fn source(session: &mut Session, index: usize, limit: u64, offset: u64) -> (Value, usize) {
    session.explore_wire(json!({"schemaVersion":1,"kind":"file",
        "target":format!("src/p{index:03}.rs"),"aspects":["source"],"detail":"full",
        "limit":limit,"offset":offset}))
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    /// `limit:2` returns both lines.
    Whole,
    /// `limit:2` returns the first line, cut by bytes, and the continuation the second.
    Advances,
    /// The first line fits alone (`limit:1`) but not with the cut's metadata: refused.
    RefusedWithMetadata,
    /// The first line doesn't fit even alone: refused at `limit:1` too.
    RefusedAlone,
}

fn refused(answer: &Value) -> bool {
    answer["error"]["code"] == "range_too_large"
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_full_frame_pages_always_advance_at_the_boundary() {
    // How a reply grows with the width: about six bytes per U+0001.
    let (low, high) = (2_000, 3_000);
    let calibration = checkout(&[low, high]).await;
    let mut session = calibration.session(ToolSet::Default);
    let (_, low_bytes) = source(&mut session, 0, 1, 0);
    let (_, high_bytes) = source(&mut session, 1, 1, 0);
    drop(session);
    let slope = (high_bytes - low_bytes) as f64 / (high - low) as f64;
    assert!((5.5..13.0).contains(&slope), "{slope} bytes per width");
    // The width whose one-row `limit:1` reply is the whole frame, then a file every three
    // widths from 240 widths under it (where both rows fit) to 48 over it.
    let at_frame = low as f64 + (FULL_FRAME - low_bytes) as f64 / slope;
    let widths: Vec<usize> = (-80..=16)
        .map(|step| (at_frame + 3.0 * f64::from(step)) as usize)
        .collect();
    let boundary = checkout(&widths).await;
    let mut session = boundary.session(ToolSet::Default);

    let mut outcomes = Vec::new();
    for (index, width) in widths.iter().enumerate() {
        let (alone, alone_bytes) = source(&mut session, index, 1, 0);
        let (page, bytes) = source(&mut session, index, 2, 0);
        let outcome = if refused(&page) {
            if refused(&alone) {
                Outcome::RefusedAlone
            } else {
                let lines = &section(&alone, "source")["rows"];
                assert_eq!(lines.as_array().unwrap().len(), 1, "{width}: {alone}");
                assert!(alone_bytes <= FULL_FRAME, "{width}: {alone_bytes} B");
                Outcome::RefusedWithMetadata
            }
        } else {
            // Never an empty page that points at its own offset.
            assert!(bytes <= FULL_FRAME, "{width}: {bytes} B");
            let source_page = section(&page, "source");
            let rows = source_page["rows"].as_array().unwrap().len();
            if rows == 2 {
                assert!(source_page["page"]["nextOffset"].is_null(), "{width}");
                outcomes.push((Outcome::Whole, *width, alone_bytes));
                continue;
            }
            assert_eq!(rows, 1, "{width}: {source_page}");
            assert_eq!(source_page["page"]["nextOffset"], 1, "{width}");
            let omitted = page["data"]["omitted"].as_array().unwrap();
            assert!(
                omitted.contains(&json!({"aspect":"source","reason":"over_budget",
                    "offset":1,"count":1})),
                "{width}: {omitted:?}"
            );
            let (next, _) = source(&mut session, index, 2, 1);
            let next = section(&next, "source");
            assert_eq!(next["rows"].as_array().unwrap().len(), 1, "{width}: {next}");
            assert!(next["page"]["nextOffset"].is_null(), "{width}: {next}");
            Outcome::Advances
        };
        outcomes.push((outcome, *width, alone_bytes));
    }
    let report: Vec<String> = outcomes
        .iter()
        .map(|(outcome, width, bytes)| format!("{width}: {outcome:?} ({bytes} B alone)"))
        .collect();
    println!("{}", report.join("\n"));
    // Wider rows only move toward refusal, and the window holds all three outcomes,
    // the probe's gap (a row that fits only without the cut's metadata) included.
    assert!(
        outcomes.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "{report:#?}"
    );
    for wanted in [
        Outcome::Whole,
        Outcome::Advances,
        Outcome::RefusedWithMetadata,
        Outcome::RefusedAlone,
    ] {
        assert!(
            outcomes.iter().any(|(outcome, ..)| *outcome == wanted),
            "no {wanted:?}: {report:#?}"
        );
    }
}
