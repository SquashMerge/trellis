#!/usr/bin/env python3
"""Build Trellis's resident rust-analyzer driver (#1419) from `drivers/rust-analyzer`.

The driver links rust-analyzer's crates.io `ra_ap_*` crates at the release that equals the pinned
toolchain's rust-analyzer, and carries one patch to `ra_ap_ide` (`StaticIndex::compute_only`).
`prepare` writes the patched crate into `drivers/rust-analyzer/vendor/` from the published
`.crate`, after checking its SHA-256; `build` then runs `cargo build --locked --release` and
prints the binary's path and SHA-256 as JSON.

usage:
  build.py prepare
  build.py build [--target TRIPLE] [--target-dir DIR]
  build.py source-hash         the driver sources' SHA-256, as build.rs computes it
  build.py pinned --target T   the pin's qualified driver for T, as JSON, or nothing

A driver release is tagged `ra-driver-<the first 12 hex of the source hash>`.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
CRATE_DIR = ROOT / "drivers" / "rust-analyzer"
PATCH = CRATE_DIR / "ide-compute-only.patch"
VENDOR = CRATE_DIR / "vendor" / "ra_ap_ide"
# The ra_ap release whose sources equal rust 1.99.1's src/tools/rust-analyzer, and the
# crates.io checksum of its `ra_ap_ide` package (also in drivers/rust-analyzer/Cargo.lock).
RA_AP_VERSION = "0.0.346"
RA_AP_IDE_SHA256 = "302b21a712fa3b8b1bcda6d7b435907a8fa5594c773f2913675d992eea821190"
BINARY = "trellis-rust-analyzer-driver"
STAMP = ".trellis-prepared"


def stamp():
    return hashlib.sha256(
        (RA_AP_IDE_SHA256 + "\n").encode() + PATCH.read_bytes()
    ).hexdigest()


def prepare():
    marker = VENDOR / STAMP
    if marker.is_file() and marker.read_text() == stamp():
        return
    url = "https://static.crates.io/crates/ra_ap_ide/ra_ap_ide-{0}.crate".format(RA_AP_VERSION)
    with urllib.request.urlopen(url, timeout=120) as response:
        data = response.read(64 * 1024 * 1024)
    digest = hashlib.sha256(data).hexdigest()
    if digest != RA_AP_IDE_SHA256:
        raise SystemExit("ra_ap_ide-{0}.crate has SHA-256 {1}, expected {2}".format(
            RA_AP_VERSION, digest, RA_AP_IDE_SHA256))
    if VENDOR.exists():
        shutil.rmtree(VENDOR)
    VENDOR.mkdir(parents=True)
    prefix = "ra_ap_ide-{0}/".format(RA_AP_VERSION)
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive.getmembers():
            name = member.name
            if not name.startswith(prefix) or ".." in Path(name).parts:
                raise SystemExit("unexpected archive member " + name)
            if not (member.isfile() or member.isdir()):
                raise SystemExit("unexpected archive member type " + name)
            target = VENDOR / name[len(prefix):]
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(archive.extractfile(member).read())
    subprocess.check_call(["patch", "-p1", "--forward", "--batch", "-d", str(VENDOR), "-i", str(PATCH)])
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
    entry = next(p for p in profile["semanticProducers"] if p["name"] == "rust-analyzer")
    mode = entry.get("deltaMode")
    if not mode or target not in mode["driverSha256"]:
        return None
    return {"tag": "ra-driver-" + mode["driverSourceSha256"][:12], "name": BINARY,
            "asset": "{0}-{1}".format(BINARY, target), "sha256": mode["driverSha256"][target]}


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
    args = parser.parse_args()
    if args.command == "prepare":
        prepare()
    elif args.command == "source-hash":
        print(source_hash())
    elif args.command == "pinned":
        found = pinned(args.target)
        if found:
            print(json.dumps(found))
    else:
        build(args.target, args.target_dir)


if __name__ == "__main__":
    main()
