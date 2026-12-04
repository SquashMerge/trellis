#!/usr/bin/env python3
"""Build Trellis's resident Pyrefly driver (#1508) from `drivers/pyrefly`.

The driver links Pyrefly's crates at the pinned release, 1.6.0-dev.2, and carries a three-hunk
patch (`pyrefly-driver.patch`): `pub mod report`, a public `Transaction::discard_queued_steps`,
and last-document-wins in `ScipWriter::write_document`. `prepare` fetches the pinned commit
into `drivers/pyrefly/vendor/pyrefly`, checks that git names that commit, and applies the
patch; `build` then runs `cargo build --locked --release` and prints the binary's path and
SHA-256 as JSON.

usage:
  build.py prepare
  build.py build [--target TRIPLE] [--target-dir DIR]
  build.py source-hash         the driver sources' SHA-256, as build.rs computes it
  build.py pinned --target T   the pin's qualified driver for T, as JSON, or nothing
  build.py cli --target T --dest DIR
                               fetch the pinned `pyrefly` CLI for T (the harness's reference),
                               checked against the pin's hash for T; prints its path
  build.py rich --dest DIR     fetch the harness's `rich` corpus: the rich 15.0.0 sdist from
                               PyPI, checked against its SHA-256, as rich/*.py and pyproject.toml

A driver release is tagged `pyrefly-driver-<the first 12 hex of the source hash>`.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import io
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
CRATE_DIR = ROOT / "drivers" / "pyrefly"
PATCH = CRATE_DIR / "pyrefly-driver.patch"
VENDOR = CRATE_DIR / "vendor" / "pyrefly"
# Pyrefly's release tag and the commit it names (the #1506 pin).
PYREFLY_REPOSITORY = "https://github.com/facebook/pyrefly.git"
PYREFLY_TAG = "1.6.0-dev.2"
PYREFLY_COMMIT = "1747027061d8ebf0eb3387e69c26eeb62af9279e"
BINARY = "trellis-pyrefly-driver"
STAMP = ".trellis-prepared"


def stamp():
    return hashlib.sha256((PYREFLY_COMMIT + "\n").encode() + PATCH.read_bytes()).hexdigest()


def git(*args, cwd=VENDOR):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


def prepare():
    marker = VENDOR / STAMP
    if marker.is_file() and marker.read_text() == stamp():
        return
    if VENDOR.exists():
        shutil.rmtree(VENDOR)
    VENDOR.mkdir(parents=True)
    git("init", "-q")
    git("fetch", "-q", "--depth", "1", PYREFLY_REPOSITORY, PYREFLY_COMMIT)
    git("checkout", "-q", "FETCH_HEAD")
    head = git("rev-parse", "HEAD")
    if head != PYREFLY_COMMIT:
        raise SystemExit("fetched {0}, expected {1} ({2})".format(head, PYREFLY_COMMIT, PYREFLY_TAG))
    git("apply", str(PATCH))
    marker.write_text(stamp())


def build(target, target_dir):
    prepare()
    command = ["cargo", "build", "--locked", "--release", "--manifest-path", str(CRATE_DIR / "Cargo.toml")]
    if target:
        command += ["--target", target]
    env = dict(os.environ)
    if target_dir:
        env["CARGO_TARGET_DIR"] = target_dir
    subprocess.check_call(command, env=env)
    out = Path(target_dir or CRATE_DIR / "target")
    if target:
        out = out / target
    binary = out / "release" / BINARY
    print(json.dumps({"binary": str(binary), "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}))


def source_hash():
    """The SHA-256 of the driver's sources, exactly as Trellis's build.rs computes it."""
    files = [CRATE_DIR / "Cargo.toml", CRATE_DIR / "Cargo.lock", PATCH]
    files += sorted((CRATE_DIR / "src").glob("*.rs"), key=lambda path: str(path.relative_to(ROOT)))
    digest = hashlib.sha256()
    for path in files:
        name = str(path.relative_to(ROOT)).encode()
        data = path.read_bytes()
        digest.update(name + b"\0" + len(data).to_bytes(8, "little") + data)
    return digest.hexdigest()


def pinned(target):
    """The pin's qualified driver for `target`: its release tag and SHA-256, or None."""
    profile = json.loads((ROOT / "docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json").read_text())
    entry = next((p for p in profile["semanticProducers"] if p["name"] == "pyrefly"), None)
    mode = (entry or {}).get("deltaMode")
    if not mode or target not in mode["driverSha256"]:
        return None
    return {"tag": "pyrefly-driver-" + mode["driverSourceSha256"][:12], "name": BINARY,
            "asset": "{0}-{1}".format(BINARY, target), "sha256": mode["driverSha256"][target]}


