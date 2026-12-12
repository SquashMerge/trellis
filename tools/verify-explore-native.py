#!/usr/bin/env python3
"""Fail-fast native exploration lint and nonempty scoped regression suites."""

import os
from contextlib import ExitStack, contextmanager
from pathlib import Path
import socket
import subprocess
import sys
import tempfile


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


@contextmanager
def test_tmpdir():
    # The session TMPDIR can exceed sun_path before a fixture adds its socket name.
    # Probe complete fixture paths rather than assuming Linux's larger socket limit.
    parents = (Path("/var/lib/mimir-worklink/daemon/tmp/opencode"), Path("/tmp"))
    failures = []
    for parent in parents:
        if not parent.is_dir():
            continue
        with ExitStack() as stack:
            try:
                directory = stack.enter_context(
                    tempfile.TemporaryDirectory(prefix="en-", dir=parent)
                )
                root = Path(directory).resolve()
                fixture = root / (".tmp" + "x" * 16)
                fixture.mkdir(mode=0o700)
                for name in ("mcp-causal.sock", "startup.sock", "phase.sock", "hint.sock"):
                    path = fixture / name
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                        listener.bind(str(path))
                    path.unlink()
                fixture.rmdir()
            except OSError as error:
                failures.append(f"{parent}: {error}")
                continue
            print(f"test TMPDIR: {root}", flush=True)
            yield root
            return
    raise RuntimeError("no short fixture TMPDIR: " + "; ".join(failures))


def verify():
    run(["./tools/verify", "--lane", "lint"])
    suite(["--lib", "store::mcp_read::"], (
        "explore_native_primitive_", "explore_native_hint_",
        "explore_native_source_", "explore_native_scoped_relation_",
    ))
    suite(["--lib", "mcp::projection::"], ("explore_native_closure_",))
    suite(["--test", "mcp", "mcp_protocol::"])


def main():
    if os.environ.get("MIMIR_HEAVY_LOCK_FILE") and not os.environ.get("MIMIR_HEAVY_LOCK_HELD"):
        helper = str(ROOT / "tools" / "heavy_run.sh")
        os.execvp("sh", ["sh", helper, sys.executable, str(Path(__file__).resolve())])
    for variable in ("CARGO_BUILD_JOBS", "RAYON_NUM_THREADS"):
        try:
            requested = int(ENV.get(variable, "2"))
        except ValueError as error:
            raise RuntimeError(f"{variable} must be a positive integer") from error
        if requested < 1:
            raise RuntimeError(f"{variable} must be a positive integer")
        ENV[variable] = str(min(requested, os.cpu_count() or 1, 2))
    with test_tmpdir() as directory:
        ENV["TMPDIR"] = str(directory)
        verify()


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
    except RuntimeError as error:
        print(f"verify-explore-native: {error}", file=sys.stderr)
        sys.exit(1)
