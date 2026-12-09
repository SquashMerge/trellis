#!/usr/bin/env python3
"""Run the complete, nonempty MCP exploration verification under one heavy lease."""

import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parent.parent
ENV = os.environ.copy()
ENV.update(CARGO_BUILD_JOBS="2", RUST_TEST_THREADS="2", RAYON_NUM_THREADS="2",
           GIT_DISCOVERY_ACROSS_FILESYSTEM="1")
for key in (
    "TRELLIS_SEARCH_MODEL", "TRELLIS_SEARCH_BACKEND", "TRELLIS_INDEX_DIAGNOSTICS",
    "OTEL_EXPORTER_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
):
    ENV.pop(key, None)

FAMILIES = {
    "explore_catalog": ("explore_catalog_",),
    "explore_resolution": ("explore_resolution_",),
    "explore_parity": tuple(f"explore_parity_{aspect}" for aspect in (
        "declaration", "callers", "callees", "references", "rules", "endpoints", "source")),
    "explore_paging": ("explore_paging_",),
    "explore_consistency": ("explore_consistency_",),
    "explore_schema": ("explore_schema_",),
    "explore_readonly": ("explore_readonly_",),
    "explore_oracle": tuple(f"explore_oracle_{question}" for question in (
        "callers", "impact", "rules", "endpoints")),
    "explore_scope": ("explore_scope_",),
}


def run(argv, capture=False):
    print("+", " ".join(argv), flush=True)
    result = subprocess.run(argv, cwd=ROOT, env=ENV, text=True, check=True,
                            stdout=subprocess.PIPE if capture else None)
    if capture:
        print(result.stdout, end="", flush=True)
    return result


def verify():
    run(["./tools/verify", "--lane", "lint"])
    commands = []
    for selector in (["--lib", "mcp::"], ["--test", "mcp"]):
        command = ["cargo", "test", "--locked", "--features", "test-support", *selector]
        listing = run([*command, "--", "--list"], capture=True).stdout
        names = [line.removesuffix(": test") for line in listing.splitlines()
                 if line.endswith(": test")]
        if not names:
            raise SystemExit(f"empty test inventory: {selector}")
        if selector == ["--test", "mcp"]:
            for module, prefixes in FAMILIES.items():
                for prefix in prefixes:
                    if not any(name.startswith(f"{module}::")
                               and name.rsplit("::", 1)[-1].startswith(prefix)
                               for name in names):
                        raise SystemExit(f"missing prescribed family: {module}::{prefix}")
        commands.append(command)
    for command in commands:
        run(command)
    run(["node", "--test", "tests/mcp-catalog-sdk.test.mjs", "tests/mcp-smoke.test.mjs"])
    run(["python3", "tools/amendments.py"])
    run(["python3", "tools/flaky-patterns.py"])


def main():
    if Path.cwd().resolve() != ROOT:
        raise SystemExit("run this driver from the repository root")
    if ENV.get("MIMIR_HEAVY_LOCK_FILE") and not ENV.get("MIMIR_HEAVY_LOCK_HELD"):
        os.execvpe("sh", ["sh", str(ROOT / "tools/heavy_run.sh"),
                         sys.executable, str(Path(__file__).resolve())], ENV)
    approved = Path("/var/lib/mimir-worklink/daemon/tmp/opencode")
    # Never inherit a session's long TMPDIR, including on hosts without this approved root.
    parent = approved if approved.is_dir() else Path("/tmp")
    with tempfile.TemporaryDirectory(prefix="e", dir=parent) as temporary:
        ENV["TMPDIR"] = temporary
        # Include the Rust tempfile component and each fixture's complete socket suffix.
        for suffix in ("data/run/daemon.sock", "mcp-causal.sock", "startup.sock",
                       "phase.sock", "hint.sock"):
            probe = Path(temporary) / ".tmpXXXXXX" / suffix
            probe.parent.mkdir(parents=True, exist_ok=True)
            with socket.socket(socket.AF_UNIX) as server:
                server.bind(str(probe))
            probe.unlink()
        print(f"verification TMPDIR: {temporary}", flush=True)
        verify()


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode if error.returncode > 0 else 1)
