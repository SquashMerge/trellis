#!/usr/bin/env python3
"""The license notices of what the released executables contain (#1991).

`cargo-about` lists the packages of an executable with their license texts, and refuses a license
that tools/notices/about.toml doesn't accept. This script adds what it can't find, from
tools/notices/<executable>.toml: texts that a package lacks, and C code and license files inside a
package.

usage:
  notices.py check EXECUTABLE...              fail if a license or a text needs a decision
  notices.py generate --output FILE EXECUTABLE...
                                              the same check, then write the notices

EXECUTABLE is trellis, rust-analyzer or pyrefly. A driver needs its sources first:
`tools/resident-ra/build.py prepare` or `tools/resident-pyrefly/build.py prepare`.

The first run downloads the pinned cargo-about into ~/.cache/trellis/ (or $XDG_CACHE_HOME), and
Cargo downloads the packages it doesn't have. Later runs work offline.
"""
import argparse
import hashlib
from html.parser import HTMLParser
import io
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
CONFIG = ROOT / "tools" / "notices"
VERSION = "0.9.3"
URL = "https://github.com/EmbarkStudios/cargo-about/releases/download/{0}/cargo-about-{0}-{1}.tar.gz"
# The SHA-256 of each host's archive.
ARCHIVES = {
    "aarch64-apple-darwin": "45520df8680978a6e7c4023ace0e3f311c73efc208cd68e5a7f4ed4822fa0349",
    "aarch64-unknown-linux-musl": "eb4d9ff6ebd2518152a8308729431a04b3836e71d2bd5ead7aea69f91a71162e",
    "x86_64-unknown-linux-musl": "3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4",
}
# Each executable's manifest and the features of its release builds: `metal` is macOS only, and
# adds packages to the others.
EXECUTABLES = {
    "trellis": ("Cargo.toml", ["--no-default-features", "--features", "metal"]),
    "rust-analyzer": ("drivers/rust-analyzer/Cargo.toml", []),
    "pyrefly": ("drivers/pyrefly/Cargo.toml", []),
}
OWN = {"trellis", "trellis-rust-analyzer-driver", "trellis-pyrefly-driver"}
# Licenses whose standard text is enough: they don't ask for the copyright line.
STANDARD_TEXT = {"Apache-2.0", "Apache-2.0 WITH LLVM-exception"}
LICENSE_FILE = re.compile(r"(?i)(un)?(licen[cs]e|copying|copyright|notice)([-._].*)?")
C_FILE = re.compile(r".*\.(c|cc|cpp|cxx|m|mm|s|S|asm|metal)")
NOT_BUILT = {"test", "tests", "testing", "example", "examples", "bench", "benches", "benchmarks"}


class Refused(Exception):
    pass


def cargo_about():
    """The pinned cargo-about, downloaded and checked once."""
    machine = {"arm64": "aarch64", "AMD64": "x86_64"}.get(platform.machine(), platform.machine())
    host = machine + ("-apple-darwin" if sys.platform == "darwin" else "-unknown-linux-musl")
    if host not in ARCHIVES:
        raise Refused("cargo-about has no pinned build for {}".format(host))
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "trellis"
    binary = cache / "cargo-about-{}-{}".format(VERSION, ARCHIVES[host][:12])
    if binary.is_file():
        return binary
    url = URL.format(VERSION, host)
    for wait in (5, 20, None):
        try:
            with urllib.request.urlopen(url, timeout=60) as response:
                data = response.read(64 * 1024 * 1024)
            break
        except OSError as error:
            if wait is None:
                raise Refused("could not download {}: {}. Run this once with a network connection;"
                              " later runs work offline.".format(url, error))
            time.sleep(wait)
    if hashlib.sha256(data).hexdigest() != ARCHIVES[host]:
        raise Refused("{} doesn't have the pinned SHA-256".format(url))
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        program = archive.extractfile("cargo-about-{}-{}/cargo-about".format(VERSION, host)).read()
    cache.mkdir(parents=True, exist_ok=True)
    # Renamed into place, so another run never sees half a file.
    with tempfile.NamedTemporaryFile(dir=cache, delete=False) as file:
        file.write(program)
    os.chmod(file.name, 0o755)
    os.replace(file.name, binary)
    return binary


def unaccepted(stderr):
    """cargo-about's refusal, as one line per package."""
    found = re.findall(r"([^/\s]+)-(\d[^/\s]*)/Cargo\.toml:\d+:\d+\n\s*│\n\s*\d+ │ license = \"([^\"]+)\"", stderr)
    return ["{} {} has the license {}, which tools/notices/about.toml doesn't accept. Use another package, or ask"
            " the owner to accept the license.".format(*package) for package in found]


