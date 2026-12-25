//! Integration tests: MCP protocol and graph-query surfaces.
//!
//! Each former `tests/<name>.rs` crate is a module here, so one binary links
//! the library once. nextest still runs every test in its own process.

#[path = "../support/child.rs"]
mod child;
// Only test-support modules use these helpers, which need its hooks.
#[cfg(feature = "test-support")]
#[path = "../common/graph_fixtures.rs"]
mod graph_fixtures;
#[cfg(feature = "test-support")]
#[path = "../support/semantic_batch.rs"]
mod semantic_batch_support;

mod apps;
mod apps_endpoints;
mod attribute_strings;
mod build_failure;
mod call_paging;
mod declaration_rules;
mod explore_candidate_labels;
mod explore_catalog;
mod explore_classic_parity;
mod explore_detail;
mod explore_full_frame;
mod explore_glob_reexports;
mod explore_module_paths;
mod explore_oracle;
mod explore_paging;
mod explore_parity;
mod explore_reexports;
mod explore_replay;
mod explore_resolution;
mod explore_restore;
mod explore_row_bytes;
mod explore_rules;
mod explore_rules_edits;
mod explore_rust_items;
mod explore_short;
mod explore_structure;
mod graph_closures;
mod graph_query;
mod graph_query_store;
mod graph_query_store_filters;
mod list_status;
mod mcp_protocol;
mod metrics_ranked;
mod metrics_ranked_parity;
mod navigation_resolved;
mod output_envelopes;
mod probe_memo;
mod producer_calls;
mod reference_completeness;
mod reference_paging;
mod removed_tool_names;
mod rules_diff;
mod rules_for;
mod rules_revisions;
mod rust_module_paths;
mod sequence_callbacks;
mod sequence_columns;
mod sequence_incidental;
mod sequence_match_order;
mod show;
mod target_search;
mod unassigned_rules;
