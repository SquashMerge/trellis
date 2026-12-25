#!/usr/bin/env python3
"""The resident Pyrefly driver's equality harness (#1508, amendment A4).

It qualifies one driver binary for one Pyrefly pin. For each corpus it copies the corpus's
Python files and root configs into a private server worktree (and its site-packages, if any,
into a private copy), runs the driver there as Trellis would, with the batch row's `pyrefly
check` arguments, and checks against the pinned CLI, `pyrefly check --report-scip`, run on the
same tree with the same arguments:

1. full: the driver's full emission equals the CLI's index byte for byte (metadata, every
   document, and the external symbols), on the base tree and again at the end;
2. steps: after each edit, the delta's artifact holds exactly the documents the reply says it
   emitted; every re-emitted document the CLI emits is among them and equals the CLI's output
   for the edited tree; every other document's CLI output is unchanged from the base in its
   admitted evidence (the delta is closed). A document passes on byte equality, or else on
   admitted-evidence equality (`scip_read.evidence`: every field Decision 0002 digests, each
   symbol's relationships included, #1545), which the result records for the step and for its
   revert (owner ruling C3 (a), 2026-12-03: the bar is admitted evidence; a docstring inherited
   in hover text is presentation). A step
   marked `expect: reload` must make the driver ask for a new server, after which a new
   driver's full emission equals the CLI's; `expect: escalate` must give a full emission equal
   to the CLI's. A step with `allowFull: REASON` may also give a full emission, equal to the
   CLI's, for that reason (#1767). Each step is reverted, and the revert must equal the base again;
3. cancel: a full emission cancelled in band is answered `cancelled`, for that request, within
   2 s; a delta cancelled in band is answered `cancelled` at its revision, and the next delta
   from that revision applies the cancelled step;
4. echo: every `done` reply's echoed hashes name the worktree's text, and cover every document
   of its artifact.

It fails closed: every read from the driver and every CLI run is bounded, any error or timeout
fails the corpus, and the result is written in every case. The first mismatching artifacts are
kept beside the result. The result holds no host paths.

usage:
  harness.py --driver BIN --pyrefly BIN --out RESULT.json --scratch DIR
             --corpus NAME=PATH[:STEPS.json] ... [--site NAME=SITE_PACKAGES] [--generate NAME=COUNT]
             [--timeout SECS]

STEPS.json is a list of {"id", "kind", "replace"?: {path: [[old, new], ...]}, "add"?: {path:
text}, "delete"?: [path], "site"?: {path: [[old, new], ...]}, "siteAdd"?: {path: text},
"siteLink"?: {path: name}, "linkedTarget"?: {name: [[old, new], ...]}, "expect"?, "allowFull"?}:
`old` occurs once in the base text; `site` and `siteAdd` edit the corpus's site-packages copy.
`siteLink` first moves each named site-packages file out of the directory, leaves a symbolic link
to it in its place and takes a full emission; `linkedTarget` then edits the moved file through its name,
so the link itself is unchanged; the link is undone after the step. `--generate` makes COUNT steps from the corpus (`edits.py`).
"""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import queue
import shutil
import statistics
import subprocess
import sys
import threading
import time
import uuid

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.append(str(HERE.parent / "resident-ra"))
import scip_read  # noqa: E402
import edits as edit_gen  # noqa: E402
import python_plan  # noqa: E402

