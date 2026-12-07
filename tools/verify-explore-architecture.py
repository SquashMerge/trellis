#!/usr/bin/env python3
"""Fail-fast, nonempty architecture exploration verification on the pinned toolchain."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parent.parent
ENV = os.environ.copy()
# Bound independent Cargo work and test harnesses on shared development hosts.
ENV["CARGO_BUILD_JOBS"] = "2"
ENV["RUST_TEST_THREADS"] = "2"
# The existing non-worktree fixture expects Git's single-line refusal (#1459).
# A TMPDIR on a separate mount otherwise adds a discovery postamble. Normalize
# discovery for test subprocesses; production still rejects multiline diagnostics.
ENV["GIT_DISCOVERY_ACROSS_FILESYSTEM"] = "1"
for key in (
    "TRELLIS_SEARCH_MODEL",
    "TRELLIS_SEARCH_BACKEND",
    "TRELLIS_INDEX_DIAGNOSTICS",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
):
    ENV.pop(key, None)

SUITES = (
    ("--lib", "architecture_read::"),
    ("--lib", "daemon::registry::"),
    ("--lib", "rules::"),
    ("--test", "mcp", "mcp_protocol::"),
    ("--test", "mcp", "apps_endpoints::"),
    ("--test", "mcp", "declaration_rules::"),
    ("--test", "mcp", "rules_for::"),
    ("--test", "mcp", "unassigned_rules::"),
    ("--test", "daemon", "daemon_registry::"),
    ("--test", "daemon", "daemon_mcp::"),
    ("--lib", "http::architecture::tests::explore_context_"),
    ("--lib", "references::explore_context_"),
    ("--lib", "references::incremental_tests::"),
)
REQUIRED = (
    "explore_context_capture_",
    "explore_context_core_",
    "explore_context_source_direction_",
    "explore_context_policy_",
    "explore_context_endpoint_",
    "explore_context_source_direction_deduplicates_unsampled_membership",
    "explore_context_core_published_wait_",
    "explore_context_core_runtime_",
    "explore_context_policy_resource_",
)


def run(argv, capture=False):
    print("+", " ".join(argv), flush=True)
    result = subprocess.run(
        argv, cwd=ROOT, env=ENV, text=True,
        stdout=subprocess.PIPE if capture else None,
        check=True,
    )
    if capture:
        print(result.stdout, end="", flush=True)
    return result


def main():
    if Path.cwd().resolve() != ROOT:
        raise SystemExit("run this driver from the repository root")
    # Lease discovery/builds and behavioral tests as well as the nested lint lane.
    # The helper sets LOCK_HELD for descendants, so neither this re-entry nor
    # tools/verify reacquires it. With no configured lease, run normally.
    if ENV.get("MIMIR_HEAVY_LOCK_FILE") and not ENV.get("MIMIR_HEAVY_LOCK_HELD"):
        os.execvpe("sh", [
            "sh", str(ROOT / "tools/heavy_run.sh"),
            sys.executable, str(Path(__file__).resolve()),
        ], ENV)
    short_parent = Path("/var/lib/mimir-worklink/daemon/tmp/opencode")
    parent = short_parent if short_parent.is_dir() else None
    # Do not inherit the orchestrator's long session TMPDIR: existing raw Unix
    # socket fixtures need headroom below their platform's sockaddr_un limit.
    with tempfile.TemporaryDirectory(prefix="a-", dir=parent) as temporary:
        ENV["TMPDIR"] = temporary
        print(f"verification TMPDIR: {temporary}", flush=True)
        verify()


def verify():
    run(["./tools/verify", "--lane", "lint"])
    inventories = []
    for selectors in SUITES:
        argv = ["cargo", "test", "--locked", "--features", "test-support", *selectors]
        output = run([*argv, "--", "--list"], capture=True).stdout
        names = [line.removesuffix(": test") for line in output.splitlines()
                 if line.endswith(": test")]
        if not names:
            raise SystemExit(f"empty test inventory: {' '.join(selectors)}")
        inventories.append((argv, names))
    all_names = [name.rsplit("::", 1)[-1]
                 for _, names in inventories for name in names]
    for prefix in REQUIRED:
        if not any(name.startswith(prefix) for name in all_names):
            raise SystemExit(f"missing required test family: {prefix}")
    for argv, _ in inventories:
        run(argv)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode if error.returncode > 0 else 1)
