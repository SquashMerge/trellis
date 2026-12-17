//! Integration tests: Store, views, metrics, rules, search and language behavior.
//!
//! Each former `tests/<name>.rs` crate is a module here, so one binary links
//! the library once. nextest still runs every test in its own process.

#[path = "../support/child.rs"]
mod child;
#[path = "../common/mod.rs"]
mod common;
// Only test-support modules use these helpers, which need its hooks.
#[cfg(feature = "test-support")]
#[path = "../support/architecture_incremental.rs"]
mod architecture_incremental_support;
#[cfg(feature = "test-support")]
#[path = "../common/graph_fixtures.rs"]
mod graph_fixtures;
#[cfg(feature = "test-support")]
#[path = "../support/semantic_batch.rs"]
mod semantic_batch_support;
#[cfg(feature = "test-support")]
#[path = "../support/producer.rs"]
mod support;

mod access_rules;
mod apps;
mod architecture_external;
mod architecture_semantic;
mod architecture_store;
mod architecture_view;
mod behavior;
mod centralize;
mod classes;
mod dependencies;
mod dependency_declarations;
mod dependency_links;
mod file_tree;
mod files_view_store;
mod interfaces;
mod java_behavior;
mod js_dynamic_imports;
mod js_external_packages;
mod js_workspaces;
mod metrics;
mod metrics_oracle;
#[cfg(feature = "test-support")]
mod metrics_ranked;
mod metrics_store;
mod nested_rules;
mod pins;
mod privacy;
mod python_behavior;
mod python_source_roots;
mod rules;
mod rules_starter_templates;
mod rust_behavior;
mod rust_member_packages;
mod rust_workspace_members;
mod search_card;
mod search_embed;
mod search_lexical;
mod search_model;
mod search_service;
mod search_store;
mod search_vectors;
mod sequence_pele_fixtures;
mod store;
mod synthetic_cohorts;
mod topology;
mod unassigned_rules;
