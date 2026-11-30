#!/usr/bin/env python3
"""Verify ranked metrics across the shared query, CLI, MCP and affected callers."""
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
COMMON = ["--locked", "--features", "test-support"]
REQUIRED = {
    "trellis::core": [
        f"metrics_ranked::metrics_ranked_{name}"
        for name in [
            "scopes", "scores_and_population", "ordering", "threshold_counts_pages",
            "partial_files", "prepared_equivalence", "corruption_is_atomic", "validation",
        ]
    ],
    "trellis": [
        "metrics_ranked::tests::metrics_ranked_ordering_every_tie_component",
        "metrics_ranked::tests::metrics_ranked_prepared_pin_and_completeness",
        "metrics_read::parallel_tests::metrics_documents_are_computed_concurrently",
        "metrics_read::parallel_tests::a_check_failure_on_a_worker_is_the_typed_result",
        "metrics_read::parallel_tests::a_document_over_the_read_ahead_budget_is_held_alone",
        "metrics_read::parallel_tests::read_ahead_counts_one_carried_document_at_a_chunk_boundary",
        "metrics_read::parallel_tests::ranked_metrics_parallel_worker_equivalence_and_order",
        "metrics_read::parallel_tests::ranked_metrics_worker_preserves_cancellation",
        "metrics_read::parallel_tests::ranked_metrics_bounded_read_ahead",
        "metrics_read::parallel_tests::metrics_consumers_stop_at_first_manifest_failure",
        "mcp::tools::tests::metrics_ranked_validation",
        "mcp::metrics::tests::metrics_ranked_frame_fit",
        "mcp::metrics::tests::metrics_ranked_frame_fit_preserves_fixed_metadata",
        "mcp::catalog::tests::real_failures_keep_their_bytes_and_validate_against_the_slim_schemas",
        "mcp::catalog::tests::exact_full_catalog_and_bounds",
        "mcp::catalog::tests::compacted_catalog_keeps_its_recovered_margin",
    ],
    "trellis::http": [
        "metrics_http::metrics_http_ordinary_and_top_cognitive_preserved",
        "metrics_http::metrics_ranked_runtime_apps_pins_and_rules",
        "metrics_http::metrics_ranked_runtime_fences_and_failures",
    ],
    "trellis::bin/trellis": [
        "daemon_main::metrics_request::metrics_request_tests::metrics_ranked_decoder_defaults",
        "daemon_main::metrics_request::metrics_request_tests::metrics_ranked_default_scope_work_budget",
        "daemon_main::metrics_request::metrics_request_tests::metrics_ranked_decoder_closed_fields_and_exact_numbers",
        "daemon_main::metrics_request::metrics_request_tests::role_selection_defaults_and_strict_daemon_option_validation",
        "daemon_main::metrics_request::metrics_request_tests::identifier_rules_are_shared_and_accept_both_source_set_forms",
    ],
    "trellis::daemon": [
        f"metrics_ranked::metrics_ranked_{name}"
        for name in [
            "cli_output", "cli_validation", "invalid_before_activation",
            "fences_and_failures", "root_fence",
        ]
    ],
    "trellis::mcp": [
        "metrics_ranked::metrics_ranked_validation",
        "metrics_ranked::metrics_ranked_apps_at_pin",
        "metrics_ranked::metrics_ranked_lifecycle",
        "metrics_ranked::metrics_ranked_lifecycle_building_and_retry",
        "metrics_ranked_parity::metrics_ranked_cli_parity",
    ],
    "trellis::semantic": [
        "semantic_batch_store::real_typescript_bindings_show_in_query_mcp_status_and_methods",
        "semantic_batch_store::every_advertised_mcp_tool_matches_the_catalog_on_real_imports",
    ],
}
SUITES = [
    (["--test", "core"], "test(metrics)|test(architecture_)|test(apps::)"),
    (["--test", "http"], "test(metrics)|test(architecture_)"),
    (["--bin", "trellis"], "test(metrics)"),
    (["--test", "daemon"], "test(metrics)|test(daemon_mcp::)"),
    (["--lib"], "test(metrics)|test(architecture_read)|test(mcp::)"),
    (["--test", "mcp"], None),
    (["--test", "semantic"],
     "test(real_typescript_bindings_show_in_query_mcp_status_and_methods)|"
     "test(every_advertised_mcp_tool_matches_the_catalog_on_real_imports)"),
]


def main():
    if os.environ.get("RUSTUP_TOOLCHAIN"):
        raise SystemExit("Use rust-toolchain.toml, not RUSTUP_TOOLCHAIN")
    env = {key: value for key, value in os.environ.items() if not key.startswith("TRELLIS_")}

    def run(argv, **kwargs):
        print("+", " ".join(argv), flush=True)
        return subprocess.run(argv, cwd=ROOT, env=env, shell=False, check=True, **kwargs)

    if env.get("MIMIR_HEAVY_LOCK_FILE") and not env.get("MIMIR_HEAVY_LOCK_HELD"):
        run(["sh", "tools/heavy_run.sh", sys.executable, str(Path(__file__).resolve())])
        return

    run(["npm", "ci", "--prefix", "tests/mcp"])
    run(["./tools/verify", "--lane", "lint"])
    listing = run(
        ["cargo", "nextest", "list", *COMMON, "--message-format", "json",
         "--lib", "--bin", "trellis", "--test", "core", "--test", "daemon",
         "--test", "http", "--test", "mcp", "--test", "semantic"],
        capture_output=True, text=True,
    )
    suites = json.loads(listing.stdout)["rust-suites"]
    for binary, names in REQUIRED.items():
        tests = suites[binary]["testcases"]
        for name in names:
            test = tests.get(name)
            if test is None or test["ignored"] or test["filter-match"]["status"] != "matches":
                raise SystemExit(f"Required test is not registered and selected: {binary} {name}")
    if not any(
        name.startswith("daemon_mcp::") and not test["ignored"]
        and test["filter-match"]["status"] == "matches"
        for name, test in suites["trellis::daemon"]["testcases"].items()
    ):
        raise SystemExit("No daemon_mcp tests registered and selected")
    for target, expression in SUITES:
        argv = ["cargo", "nextest", "run", *COMMON, *target]
        if expression is not None:
            argv.extend(["-E", expression])
        run([*argv, "--no-tests=fail"])
    run(["node", "--test", "tests/mcp-catalog-sdk.test.mjs", "tests/mcp-smoke.test.mjs"])
    run(["python3", "tools/amendments.py"])
    run(["python3", "tools/flaky-patterns.py"])


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        if error.stdout:
            print(error.stdout, file=sys.stderr)
        if error.stderr:
            print(error.stderr, file=sys.stderr)
        sys.exit(error.returncode)
