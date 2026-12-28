#!/usr/bin/env python3
"""The license notices of what the released executables contain (#1991).

`cargo-about` lists the packages of an executable with their license texts, and refuses a license
that tools/notices/about.toml doesn't accept. This script adds what it can't find, from
tools/notices/<executable>.toml: texts that a package lacks, and C code and license files inside a
package.

usage:
  notices.py pinned DRIVER...                 fail if a driver's sources, its build.py or the toolchain
                                              differ from the driver release that Trellis is pinned to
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
C_FILE = re.compile(r".*\.(c|cc|cpp|cxx|h|hh|hpp|inc|m|mm|s|S|asm|metal)")
# Words that every copy of a license has, for the texts that the configuration names.
TERMS = {
    "Apache-2.0": "Apache License Version 2.0",
    "Apache-2.0 WITH LLVM-exception": "LLVM Exceptions to the Apache 2.0 License",
    "MIT": "included in all copies or substantial portions of the Software",
    "BSD-2-Clause": "Redistribution and use in source and binary forms",
    "BSD-3-Clause": "may be used to endorse or promote products derived from",
    "ISC": "provided that the above copyright notice and this permission notice appear in all copies",
    "Unicode-3.0": "to deal in the Data Files or Software without restriction",
    "Unicode-DFS-2016": "to deal in the Data Files or Software without restriction",
    "Zlib": "This software is provided 'as-is', without any express or implied warranty",
    "BSL-1.0": "Boost Software License",
    "0BSD": "Permission to use, copy, modify, and/or distribute this software",
    "CC0-1.0": "CC0 1.0 Universal",
    "CDLA-Permissive-2.0": "Community Data License Agreement - Permissive - Version 2.0",
    "MPL-2.0": "Mozilla Public License",
}
# The one package that may have a license that isn't accepted, until #2011 replaces it.
EXCEPTION = "libgit2-sys"
# Each driver's build script; its `pinned` names the release whose binaries Trellis ships.
DRIVERS = {"rust-analyzer": "tools/resident-ra/build.py", "pyrefly": "tools/resident-pyrefly/build.py"}
NOT_BUILT = {"test", "tests", "testing", "example", "examples", "bench", "benches", "benchmarks"}


class Refused(Exception):
    pass


def cargo_about():
    """The pinned cargo-about, downloaded and checked once."""
    machine = {"arm64": "aarch64", "AMD64": "x86_64"}.get(platform.machine(), platform.machine())
    host = machine + ("-apple-darwin" if sys.platform == "darwin" else "-unknown-linux-musl")
    if host not in ARCHIVES:
        raise Refused("cargo-about has no pinned build for {}, so this host can't check the licenses".format(host))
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
    # Every platform's packages: cargo-about reads the whole graph before it applies `targets`.
    if subprocess.run(["cargo", "fetch", "--quiet", "--locked", "--manifest-path", str(manifest)]).returncode:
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
        """The license files below the package's folder, and the folders with C code."""
        files, code = [], []
        for folder, folders, names in os.walk(self.root):
            folders[:] = sorted(f for f in folders if f not in NOT_BUILT and not f.startswith("."))
            if any(C_FILE.fullmatch(name) for name in names):
                code.append(Path(folder).relative_to(self.root).as_posix())
            if Path(folder) != self.root:
                files += [(Path(folder) / name).relative_to(self.root).as_posix() for name in names
                          if LICENSE_FILE.fullmatch(name) and not name.endswith(".rs")]
        return sorted(files), sorted(code)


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


def names_license(text, license):
    """Whether `text` contains the terms of `license`, by words that every copy has."""
    # Without known words, as for the exception, a text that isn't empty is enough.
    return bool(text.strip()) and TERMS.get(license, "").casefold() in " ".join(text.split()).casefold()


def reviewed_texts(package, linked, config, root):
    """The texts that stand in for the package's own: (license, text) for each license an entry names."""
    crate, found = config.get("crate", {}).get(package.name, {}), []
    entries = [(crate, package.root / file) for file in crate.get("include", [])]
    entries += [(text, root / text["file"]) for text in config.get("text", [])
                if package.name in text.get("packages", [])]
    for entry, path in entries:
        if path.is_file():
            text = path.read_text(encoding="utf-8", errors="replace")
            found += [(license, text) for license in entry.get("licenses", [])]
    donor = config.get("same", {}).get(package.name)
    found += [(license, text) for other in linked if other.name == donor for license, text, own in other.texts if own]
    return found


def needs_text(package, reviewed):
    """The licenses of `package` without a text of their own, a standard one or a reviewed one."""
    covered = {license for license, text in reviewed if names_license(text, license)}
    covered |= {license for license, text, own in package.texts if text.strip() and (own or license in STANDARD_TEXT)}
    return sorted({license for license, _, _ in package.texts} - covered)


def is_blank(file):
    return file.is_file() and not file.read_text(encoding="utf-8", errors="replace").strip()


def covers(folder, path):
    """Whether the `c` entry `folder` covers a file in the folder `path`."""
    if folder.endswith("/**"):
        return (path + "/").startswith(folder[:-2])
    return path == folder


