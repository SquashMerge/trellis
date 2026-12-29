//! Integration tests: producer orchestration: plans, runs, pickup, triggers, GC and real-producer end-to-end.
//!
//! Each former `tests/<name>.rs` crate is a module here, so one binary links
//! the library once. nextest still runs every test in its own process.

#[cfg(feature = "test-support")]
#[path = "../support/callees.rs"]
mod callees;
#[path = "../support/child.rs"]
mod child;
#[path = "../common/mod.rs"]
mod common;
// Only test-support modules use these helpers, which need its hooks.
#[cfg(feature = "test-support")]
#[path = "../support/otlp_collector.rs"]
mod otlp;
#[cfg(feature = "test-support")]
#[path = "../support/real_producers.rs"]
mod real;
#[cfg(feature = "test-support")]
#[path = "../support/semantic_batch.rs"]
mod semantic_batch_support;
#[cfg(feature = "test-support")]
#[path = "../support/producer.rs"]
mod support;

#[cfg(feature = "test-support")]
mod package_projects_e2e;
#[cfg(feature = "test-support")]
mod package_projects_raw;
mod producer_auto;
mod producer_build_data;
mod producer_delta;
mod producer_doctor;
mod producer_e2e;
mod producer_e2e_java;
mod producer_e2e_resident;
mod producer_e2e_resident_java;
mod producer_e2e_resident_pyrefly;
mod producer_e2e_resident_rust;
mod producer_e2e_rust;
mod producer_events_hook;
mod producer_exec;
mod producer_gc;
mod producer_in_checkout;
mod producer_nested;
mod producer_pickup;
mod producer_pickup_import;
mod producer_plan;
mod producer_profiles;
mod producer_resident;
mod producer_resident_delta;
mod producer_resident_java;
mod producer_resident_pyrefly;
mod producer_resident_rust;
mod producer_run;
mod producer_spawn_inventory;
mod producer_telemetry;
mod producer_triggers;
#[cfg(feature = "test-support")]
mod workspace_links_e2e;
#[cfg(feature = "test-support")]
mod workspace_links_plan;
#[cfg(feature = "test-support")]
mod workspace_links_raw;