def report(executable):
    """cargo-about's JSON for `executable`, over all release targets."""
    manifest, features = EXECUTABLES[executable]
    manifest = ROOT / manifest
    targets = tomllib.loads((CONFIG / "about.toml").read_text())["targets"]
    fetch = ["cargo", "fetch", "--quiet", "--locked", "--manifest-path", str(manifest)]
    if subprocess.run(fetch + [arg for target in targets for arg in ("--target", target)]).returncode:
        raise Refused("cargo fetch failed for {}: a driver needs its build.py prepare first, and a package that"
                      " isn't downloaded yet needs a network connection".format(executable))
    with tempfile.TemporaryDirectory() as temp:
        out = Path(temp) / "about.json"
        run = subprocess.run([str(cargo_about()), "--color", "never", "generate", "--offline", "--locked", "--fail",
                              "--config", str(CONFIG / "about.toml"), "--manifest-path", str(manifest), *features,
                              "--format", "json", "--output-file", str(out)],
                             capture_output=True, encoding="utf-8")
        if run.returncode:
            raise Refused("\n".join(unaccepted(run.stderr)) or "cargo-about failed:\n" + run.stderr)
        return json.loads(out.read_text(encoding="utf-8"))


class Package:
    def __init__(self, crate):
        self.name, self.version = crate["name"], crate["version"]
        self.root = Path(crate["manifest_path"]).parent
        self.texts = []      # (license, text, whether the text is the package's own)

    def own_files(self):
        """The license files below the package's folder, and whether it has C code."""
        files, c = [], False
        for folder, folders, names in os.walk(self.root):
            folders[:] = sorted(f for f in folders if f not in NOT_BUILT and not f.startswith("."))
            c = c or any(C_FILE.fullmatch(name) for name in names)
            if Path(folder) != self.root:
                files += [(Path(folder) / name).relative_to(self.root).as_posix() for name in names
                          if LICENSE_FILE.fullmatch(name) and not name.endswith(".rs")]
        return sorted(files), c


def packages(about):
    found = {}
    for crate in about["crates"]:
        package = Package(crate["package"])
        if package.name not in OWN:
            found[(package.name, package.version)] = package
    for license in about["licenses"]:
        for used in license["used_by"]:
            package = found.get((used["crate"]["name"], used["crate"]["version"]))
            if package:
                package.texts.append((license["id"], license["text"], bool(license.get("source_path"))))
    return [found[key] for key in sorted(found)]


def problems(executable, linked, config, accepted, root=ROOT):
    """What needs a decision before `executable` may ship, one message each."""
    where = "tools/notices/{}.toml".format(executable)
    names = {package.name for package in linked}
    crates, texts, same = config.get("crate", {}), config.get("text", []), config.get("same", {})
    found = []

    def licenses(owner, entry):
        for license in entry.get("licenses", []):
            if license not in accepted and "exception" not in entry:
                found.append("{} in {} has the license {}, which tools/notices/about.toml doesn't accept. Remove the"
                             " code, or ask the owner to accept the license.".format(owner, where, license))

    for name in sorted({*crates, *same} - names):
        found.append("{} lists the package {}, which {} no longer contains. Remove the entry.".format(
            where, name, executable))
    for text in texts:
        licenses(text["file"], text)
        if not (root / text["file"]).is_file():
            found.append("{} names {}, which doesn't exist. Name the new file, or remove the entry.".format(
                where, text["file"]))
        for name in sorted(set(text.get("packages", [])) - names):
            found.append("{} has the text {} for the package {}, which {} no longer contains. Remove the package"
                         " there, and the text if nothing else needs it.".format(where, text["file"], name, executable))
    covered = {name for text in texts for name in text.get("packages", [])}
    for package in linked:
        label, entry = "{} {}".format(package.name, package.version), crates.get(package.name, {})
        licenses(package.name, entry)
        missing = sorted({license for license, _, own in package.texts if not own} - STANDARD_TEXT)
        if missing and not (package.name in covered or package.name in same or entry.get("include")):
            found.append("{} has no text for its license {}. Copy the text from its repository to"
                         " tools/notices/texts/, and add a [[text]] for the package to {}.".format(
                             label, " and ".join(missing), where))
        if package.name in same and same[package.name] not in names:
            found.append("{} says {} has the license text of {}, which {} doesn't contain. Add a text.".format(
                where, package.name, same[package.name], executable))
        files, c = package.own_files()
        include, ignore = entry.get("include", []), entry.get("ignore", {})
        for file in files:
            if file not in include and file not in ignore:
                found.append("{} contains another license file, {}. Check what it covers, then add it to `include`"
                             " or `ignore` of [crate.{}] in {}.".format(label, file, package.name, where))
        for file in [*include, *ignore]:
            if not (package.root / file).is_file():
                found.append("{} names {} in {}, which isn't there. Find the text's new place, or remove it.".format(
                    where, file, label))
        if c and "c" not in entry:
            found.append("{} contains C code that {} doesn't list. Check its license, then say what it is in `c` of"
                         " [crate.{}].".format(label, where, package.name))
        if "c" in entry and not c:
            found.append("{} says {} contains C code, but it doesn't. Remove `c`.".format(where, label))
    return found


