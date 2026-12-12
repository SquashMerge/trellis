#!/usr/bin/env python3
"""Sequential deterministic proof checks. External acquisitions are collected, never run."""

import argparse
import os
from pathlib import Path
import pwd
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
CARGO = ["cargo", "test", "--locked", "--features", "test-support"]
PREFIX = "compact_join_1663_"
REQUIRED = {
    "lib": [
        "scip_raw::compact_decode_tests::" + PREFIX + name
        for name in ("decode_documents", "decode_context", "decode_skip_priors", "decode_budget_replay", "decode_collisions")
    ] + ["semantic_batch::testing::" + PREFIX + "export_bindings"],
    "semantic": [
        module + "::" + PREFIX + name
        for module, name in (
            ("semantic_batch_store", "artifact_aggregates"),
            ("semantic_batch_store", "scoped_sharing"),
            ("semantic_batch_queue", "java_multicapture"),
            ("semantic_delta_import", "1466_exactness"),
        )
    ],
    "producer": ["producer_e2e_resident::" + PREFIX + name for name in (
        "git_binding", "acquisition_boundary",
    )],
}
EXTERNAL = {
    "lib": ["semantic_batch::testing::" + PREFIX + name for name in (
        "pin_selected_full", "export_selected_full", "compare_stored_bundle",
    )],
    "producer": [
        module + "::" + PREFIX + name
        for module, name in (
            ("producer_e2e_resident_rust", "rust_stored_proof"),
            ("producer_e2e_resident_rust", "trellis_first_full"),
            ("producer_e2e_resident", "typescript_stored_proof"),
            ("producer_e2e_resident_pyrefly", "pyrefly_stored_proof"),
            ("producer_e2e_resident_java", "java_stored_proof"),
        )
    ],
}


def run(argv, capture=False):
    print("+", " ".join(argv), flush=True)
    return subprocess.run(
        argv, cwd=ROOT, check=True, text=True,
        stdout=subprocess.PIPE if capture else None,
    )


def suite_args(suite):
    return ["--lib"] if suite == "lib" else ["--test", suite]


def collect(suite, selector, ignored=False):
    argv = CARGO + suite_args(suite) + [selector, "--", "--list", "--exact"]
    if ignored:
        argv.append("--ignored")
    listing = run(argv, capture=True).stdout
    if listing.splitlines().count(selector + ": test") != 1:
        raise RuntimeError(f"expected exactly one collected test: {selector}\n{listing}")


def focused(suite, selector, exact=False):
    listing = run(
        CARGO + suite_args(suite) + [selector, "--", "--list"] +
        (["--exact"] if exact else []),
        capture=True,
    ).stdout
    tests = [line for line in listing.splitlines() if line.endswith(": test")]
    if not tests:
        raise RuntimeError(f"zero tests collected: {suite} {selector}")
    executed = run(CARGO + suite_args(suite) + [selector, "--", "--test-threads=1"] +
        (["--exact"] if exact else []), capture=True)
    print(executed.stdout, end="", flush=True)
    counts = re.findall(r"test result: ok\. (\d+) passed;", executed.stdout)
    if not counts or not any(int(count) > 0 for count in counts):
        raise RuntimeError(f"zero passing tests executed: {suite} {selector}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=["decode"])
    parser.parse_args()
    if not os.environ.get("MIMIR_HEAVY_LOCK_HELD"):
        parser.error("run under the shared heavy lease (do not nest leases)")
    target = os.environ.get("CARGO_TARGET_DIR")
    if not target or not Path(target).is_absolute() or "1663" not in Path(target).resolve().parts:
        parser.error("an explicit absolute issue-scoped CARGO_TARGET_DIR is required")
    if Path(os.environ["HOME"]).resolve() == Path(pwd.getpwuid(os.getuid()).pw_dir).resolve():
        parser.error("a private HOME is required")
    for suite, selectors in REQUIRED.items():
        for selector in selectors:
            collect(suite, selector)
    for suite, selectors in EXTERNAL.items():
        for selector in selectors:
            collect(suite, selector, ignored=True)
    run(["sh", "tools/verify", "--lane", "lint"])
    for suite, selectors in REQUIRED.items():
        for selector in selectors:
            focused(suite, selector, exact=True)
    for suite, selector in (
        ("lib", "scip_raw::"),
        ("lib", "semantic_batch::staging_tests::"),
        ("lib", "semantic_join_inputs_tests::"),
        ("scip_decoding_properties", ""),
        ("semantic", "semantic_batch_store::staged_and_memory_join_stores_produce_identical_publications"),
        ("semantic", "semantic_batch_queue::precommit_sql_fault_leaves_prior_head_and_retry_publishes_once"),
        ("semantic", "semantic_delta_import::a_delta_equals_a_full_import_at_the_same_capture"),
        ("producer", "producer_run::"),
        ("producer", "producer_spawn_inventory::"),
    ):
        focused(suite, selector)


if __name__ == "__main__":
    try:
        main()
    except (subprocess.CalledProcessError, RuntimeError) as error:
        if isinstance(error, subprocess.CalledProcessError) and error.stdout:
            print(error.stdout, end="", file=sys.stderr)
        print(f"verify-1663: {error}", file=sys.stderr)
        sys.exit(error.returncode if isinstance(error, subprocess.CalledProcessError) else 1)
