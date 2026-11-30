#!/usr/bin/env python3
"""Verify the standalone ranked CLI/daemon slice and ordinary metrics callers."""
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
COMMON = ["--locked", "--features", "test-support"]
REQUIRED = {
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
            "cli_output",
            "cli_validation",
            "invalid_before_activation",
            "fences_and_failures",
            "root_fence",
        ]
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
         "--bin", "trellis", "--test", "daemon"],
        capture_output=True, text=True,
    )
    suites = json.loads(listing.stdout)["rust-suites"]
    for binary, names in REQUIRED.items():
        tests = suites[binary]["testcases"]
        for name in names:
            test = tests.get(name)
            if test is None or test["ignored"] or test["filter-match"]["status"] != "matches":
                raise SystemExit(f"Required test is not registered and selected: {binary} {name}")
    for target in [["--bin", "trellis"], ["--test", "daemon"]]:
        run(["cargo", "nextest", "run", *COMMON, *target,
             "-E", "test(metrics)", "--no-tests=fail"])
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