def url(package):
    return "https://crates.io/crates/{}/{}".format(package.name, package.version)


def render(executable, linked, config, root=ROOT):
    """The notices of one executable. Each text is there once, with everything it is for."""
    texts, order = {}, {}

    def add(owner, text):
        key = " ".join(text.split())
        order.setdefault(key, text.strip("\n"))
        owners = texts.setdefault(key, [])
        if owner not in owners:
            owners.append(owner)

    lines = ["Packages, with the license that Trellis uses each one under:", ""]
    crates, covered = config.get("crate", {}), set(config.get("same", {}))
    covered |= {name for text in config.get("text", []) for name in text.get("packages", [])}
    covered |= {name for name, entry in crates.items() if entry.get("include")}
    for package in linked:
        label = "{} {}".format(package.name, package.version)
        used = sorted({license for license, _, _ in package.texts})
        lines.append("  {}: {}".format(label, ", ".join(used)))
        if "MPL-2.0" in used:
            lines.append("    Its source code is available under the MPL-2.0, at no charge: " + url(package))
        for license, text, own in package.texts:
            # A standard text stands in for one that the package lacks and nothing below supplies.
            if own or license in STANDARD_TEXT or package.name not in covered:
                add(label, text)
        for file in crates.get(package.name, {}).get("include", []):
            add("{} ({})".format(label, file), (package.root / file).read_text(encoding="utf-8", errors="replace"))
        base = config.get("same", {}).get(package.name)
        for other in linked:
            if other.name == base:
                for _, text, own in other.texts:
                    if own:
                        add(label, text)
    for text in config.get("text", []):
        add(text["title"], (root / text["file"]).read_text(encoding="utf-8"))
    title = {"trellis": "trellis"}.get(executable, "trellis-{}-driver".format(executable))
    parts = ["=" * 78 + "\nPart of the notices for the executable " + title + "\n" + "=" * 78, "\n".join(lines)]
    for key, owners in sorted(texts.items(), key=lambda item: item[1]):
        parts.append("-" * 78 + "\nFor " + ", ".join(owners) + ":\n" + "-" * 78 + "\n\n" + order[key])
    return "\n\n".join(parts) + "\n"


class Text(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts, self.skip = [], 0

    def handle_starttag(self, tag, attrs):
        self.skip += tag in ("style", "script", "title")

    def handle_endtag(self, tag):
        self.skip -= tag in ("style", "script", "title")

    def handle_data(self, data):
        if not self.skip:
            self.parts.append(data)


def standard_library():
    """The notices that Rust ships with the compiler for its standard library, without the HTML."""
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], cwd=ROOT, text=True).strip()
    parser = Text()
    parser.feed((Path(sysroot) / "share/doc/rust/COPYRIGHT-library.html").read_text(encoding="utf-8"))
    return re.sub(r"\n\s*\n\s*\n+", "\n\n", "".join(parser.parts)).strip("\n") + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("check", "generate"):
        command = commands.add_parser(name)
        command.add_argument("executables", nargs="+", choices=EXECUTABLES, metavar="EXECUTABLE")
        if name == "generate":
            command.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    accepted = tomllib.loads((CONFIG / "about.toml").read_text())["accepted"]
    parts, found = [], []
    for executable in args.executables:
        config = tomllib.loads((CONFIG / (executable + ".toml")).read_text())
        try:
            linked = packages(report(executable))
        except Refused as error:
            found.append(str(error))
            continue
        found += problems(executable, linked, config, accepted)
        if args.command == "generate" and not found:
            parts.append(render(executable, linked, config))
        print("notices: {}: {} packages".format(executable, len(linked)))
    if found:
        sys.exit("\n".join("notices: " + problem for problem in found))
    if args.command == "generate":
        intro = "Third-party notices\n\nThe executables contain the software listed here.\n"
        rust = "=" * 78 + "\nThe Rust standard library, in every executable\n" + "=" * 78 + "\n\n"
        args.output.write_text("\n\n".join([intro, *parts, rust + standard_library()]), encoding="utf-8")


if __name__ == "__main__":
    main()