# 2: each delta revert's byte and admitted-evidence counts are recorded, as #1545's version 3
# of the rust-analyzer harness records them; the comparison has compared relationships since 1.
HARNESS_VERSION = 2
CANCEL_GRACE = 2.0
CANCEL_ATTEMPTS = 3
SKIP_DIRS = {".git", "target", ".trellis", "node_modules", "__pycache__", ".venv", "venv", "vendor"}
# Trellis's root config inputs (`capture_records::ROOT_CONFIG_INPUTS`, the #64 boundary as #1508
# amends it), which reach a run's worktree with the documents; `test_harness.py` keeps this list
# equal to the Rust one. A corpus copy holds them as a trusted run's worktree does.
ROOT_CONFIGS = (
    "package.json",
    "tsconfig.json",
    "jsconfig.json",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "Cargo.toml",
    "Cargo.lock",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
    "gradle.properties",
    "pyproject.toml",
    "requirements.txt",
    "uv.lock",
    "poetry.lock",
    "Pipfile",
    "Pipfile.lock",
    "pnpm-workspace.yaml",
    "setup.cfg",
    "pyrightconfig.json",
    "lsif-java.json",
    "pyrefly.toml",
    ".pyrefly.toml",
    "mypy.ini",
    "pytest.ini",
    ".pytest.ini",
    "pytest.toml",
    ".pytest.toml",
    "tox.ini",
)
# The batch row's arguments (#1506): Trellis's default SCIP project name and version, and the
# worktree's own config, which Trellis writes when the checkout has none.
PROJECT_NAME, PROJECT_VERSION = "trellis-workspace", "0"
PROJECT_CONFIG = b"# Written by Trellis: the checkout supplies no pyproject.toml to this Pyrefly run.\n"
MODULE_NAMES = "producer-config/pyrefly-module-names.json"


class HarnessError(Exception):
    """A failure that ends a corpus: a timeout, a dead driver, a malformed or unexpected reply."""


def tree_rss_kib(pid):
    out = subprocess.run(["ps", "-axo", "pid=,ppid=,rss="], capture_output=True, text=True).stdout
    rows = [tuple(map(int, line.split())) for line in out.splitlines() if line.strip()]
    group, grew = {pid}, True
    while grew:
        grew = False
        for p, pp, _ in rows:
            if pp in group and p not in group:
                group.add(p)
                grew = True
    return sum(r for p, _, r in rows if p in group)


class Driver:
    """One driver process. Every read has a deadline; a dead or silent driver is an error."""

    def __init__(self, command, cwd, env, log, timeout):
        self.t0 = time.monotonic()
        self.process = subprocess.Popen(command, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=open(log, "w"), bufsize=0)
        self.lines = queue.Queue()
        self.peak = 0
        threading.Thread(target=self._read, daemon=True).start()
        threading.Thread(target=self._sample, daemon=True).start()
        self.ready = self.read(timeout)
        self.warmup = time.monotonic() - self.t0

    def _read(self):
        for line in iter(self.process.stdout.readline, b""):
            self.lines.put(line)
        self.lines.put(None)

    def _sample(self):
        while self.process.poll() is None:
            try:
                self.peak = max(self.peak, tree_rss_kib(self.process.pid))
            except Exception:
                pass
            time.sleep(0.5)

    def rss(self):
        return tree_rss_kib(self.process.pid)

    def read(self, timeout):
        try:
            line = self.lines.get(timeout=timeout)
        except queue.Empty:
            raise HarnessError("no reply within {0:.1f}s".format(timeout))
        if line is None:
            raise HarnessError("driver ended")
        try:
            reply = json.loads(line)
        except ValueError:
            raise HarnessError("malformed reply line")
        if not isinstance(reply, dict):
            raise HarnessError("malformed reply line")
        return reply

    def write(self, value):
        try:
            self.process.stdin.write((json.dumps(value) + "\n").encode())
            self.process.stdin.flush()
        except OSError as error:
            raise HarnessError("write to driver failed: {0}".format(error))

    def stop(self):
        try:
            self.process.stdin.close()
        except OSError:
            pass
        try:
            self.process.wait(60)
        except subprocess.TimeoutExpired:
            self.process.kill()  # the process this harness started
            self.process.wait()


def echo_problems(reply, worktree):
    """What is wrong with a `done` reply's echo: it must be there, name the worktree's text for
    every path, and cover every document of the artifact."""
    documents = reply.get("documents")
    if not isinstance(documents, list):
        return ["no analysed-text echo"]
    problems, echoed = [], set()
    for entry in documents:
        path = entry.get("path") if isinstance(entry, dict) else None
        if not isinstance(path, str):
            problems.append("malformed echo entry")
            continue
        echoed.add(path)
        try:
            actual = hashlib.sha256((Path(worktree) / path).read_bytes()).hexdigest()
        except OSError:
            actual = None
        if actual != entry.get("sha256"):
            problems.append("echoed hash of {0} differs from the worktree".format(path))
    _, docs, _, _ = scip_read.load(reply["artifact"])
    for path in sorted(set(docs) - echoed):
        problems.append("emitted {0} without an echo".format(path))
    return problems


