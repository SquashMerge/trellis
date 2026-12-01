//! Opt-in OTLP span export of producer runs (#1442): a manual `producer run` of the test stub
//! exports one producer-run span and the import request it queued, in fixed labels.
#![cfg(feature = "test-support")]
use crate::otlp::{Collector, SpanRecord};
use crate::producer_run::{STUB, World, reply};

fn named<'a>(spans: &'a [SpanRecord], name: &str) -> Option<&'a SpanRecord> {
    spans.iter().find(|span| span.name == name)
}

#[test]
fn a_producer_run_exports_its_run_and_import_spans() {
    let collector = Collector::start();
    let world = World::with_env(
        &[],
        &[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.endpoint.as_str()),
            ("OTEL_BSP_SCHEDULE_DELAY", "50"),
        ],
    );
    world.emitting();
    let args = world.run_args(&[]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = world.producer("run", &args);
    assert_eq!(reply(&output)["outcome"], "imported", "{}", reply(&output));

    let spans = collector.wait_for("producer run and import spans", |spans| {
        named(spans, "trellis.producer.run").is_some()
            && named(spans, "trellis.semantic_import").is_some()
    });
    let run = named(&spans, "trellis.producer.run").unwrap();
    assert_eq!(run.process(), Some("daemon"));
    assert_eq!(run.label("trellis.producer"), Some(STUB));
    assert_eq!(
        run.label("trellis.producer.trust_profile"),
        Some("restricted")
    );
    assert_eq!(run.label("trellis.producer.origin"), Some("manual"));
    assert_eq!(run.label("trellis.producer.result"), Some("imported"));
    assert_eq!(run.label("trellis.outcome"), Some("ok"));
    assert!(run.end > run.start);
    let import = named(&spans, "trellis.semantic_import").unwrap();
    assert_eq!(import.label("trellis.trigger"), Some("request"));
    assert_eq!(import.label("trellis.outcome"), Some("ok"));
    // The fixture's own `trellis index` was a queued index request too.
    assert!(spans.iter().any(|span| span.name == "trellis.index"
        && span.label("trellis.trigger") == Some("request")
        && span.label("trellis.index.mode").is_some()));
    // No path of the checkout or its state reaches the collector.
    let root = world.checkout.root.to_str().unwrap().to_owned();
    let home = world.checkout.home.to_str().unwrap().to_owned();
    for export in collector.exports() {
        for needle in [&root, &home] {
            assert!(
                !export
                    .body
                    .windows(needle.len())
                    .any(|window| window == needle.as_bytes()),
                "an export carries {needle:?}"
            );
        }
    }
}