def problems(executable, linked, config, accepted, root=ROOT):
    """What needs a decision before `executable` may ship, one message each."""
    where = "tools/notices/{}.toml".format(executable)
    names = {package.name for package in linked}
    crates, texts, same = config.get("crate", {}), config.get("text", []), config.get("same", {})
    found = []

    def licenses(owner, entry, files, exception=False):
        # A named file that is missing or empty has its own message below, so it needs none here.
        contents = [file.read_text(encoding="utf-8", errors="replace") for file in files if file.is_file()]
        for license in entry.get("licenses", []):
            if license not in accepted and not exception:
                found.append("{} in {} has the license {}, which tools/notices/about.toml doesn't accept. Remove the"
                             " code, or ask the owner to accept the license.".format(owner, where, license))
            elif (not files or any(content.strip() for content in contents)) and not any(
                    names_license(content, license) for content in contents):
                found.append("{} says that {} contains the license {}, but its text isn't there. Correct the"
                             " text or the entry.".format(where, owner, license))

    for name in sorted({*crates, *same} - names):
        found.append("{} lists the package {}, which {} no longer contains. Remove the entry.".format(
            where, name, executable))
    for text in texts:
        excepted = "exception" in text and text.get("packages") == [EXCEPTION]
        licenses(text["file"], text, [root / text["file"]], excepted)
        if not (root / text["file"]).is_file():
            found.append("{} names {}, which doesn't exist. Name the new file, or remove the entry.".format(
                where, text["file"]))
        elif is_blank(root / text["file"]):
            found.append("{} names {}, which is empty. Restore its text.".format(where, text["file"]))
        for name in sorted(set(text.get("packages", [])) - names):
            found.append("{} has the text {} for the package {}, which {} no longer contains. Remove the package"
                         " there, and the text if nothing else needs it.".format(where, text["file"], name, executable))
    for package in linked:
        label, entry = "{} {}".format(package.name, package.version), crates.get(package.name, {})
        licenses(package.name, entry, [package.root / file for file in entry.get("include", [])])
        if not package.texts:
            found.append("{} has no license in cargo-about's report. Find out its license before it"
                         " ships.".format(label))
        for license in needs_text(package, reviewed_texts(package, linked, config, root)):
            found.append("{} has no text for its license {}. Copy the text from its repository to"
                         " tools/notices/texts/, and add a [[text]] for the package with this license to {}.".format(
                             label, license, where))
        files, code = package.own_files()
        include, ignore, folders = entry.get("include", []), entry.get("ignore", {}), entry.get("c", {})
        for file in files:
            if file not in include and file not in ignore:
                found.append("{} contains another license file, {}. Check what it covers, then add it to `include`"
                             " or `ignore` of [crate.{}] in {}.".format(label, file, package.name, where))
        for file in [*include, *ignore]:
            if not (package.root / file).is_file():
                found.append("{} names {} in {}, which isn't there. Find the text's new place, or remove it.".format(
                    where, file, label))
        for file in include:
            if is_blank(package.root / file):
                found.append("{} includes {} of {}, which is empty. Add the text of its license to"
                             " tools/notices/texts/, and name that file in a [[text]] instead.".format(where, file, label))
        for path in code:
            if not any(covers(folder, path) for folder in folders):
                found.append("{} contains C code in {}, which {} doesn't list. Check its license, then add the folder"
                             " to [crate.{}.c].".format(label, path, where, package.name))
        for folder in folders:
            if not any(covers(folder, path) for path in code):
                found.append("{} lists C code in {} of {}, but there is none. Remove the folder.".format(
                    where, folder, label))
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
    crates = config.get("crate", {})
    for package in linked:
        label = "{} {}".format(package.name, package.version)
        used = sorted({license for license, _, _ in package.texts})
        lines.append("  {}: {}".format(label, ", ".join(used)))
        if "MPL-2.0" in used:
            lines.append("    Its source code is available under the MPL-2.0, at no charge: " + url(package))
        for license, text, own in package.texts:
            # Any other package that lacks a text has a reviewed one, added below.
            if own or license in STANDARD_TEXT:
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


def driver_build(driver, *args):
    """What the driver's build.py prints for `args`."""
    return subprocess.check_output([sys.executable, str(ROOT / DRIVERS[driver]), *args], text=True).strip()


def pinned(driver, read=None):
    """What differs between `driver` here and the release that Trellis is pinned to."""
    script = DRIVERS[driver]
    pin = json.loads(driver_build(driver, "pinned", "--target", "x86_64-unknown-linux-gnu") or "{}").get("tag")
    if not pin:
        return ["{} has no pinned driver release".format(driver)]

    def tagged(path):
        shown = subprocess.run(["git", "-C", str(ROOT), "show", "refs/tags/{}:{}".format(pin, path)],
                               capture_output=True)
        if shown.returncode:
            raise Refused("could not read {} at {}: {}Run `git fetch origin tag {}`.".format(
                path, pin, shown.stderr.decode(errors="replace"), pin))
        return shown.stdout

    read = read or tagged
    channel = lambda data: tomllib.loads(data.decode())["toolchain"]["channel"]
    differ = []
    if driver_build(driver, "source-hash")[:12] != pin.rsplit("-", 1)[1]:
        differ.append("its sources")
    if read(script) != (ROOT / script).read_bytes():
        differ.append(script)
    if channel(read("rust-toolchain.toml")) != channel((ROOT / "rust-toolchain.toml").read_bytes()):
        differ.append("the Rust toolchain")
    return ["the {} driver that Trellis ships is {}, and {} changed since then. So its notices could describe"
            " another program. If the driver source hash still gives the old tag, bump the version in"
            " `drivers/{}/Cargo.toml` and refresh that driver's `Cargo.lock`, then publish the new driver release and"
            " update the pin.".format(driver, pin, " and ".join(differ), driver)] if differ else []


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("pinned", "check", "generate"):
        command = commands.add_parser(name)
        command.add_argument("executables", nargs="+", choices=DRIVERS if name == "pinned" else EXECUTABLES,
                             metavar="DRIVER" if name == "pinned" else "EXECUTABLE")
        if name == "generate":
            command.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    accepted = tomllib.loads((CONFIG / "about.toml").read_text())["accepted"]
    parts, found = [], []
    for executable in args.executables:
        if args.command == "pinned":
            try:
                found += pinned(executable)
            except Refused as error:
                found.append(str(error))
            continue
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