def expected_mode(step, mode, reason):
    """Whether a step's reply mode is the one it expects, or a full emission its `allowFull`
    reason permits."""
    return mode == step["expect"] or (mode == "full" and reason is not None
                                      and reason == step.get("allowFull"))


def delta_probe_step(steps):
    """The step the cancelled-delta probe applies: the first that must stay a delta and edits
    only Python files."""
    return next((s for s in steps if s.get("expect") == "delta" and "allowFull" not in s
                 and list(s.get("replace", {})) and all(p.endswith(".py") for p in s["replace"])),
                None)


def first_difference(left, right):
    """A short description of the first difference between two SCIP indexes, or None."""
    a, b = Path(left).read_bytes(), Path(right).read_bytes()
    if a == b:
        return None
    order_a, docs_a, ext_a, meta_a = scip_read.load(left)
    order_b, docs_b, ext_b, meta_b = scip_read.load(right)
    if meta_a != meta_b:
        return "metadata: {0} vs {1}".format(scip_read.metadata(meta_a), scip_read.metadata(meta_b))
    if order_a != order_b:
        missing = sorted(set(order_b) - set(order_a))[:3]
        extra = sorted(set(order_a) - set(order_b))[:3]
        if missing or extra:
            return "documents: missing {0}, extra {1}".format(missing, extra)
        return "document order differs"
    for path in order_a:
        if docs_a[path] != docs_b[path]:
            return "document {0}: {1}".format(path, scip_read.explain(docs_a[path], docs_b[path]))
    if ext_a != ext_b:
        if sorted(ext_a) == sorted(ext_b):
            return "external symbols in another order ({0})".format(len(ext_a))
        return "external symbols: {0} vs {1}".format(len(ext_a), len(ext_b))
    return "bytes differ (lengths {0} and {1})".format(len(a), len(b))


def copy_corpus(source, worktree):
    """The corpus as Trellis would capture it for a Pyrefly run: its Python files (tracked or
    not ignored, in a git checkout) and the Python root configs."""
    source = Path(source)
    if (source / ".git").exists():
        listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
                                 "--", "*.py"], cwd=source, capture_output=True, check=True).stdout
        files = [name for name in listed.decode().split("\0") if name]
        files = [f for f in files if not set(Path(f).parts) & SKIP_DIRS and (source / f).is_file()]
    else:
        files = [str(p.relative_to(source)) for p in source.rglob("*.py")
                 if not set(p.relative_to(source).parts) & SKIP_DIRS]
    files += [name for name in ROOT_CONFIGS if (source / name).is_file()]
    for name in sorted(set(files)):
        target = worktree / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / name, target)
    if not (worktree / "pyproject.toml").exists():
        (worktree / "pyproject.toml").write_bytes(PROJECT_CONFIG)


