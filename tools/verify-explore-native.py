#!/usr/bin/env python3
"""Fail-fast native exploration lint and nonempty scoped regression suites."""

import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
ENV = os.environ.copy()
for variable in (
    "TRELLIS_SEARCH_MODEL",
    "TRELLIS_SEARCH_BACKEND",
    "TRELLIS_INDEX_DIAGNOSTICS",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "RUSTUP_TOOLCHAIN",
):
    ENV.pop(variable, None)


def run(argv, *, capture=False):
    print("+", " ".join(argv), flush=True)
    result = subprocess.run(
        argv, cwd=ROOT, env=ENV, check=True, text=True,
        stdout=subprocess.PIPE if capture else None,
    )
    if capture:
        print(result.stdout, end="", flush=True)
    return result.stdout


def suite(selectors, prefixes=()):
    command = ["cargo", "test", "--locked", "--features", "test-support", *selectors]
    inventory = run([*command, "--", "--list"], capture=True)
    names = [line.removesuffix(": test") for line in inventory.splitlines()
             if line.endswith(": test")]
    if not names:
        raise RuntimeError(f"empty test inventory: {selectors}")
    for prefix in prefixes:
        if not any(name.rsplit("::", 1)[-1].startswith(prefix) for name in names):
            raise RuntimeError(f"missing test family {prefix}: {selectors}")
    # MCP fixtures each own a daemon/session pair. Running independent fixtures
    # concurrently multiplies that beyond Trellis's local 2–3-process model.
    run([*command, "--", "--test-threads=1"])


def main():
    run(["./tools/verify", "--lane", "lint"])
    suite(["--lib", "store::mcp_read::"], (
        "explore_native_primitive_", "explore_native_hint_",
        "explore_native_source_", "explore_native_scoped_relation_",
    ))
    suite(["--lib", "mcp::projection::"], ("explore_native_closure_",))
    suite(["--test", "mcp", "mcp_protocol::"])


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    except RuntimeError as error:
        print(f"verify-explore-native: {error}", file=sys.stderr)
        sys.exit(1)
