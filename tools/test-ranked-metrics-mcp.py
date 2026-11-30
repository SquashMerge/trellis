#!/usr/bin/env python3
"""Check the native ranked MCP adapter and its closed wire inventories."""
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parent.parent
COMMON = ["--locked", "--features", "test-support"]
REQUIRED = {
    "trellis": [
        "mcp::tools::tests::metrics_ranked_validation",
        "mcp::metrics::tests::metrics_ranked_frame_fit",
        "mcp::metrics::tests::metrics_ranked_frame_fit_preserves_fixed_metadata",
    ],
    "trellis::mcp": [
        "metrics_ranked::metrics_ranked_validation",
        "metrics_ranked::metrics_ranked_apps_at_pin",
        "metrics_ranked::metrics_ranked_lifecycle",
        "metrics_ranked::metrics_ranked_lifecycle_building_and_retry",
    ],
    "trellis::semantic": [
        "semantic_batch_store::real_typescript_bindings_show_in_query_mcp_status_and_methods",
        "semantic_batch_store::every_advertised_mcp_tool_matches_the_catalog_on_real_imports",
    ],
}


def main():
    if os.environ.get("RUSTUP_TOOLCHAIN"):
        raise SystemExit("Use rust-toolchain.toml, not RUSTUP_TOOLCHAIN")
    env = {key: value for key, value in os.environ.items() if not key.startswith("TRELLIS_")}

    def run(argv, **kwargs):
        print("+", " ".join(argv), flush=True)
        return subprocess.run(argv, cwd=ROOT, env=env, shell=False, check=True, **kwargs)

    run(["npm", "ci", "--prefix", "tests/mcp"])
    # The lint lane's exact commands, without invoking the repository-wide verifier.
    run(["cargo", "fmt", "--all", "--", "--check"])
    run(["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"])
    run(["cargo", "clippy", "--locked", "--all-targets", "--features", "test-support",
         "--", "-D", "warnings"])
    listing = run(
        ["cargo", "nextest", "list", *COMMON, "--message-format", "json",
         "--lib", "--test", "mcp", "--test", "daemon", "--test", "semantic"],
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
    for target, expression in [
        (["--lib"], "test(mcp::)"),
        (["--test", "mcp"], None),
        (["--test", "daemon"], "test(daemon_mcp::)"),
        (["--test", "semantic"],
         "test(real_typescript_bindings_show_in_query_mcp_status_and_methods)|"
         "test(every_advertised_mcp_tool_matches_the_catalog_on_real_imports)"),
    ]:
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