class Corpus:
    def __init__(self, args, name, source, steps, site, scratch, home):
        self.args, self.name = args, name
        self.dir = scratch / name
        if self.dir.exists():
            shutil.rmtree(self.dir)
        self.server = self.dir / "server"
        self.worktree = self.server / "worktree"
        self.worktree.mkdir(parents=True)
        (self.server / "out").mkdir()
        copy_corpus(source, self.worktree)
        self.worktree = Path(os.path.realpath(self.worktree))
        self.site = None
        if site:
            self.site = Path(os.path.realpath(self.dir)) / "site-packages"
            shutil.copytree(site, self.site, symlinks=False)
        self.mismatches = Path(args.mismatch_dir)
        self.env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "LANG": "C.UTF-8"}
        self.steps_path = steps
        self.revision = 0
        self.base = None
        self.driver = None
        self.starts = 0
        self.project_root = None
        self.record = {"corpus": name, "checks": {}, "steps": [], "failures": [], "mismatches": []}

    def fail(self, what):
        self.record["failures"].append(what)
        print("FAIL {0}: {1}".format(self.name, what), flush=True)

    def check_args(self):
        """The batch row's check arguments for the tree as it is now (#1506): its module roots
        as `--search-path`, with Pyrefly's heuristics off, and its module names."""
        args = ["--config", "pyproject.toml", "--report-scip-project-name", PROJECT_NAME,
                "--report-scip-project-version", PROJECT_VERSION, "--skip-interpreter-query",
                "--output-format", "omit-errors", "--summary=none",
                "--disable-search-path-heuristics=true"]
        paths = sorted(str(p.relative_to(self.worktree)) for p in self.worktree.rglob("*.py"))
        pyproject = self.worktree / "pyproject.toml"
        search, names = python_plan.plan(paths, pyproject.read_bytes() if pyproject.is_file() else None)
        for root in search:
            args += ["--search-path", root]
        if names:
            target = self.server / MODULE_NAMES
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(json.dumps(dict(sorted(names.items())), separators=(",", ":")))
            args += ["--module-names", str(target)]
        if self.site:
            args += ["--site-package-path", str(self.site), "--python-version", "3.12"]
        return args

    def start(self):
        sha = hashlib.sha256(Path(self.args.driver).read_bytes()).hexdigest()
        command = [str(Path(self.args.driver).resolve()), "--driver-sha256", sha, "--"] + self.check_args()
        self.starts += 1
        self.driver = Driver(command, self.worktree, self.env,
                             self.dir / "driver-{0}.stderr".format(self.starts), self.args.timeout)
        ready = self.driver.ready
        if ready.get("type") != "ready" or ready.get("driverSha256") != sha:
            raise HarnessError("bad ready line: {0}".format(ready))
        if ready.get("pyrefly") != self.args.pyrefly_version:
            self.fail("driver reports Pyrefly {0}".format(ready.get("pyrefly")))

    def cli(self, label):
        out = self.dir / (label + ".cli.scip")
        started = time.monotonic()
        try:
            result = subprocess.run([self.args.pyrefly, "check", "--report-scip", str(out)] + self.check_args(),
                                    cwd=self.worktree, env=self.env, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.PIPE, timeout=self.args.timeout)
        except subprocess.TimeoutExpired:
            raise HarnessError("pyrefly check timed out")
        # Exit 1 after writing the index is a type-error finding (#1506).
        if result.returncode not in (0, 1) or not out.is_file() or not scip_read.load(out)[0]:
            raise HarnessError("pyrefly check failed: {0}".format(result.stderr[-2000:].decode(errors="replace")))
        return out, time.monotonic() - started

    def request(self, op, changed=(), added=(), deleted=(), others=(), base=None, cancel=False):
        """One request. A `reload` reply restarts the driver, as Trellis does, and the new
        driver's full emission is the reply. With `cancel`, an in-band cancel follows it at once."""
        previous = self.revision
        self.revision += 1
        rid = uuid.uuid4().hex
        value = {"v": 1, "id": rid, "op": op, "revision": "r{0}".format(self.revision),
                 "projectRoot": self.project_root, "output": "out/{0}.scip".format(rid),
                 "changed": sorted(changed), "added": sorted(added), "deleted": sorted(deleted),
                 "others": sorted(others)}
        if op == "delta":
            value["from"] = "r{0}".format(previous)
            value["base"] = base or self.base
        started = time.monotonic()
        self.driver.write(value)
        if cancel:
            self.driver.write({"v": 1, "op": "cancel", "id": rid})
        reply = self.driver.read(CANCEL_GRACE if cancel else self.args.timeout)
        if reply.get("id") != rid:
            raise HarnessError("{0}: reply to another request: {1}".format(op, reply))
        reply["wall"] = time.monotonic() - started
        reply["revision"] = reply.get("revision", value["revision"])
        if reply.get("type") == "cancelled":
            return reply
        if reply.get("type") == "reload":
            self.driver.stop()
            self.start()
            reloaded = self.request("full")
            reloaded["reloaded"] = reply.get("reason") or "reload"
            reloaded["wall"] = time.monotonic() - started
            return reloaded
        if reply.get("type") != "done" or reply.get("mode") not in ("full", "delta"):
            raise HarnessError("{0}: unexpected reply {1}".format(op, reply))
        if reply["mode"] == "full":
            self.base = value["revision"]
        reply["artifact"] = self.server / value["output"]
        if not reply["artifact"].is_file():
            raise HarnessError("{0}: no artifact".format(op))
        for problem in echo_problems(reply, self.worktree):
            self.fail("{0}: {1}".format(op, problem))
        return reply

    def check_full(self, artifact, cli, label):
        difference = first_difference(artifact, cli)
        if difference is None:
            return True
        self.fail("{0}: full emission differs from the CLI: {1}".format(label, difference))
        if len(self.record["mismatches"]) < 3:
            kept = self.mismatches / "{0}-{1}".format(self.name, len(self.record["mismatches"]))
            kept.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(artifact, kept / "driver.scip")
            shutil.copyfile(cli, kept / "cli.scip")
            self.record["mismatches"].append({"label": label, "difference": difference, "kept": kept.name})
        return False

    def check_delta(self, reply, cli_docs, base_docs, where):
        """The artifact holds exactly what the reply says it emitted, every re-emitted document
        the CLI emits, each equal to the CLI's (bytes, else admitted evidence), and every other
        document's CLI output has the base's admitted evidence. Returns the counts."""
        _, docs, _, _ = scip_read.load(reply["artifact"])
        counts = {"bytesEqual": 0, "evidenceEqual": 0, "presentationOnlyInherited": []}
        for path, data in docs.items():
            # Every re-emitted document holds only fields SCIP 0.10.0 defines, at every depth.
            scip_read.check(data)
            other = cli_docs.get(path)
            if other == data:
                counts["bytesEqual"] += 1
            elif other is not None and scip_read.evidence(other) == scip_read.evidence(data):
                counts["evidenceEqual"] += 1
            else:
                self.fail("{0}: {1}: {2}".format(where, path, scip_read.explain(data, other or b"")))
        emitted, reemitted = set(reply.get("emitted", [])), set(reply.get("reemitted", []))
        if set(docs) != emitted:
            self.fail("{0}: the artifact holds {1}, the reply says {2}".format(where, sorted(docs), sorted(emitted)))
        if not emitted <= reemitted:
            self.fail("{0}: emitted documents outside the re-emitted set".format(where))
        for path in reemitted:
            if path in cli_docs and path not in docs:
                self.fail("{0}: {1} re-emitted without its output".format(where, path))
        for path in sorted(set(cli_docs) | set(base_docs)):
            if path in reemitted or cli_docs.get(path) == base_docs.get(path):
                continue
            new, old = cli_docs.get(path), base_docs.get(path)
            if new is not None and old is not None and scip_read.evidence(new) == scip_read.evidence(old):
                counts["presentationOnlyInherited"].append(path)
            else:
                self.fail("{0}: {1} changed outside the delta".format(where, path))
        return counts

    def print_driver_log(self, lines=60, size=16384):
        """The end of the driver's stderr, which only the scratch directory holds otherwise.
        Never raises: the failure it explains is recorded already."""
        path = self.dir / "driver-{0}.stderr".format(self.starts)
        try:
            with open(path, "rb") as log:
                log.seek(max(0, os.fstat(log.fileno()).st_size - size))
                data = log.read(size)
            if data:
                print("--- the end of {0}:".format(path.name))
                print("\n".join(data.decode(errors="replace").splitlines()[-lines:]), flush=True)
        except Exception:
            pass

    def run(self):
        print("== {0}".format(self.name), flush=True)
        try:
            self.run_checks()
        except HarnessError as error:
            self.fail("error: {0}".format(error))
            self.print_driver_log()
        except Exception as error:  # anything else fails closed too
            self.fail("error: {0!r}".format(error))
            self.print_driver_log()
        finally:
            if self.driver is not None:
                self.record["peakRssMiB"] = round(self.driver.peak / 1024)
                self.driver.stop()

    def run_checks(self):
        base_cli, cli_secs = self.cli("base")
        self.record["cliSecs"] = round(cli_secs, 2)
        order, cli_docs, _, meta = scip_read.load(base_cli)
        # The CLI's own project root, so a full emission can equal its bytes.
        self.project_root = scip_read.metadata(meta)["projectRoot"]
        self.record["documents"] = len(order)
        self.start()
        self.record["warmupSecs"] = round(self.driver.warmup, 3)
        full = self.request("full")
        self.record["firstFullSecs"] = round(full["wall"], 3)
        self.record["checks"]["fullBytesEqual"] = self.check_full(full["artifact"], base_cli, "base")
        full["artifact"].unlink()
        self.record["rssAfterFullMiB"] = round(self.driver.rss() / 1024)
        steps = self.load_steps()
        timings = []
        for step in steps:
            self.run_step(step, cli_docs, base_cli, timings)
        self.cancel_delta(steps, cli_docs, base_cli)
        final = self.request("full")
        self.record["checks"]["finalFullBytesEqual"] = self.check_full(final["artifact"], base_cli, "final")
        self.record["warmFullSecs"] = round(final["wall"], 3)
        final["artifact"].unlink()
        self.record["rssAfterStepsMiB"] = round(self.driver.rss() / 1024)
        if timings:
            self.record["delta"] = summary(timings)
        self.cancel_full()

    def edited(self, step):
        """The step's documents as Trellis lists them: Python changed, added and deleted, and
        the other files."""
        changed = list(step.get("replace", {}))
        added, deleted = list(step.get("add", {})), list(step.get("delete", []))
        python = lambda paths: sorted(p for p in paths if p.endswith(".py"))
        others = sorted(p for p in changed + added + deleted if not p.endswith(".py"))
        return python(changed), python(added), python(deleted), others

    def link_site(self, links, base_cli):
        """Move each site-packages file `links` names out of the directory, leave a symbolic link
        to it in its place, and take a full emission there: it must equal the CLI's, which reads
        through the link."""
        targets = self.dir / "site-targets"
        targets.mkdir(exist_ok=True)
        for path, name in links.items():
            (self.site / path).rename(targets / name)
            (self.site / path).symlink_to(targets / name)
        full = self.request("full")
        self.check_full(full["artifact"], base_cli, "linked site-packages")
        full["artifact"].unlink()

    def unlink_site(self, links, base_cli):
        targets = self.dir / "site-targets"
        for path, name in links.items():
            (self.site / path).unlink()
            (targets / name).rename(self.site / path)
        full = self.request("full")
        self.check_full(full["artifact"], base_cli, "unlinked site-packages")
        full["artifact"].unlink()

    def run_step(self, step, cli_docs, base_cli, timings):
        sid = step.get("id")
        links = step.get("siteLink", {})
        if links:
            if not self.site:
                raise HarnessError("step {0} links site-packages, which the corpus has none of".format(sid))
            self.link_site(links, base_cli)
        saved = self.apply(step)
        changed, added, deleted, others = self.edited(step)
        reply = self.request("delta", changed=changed, added=added, deleted=deleted, others=others)
        mode = "reload" if reply.get("reloaded") else reply["mode"]
        if mode == "delta":
            timings.append(reply["wall"])
        row = {"id": sid, "kind": step.get("kind"), "mode": mode,
               "reason": reply.get("reloaded") or reply.get("reason"), "secs": round(reply["wall"], 3)}
        cli, _ = self.cli("step")
        _, step_docs, _, _ = scip_read.load(cli)
        if mode in ("full", "reload"):
            self.check_full(reply["artifact"], cli, "step {0}".format(sid))
        else:
            row.update(self.check_delta(reply, step_docs, cli_docs, "step {0}".format(sid)))
            row["reemitted"] = len(reply.get("reemitted", []))
        expect = step.get("expect")
        if expect and not expected_mode(step, mode, row["reason"]):
            self.fail("step {0} ({1}): expected {2}, got {3}".format(sid, step.get("kind"), expect, mode))
        reply["artifact"].unlink()
        self.revert(step, saved)
        back = self.request("delta", changed=changed, added=deleted, deleted=added, others=others)
        if back.get("reloaded") or back["mode"] == "full":
            self.check_full(back["artifact"], base_cli, "revert {0}".format(sid))
        else:
            counts = self.check_delta(back, cli_docs, cli_docs, "revert {0}".format(sid))
            row["revertBytesEqual"], row["revertEvidenceEqual"] = counts["bytesEqual"], counts["evidenceEqual"]
        back["artifact"].unlink()
        cli.unlink()
        if links:
            self.unlink_site(links, base_cli)
        self.record["steps"].append(row)
        print("step {0} {1} {2} {3:.3f}s".format(sid, step.get("kind"), mode, reply["wall"]), flush=True)

    def cancel_delta(self, steps, cli_docs, base_cli):
        """A delta cancelled in band leaves its step pending: the driver answers `cancelled` at
        the request's revision, and the next delta from there applies it."""
        step = delta_probe_step(steps)
        if step is None:
            return
        saved = self.apply(step)
        changed, _, _, _ = self.edited(step)
        reply = self.request("delta", changed=changed, cancel=True)
        record = {"step": step.get("id"), "reply": reply.get("type"), "secs": round(reply["wall"], 3)}
        cli, _ = self.cli("cancel")
        _, step_docs, _, _ = scip_read.load(cli)
        if reply.get("type") == "cancelled":
            if reply.get("revision") != "r{0}".format(self.revision):
                self.fail("cancelled delta: driver at {0}".format(reply.get("revision")))
            after = self.request("delta")
            if after.get("reloaded") or after["mode"] == "full":
                self.fail("cancelled delta: the next delta was {0}".format(after.get("reloaded") or "full"))
                self.check_full(after["artifact"], cli, "after cancel")
            else:
                self.check_delta(after, step_docs, cli_docs, "after cancel")
                if not set(changed) <= set(after.get("reemitted", [])):
                    self.fail("cancelled delta: the pending step was not applied")
            after["artifact"].unlink()
        elif reply.get("type") == "done":
            record["inconclusive"] = "completed first"
            reply["artifact"].unlink()
        cli.unlink()
        self.revert(step, saved)
        back = self.request("delta", changed=changed)
        if back.get("reloaded") or back["mode"] == "full":
            self.check_full(back["artifact"], base_cli, "revert after cancel")
        else:
            self.check_delta(back, cli_docs, cli_docs, "revert after cancel")
        back["artifact"].unlink()
        self.record["cancelDelta"] = record

    def cancel_full(self):
        """A full emission cancelled in band is answered `cancelled`, for that request, in time."""
        attempts = []
        for _ in range(CANCEL_ATTEMPTS):
            try:
                reply = self.request("full", cancel=True)
            except HarnessError as error:
                self.record["cancelFull"] = {"attempts": attempts, "reason": str(error)}
                self.fail("cancel: not acknowledged: {0}".format(error))
                return
            if reply.get("type") == "cancelled":
                attempts.append({"outcome": "cancelled", "secs": round(reply["wall"], 3)})
                self.record["cancelFull"] = {"attempts": attempts}
                return
            attempts.append({"outcome": "completed first"})
            reply["artifact"].unlink()
        self.record["cancelFull"] = {"attempts": attempts}
        self.fail("cancel: no cancel demonstrated")

    def load_steps(self):
        if self.steps_path:
            return json.loads(Path(self.steps_path).read_text())
        count = self.args.generate.get(self.name, 0)
        return edit_gen.generate(self.worktree, count, 1508) if count else []

    def apply(self, step):
        """Apply a step; returns what reverting it needs."""
        saved = {}

        def splice(root, path, pairs):
            target = root / path
            text = target.read_text()
            saved[target] = text
            for old, new in pairs:
                if text.count(old) != 1:
                    raise HarnessError("step {0}: {1!r} is not unique in {2}".format(step.get("id"), old, path))
                text = text.replace(old, new)
            target.write_text(text)

        def create(root, path, text):
            target = root / path
            if target.exists():
                raise HarnessError("step {0} adds {1}, which exists".format(step.get("id"), path))
            target.parent.mkdir(parents=True, exist_ok=True)
            saved[target] = None
            target.write_text(text)

        for path, pairs in step.get("replace", {}).items():
            splice(self.worktree, path, pairs)
        for path, text in step.get("add", {}).items():
            create(self.worktree, path, text)
        for path in step.get("delete", []):
            target = self.worktree / path
            saved[target] = target.read_text()
            target.unlink()
        if (step.get("site") or step.get("siteAdd")) and not self.site:
            raise HarnessError("step {0} edits site-packages, which the corpus has none of".format(step.get("id")))
        for path, pairs in step.get("site", {}).items():
            splice(self.site, path, pairs)
        for path, text in step.get("siteAdd", {}).items():
            create(self.site, path, text)
        for name, pairs in step.get("linkedTarget", {}).items():
            splice(self.dir / "site-targets", name, pairs)
        return saved

    def revert(self, step, saved):
        for target, text in saved.items():
            if text is None:
                target.unlink()
                parent = target.parent
                while parent not in (self.worktree, self.site) and not any(parent.iterdir()):
                    parent.rmdir()
                    parent = parent.parent
            else:
                target.write_text(text)