# The release asset of each target Pyrefly publishes (`producer::doctor::pyrefly_asset`).
CLI_ASSETS = {
    "aarch64-apple-darwin": "macos-arm64",
    "x86_64-apple-darwin": "macos-x86_64",
    "aarch64-unknown-linux-gnu": "linux-arm64",
    "x86_64-unknown-linux-gnu": "linux-x86_64",
}


def cli(target, dest):
    """The pinned Pyrefly release binary for `target`, as Trellis's producer install fetches it."""
    profile = json.loads((ROOT / "docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json").read_text())
    entry = next(p for p in profile["semanticProducers"] if p["name"] == "pyrefly")
    pin = next(t for t in entry["targetPins"] if t["target"] == target)
    url = entry["installMethod"].replace("{asset}", CLI_ASSETS[target])
    with urllib.request.urlopen(url, timeout=300) as response:
        data = response.read(512 * 1024 * 1024)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        member = next(m for m in archive.getmembers() if m.isfile() and Path(m.name).name == "pyrefly")
        binary = archive.extractfile(member).read()
    digest = hashlib.sha256(binary).hexdigest()
    if digest != pin["executableHash"]:
        raise SystemExit("pyrefly for {0} has SHA-256 {1}, the pin says {2}".format(target, digest, pin["executableHash"]))
    out = Path(dest) / "pyrefly"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(binary)
    out.chmod(0o755)
    print(out)


# The `rich` corpus of the #1506 comparison and the #1507 spike: its PyPI sdist.
RICH_URL = ("https://files.pythonhosted.org/packages/c0/8f/0722ca900cc807c13a6a0c696dacf35430f72e0ec"
            "571c4275d2371fca3e9/rich-15.0.0.tar.gz")
RICH_SHA256 = "edd07a4824c6b40189fb7ac9bc4c52536e9780fbbfbddf6f1e2502c31b068c36"


def rich(dest):
    with urllib.request.urlopen(RICH_URL, timeout=300) as response:
        data = response.read(64 * 1024 * 1024)
    digest = hashlib.sha256(data).hexdigest()
    if digest != RICH_SHA256:
        raise SystemExit("rich-15.0.0.tar.gz has SHA-256 {0}, expected {1}".format(digest, RICH_SHA256))
    dest = Path(dest)
    if dest.exists():
        shutil.rmtree(dest)
    prefix = "rich-15.0.0/"
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive.getmembers():
            name = member.name
            if not member.isfile() or not name.startswith(prefix) or ".." in Path(name).parts:
                continue
            relative = name[len(prefix):]
            if relative == "pyproject.toml" or (relative.startswith("rich/") and relative.endswith(".py")):
                target = dest / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(archive.extractfile(member).read())
    print(dest)


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("prepare")
    b = sub.add_parser("build")
    b.add_argument("--target")
    b.add_argument("--target-dir")
    sub.add_parser("source-hash")
    p = sub.add_parser("pinned")
    p.add_argument("--target", required=True)
    r = sub.add_parser("rich")
    r.add_argument("--dest", required=True)
    c = sub.add_parser("cli")
    c.add_argument("--target", required=True)
    c.add_argument("--dest", required=True)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare()
    elif args.command == "source-hash":
        print(source_hash())
    elif args.command == "rich":
        rich(args.dest)
    elif args.command == "cli":
        cli(args.target, args.dest)
    elif args.command == "pinned":
        found = pinned(args.target)
        if found:
            print(json.dumps(found))
    else:
        build(args.target, args.target_dir)


if __name__ == "__main__":
    main()
