#!/usr/bin/env python3
"""Run the registered ranked-metrics foundation and its affected callers."""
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
            "scopes",
            "scores_and_population",
            "ordering",
            "threshold_counts_pages",
            "partial_files",
            "prepared_equivalence",
            "corruption_is_atomic",
            "validation",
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
    ],
    "trellis::http": [
        "metrics_http::metrics_http_ordinary_and_top_cognitive_preserved",
        "metrics_http::metrics_ranked_runtime_apps_pins_and_rules",
        "metrics_http::metrics_ranked_runtime_fences_and_failures",
    ],
}


def main():
    if os.environ.get("RUSTUP_TOOLCHAIN"):
        raise SystemExit("Use rust-toolchain.toml, not RUSTUP_TOOLCHAIN")
    env = {key: value for key, value in os.environ.items() if not key.startswith("TRELLIS_")}

    def run(argv, **kwargs):
        print("+", " ".join(argv), flush=True)
        return subprocess.run(argv, cwd=ROOT, env=env, shell=False, check=True, **kwargs)

    run(["./tools/verify", "--lane", "lint"])
    listing = run(
        ["cargo", "nextest", "list", *COMMON, "--message-format", "json",
         "--lib", "--test", "core", "--test", "daemon", "--test", "http"],
        capture_output=True, text=True,
    )
    suites = json.loads(listing.stdout)["rust-suites"]
    for binary, names in REQUIRED.items():
        tests = suites[binary]["testcases"]
        for name in names:
            test = tests.get(name)
            if test is None or test["ignored"] or test["filter-match"]["status"] != "matches":
                raise SystemExit(f"Required test is not registered and selected: {binary} {name}")
    for target, expression in [
        (["--lib"], "test(metrics)|test(architecture_read)"),
        (["--test", "core"], "test(metrics)|test(architecture_)|test(apps::)"),
        (["--test", "daemon"], "test(metrics)"),
        (["--test", "http"], "test(metrics)|test(architecture_)"),
    ]:
        run(["cargo", "nextest", "run", *COMMON, *target, "-E", expression, "--no-tests=fail"])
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