def pct(values, q):
    values = sorted(values)
    k = (len(values) - 1) * q
    lo, hi = int(k), min(int(k) + 1, len(values) - 1)
    return values[lo] + (values[hi] - values[lo]) * (k - lo)


def summary(values):
    return {"n": len(values), "p50": round(pct(values, 0.5), 3), "p95": round(pct(values, 0.95), 3),
            "max": round(max(values), 3), "mean": round(statistics.mean(values), 3)}


def pairs(values):
    out = {}
    for value in values or []:
        name, _, rest = value.partition("=")
        out[name] = rest
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--driver", required=True)
    parser.add_argument("--pyrefly", required=True, help="the pinned `pyrefly` CLI")
    parser.add_argument("--pyrefly-version", help="the version the driver must report "
                        "(default: the CLI's `pyrefly --version`)")
    parser.add_argument("--out", required=True)
    parser.add_argument("--scratch", required=True)
    parser.add_argument("--corpus", action="append", required=True)
    parser.add_argument("--site", action="append", help="NAME=SITE_PACKAGES for a corpus")
    parser.add_argument("--generate", action="append")
    parser.add_argument("--timeout", type=float, default=600.0,
                        help="the bound on every driver reply and CLI run, in seconds")
    parser.add_argument("--mismatch-dir", help="where the first mismatching artifacts are kept "
                        "(default: `mismatches` beside --out)")
    args = parser.parse_args()
    args.generate = {name: int(count) for name, count in pairs(args.generate).items()}
    args.mismatch_dir = args.mismatch_dir or str(Path(args.out).resolve().parent / "mismatches")
    args.pyrefly = str(Path(args.pyrefly).resolve())
    if not args.pyrefly_version:
        printed = subprocess.run([args.pyrefly, "--version"], capture_output=True, text=True, timeout=120)
        args.pyrefly_version = printed.stdout.strip().removeprefix("pyrefly ")
        if printed.returncode != 0 or not args.pyrefly_version:
            raise SystemExit("cannot read the CLI's Pyrefly version")
    sites = pairs(args.site)
    Path(args.out).resolve().parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(args.scratch).resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    home = scratch / "home"
    home.mkdir(exist_ok=True)
    corpora = []
    for name, spec in pairs(args.corpus).items():
        path, _, steps = spec.partition(":")
        corpus = Corpus(args, name, Path(path), steps or None, sites.get(name), scratch, home)
        corpus.run()
        corpora.append(corpus.record)
    failures = sum(len(record["failures"]) for record in corpora)
    steps = sum(len(record["steps"]) for record in corpora)
    result = {
        "harnessVersion": HARNESS_VERSION,
        "pyreflyVersion": args.pyrefly_version,
        "driverSha256": hashlib.sha256(Path(args.driver).read_bytes()).hexdigest(),
        "recordedOn": datetime.date.today().isoformat(),
        "corpora": [record["corpus"] for record in corpora],
        "steps": steps,
        "result": "passed" if failures == 0 and corpora else "failed",
        "details": corpora,
    }
    Path(args.out).write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps({k: v for k, v in result.items() if k != "details"}))
    sys.exit(0 if result["result"] == "passed" else 1)


if __name__ == "__main__":
    main()
