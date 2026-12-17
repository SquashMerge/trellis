#!/usr/bin/env python3
"""The resident rust-analyzer driver's equality harness (#1419 design §6, amendment A4).

It qualifies one driver binary for one rust-analyzer pin. For each corpus it runs the driver as
Trellis would (under `rustup run <toolchain>`, in a private copy of the corpus) and checks:

1. full: the driver's full emission is byte-identical to `rust-analyzer scip .`, as a whole
   index, on the base tree and once more at the end;
2. order: every document the CLI emits, emitted alone (a one-document delta), equals its bytes
   in the CLI's full run, and is the only document of its artifact;
3. steps: after each edit, the delta's artifact holds exactly the documents the reply says it
   emitted, every re-emitted document the CLI emits is among them and equals the CLI's output
   for the edited tree, every other document's CLI output is unchanged from the base (the
   delta is closed), a step marked `expect: escalate` escalates to a full emission equal to the
   CLI's, and a step marked `expect: reload` (a build-script or proc-macro input) makes the
   driver ask for a restart, after which a new driver's full emission equals the CLI's. Each
   step is reverted, and the revert must equal the base again. A document passes on byte
   equality, or else on admitted-evidence equality (#1417 A5: `scip_read.evidence`, every field
   Decision 0002 digests, each symbol's relationships included, #1545), which the result
   records for the step and for its revert;
4. cancel (A2): a full emission cancelled in band is answered `cancelled`, for that request,
   within 2 s. A request that completed first proves nothing and is retried; a timeout, any
   other reply, or no demonstrated cancel fails;
5. expansions (#1690 A4, harness version 4): every `done` names a sidecar whose length and
   SHA-256 it echoes, holding one entry per document of the artifact, in its order. The full
   sidecar is byte-identical at the start and at the end; a document emitted alone has its full
   run's entry; after each edit, a fresh full emission of the edited tree is made, every
   re-emitted document's entry equals the fresh one, and every inherited document's base entry
   equals the fresh one too (an inherited entry compared with the base alone proves nothing).
   A step marked `sidecarOnly` must leave some document's SCIP bytes unchanged while its records
   change (its text hash aside), so the plan proves the driver re-emits or escalates for a
   sidecar-only change. A protocol-1 driver (before #1690) has no sidecar: it is run with the
   checks above and none of these, and the result records `driverProtocol`.

It fails closed: every read from the driver and every CLI run is bounded, any error or timeout
fails the corpus, and the result is written in every case. The first mismatching artifacts of a
full emission are kept beside the result, and the first difference is printed and recorded.
Every `done` reply's echoed document hashes are checked against the worktree.

usage:
  harness.py --driver BIN --toolchain 1.99.1 --out RESULT.json --scratch DIR
             --corpus NAME=PATH[:STEPS.json] ... [--generate NAME=COUNT] [--timeout SECS]
             [--shard K/N]

STEPS.json is a list of {"id", "kind", "files": {path: [[start, end, text], ...]}, "add"?:
{path: text}, "delete"?: [path], "expect"?, "sidecarOnly"?}: byte offsets into the base text of edited files
(`edits.py` writes them), files the step creates, and files it removes. `--generate` makes COUNT steps from
the base index instead. The result also records warm-up, resident set sizes and each step's
edit-to-emission time, and holds no host paths.

`--shard K/N` splits one qualification over N runs (#1533): each run makes every check of every
corpus except that the order and steps checks cover only the documents and steps whose index is
K modulo N. Every shard still checks the full emission at the start and the end, and the cancel.
A shard records, for each corpus, the SHA-256 of its whole document manifest (the CLI's paths in
order) and of its whole step plan (every step's id and edit), and the indexes it checked.
`merge.py` joins the N results into one record only when the fingerprints agree and the checked
indexes cover every document and step exactly once.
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

sys.path.insert(0, str(Path(__file__).resolve().parent))
import scip_read  # noqa: E402
import edits as edit_gen  # noqa: E402

# 3: admitted-evidence equality compares relationships and refuses unknown SCIP fields (#1545).
# 4: protocol 2, and the expansion sidecar's oracles (#1690).
HARNESS_VERSION = 4
# The driver protocols the harness speaks; the driver's `ready` line says which it is.
PROTOCOLS = (1, 2)
SIDECAR_FORMAT = 1
IGNORE = shutil.ignore_patterns(".git", "target", ".trellis", "node_modules")
# A2: a cancelled use must be acknowledged within this.
CANCEL_GRACE = 2.0
CANCEL_ATTEMPTS = 3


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


def cancel_probe(driver, project_root, protocol=2):
    """A2: cancel a full emission in band. Returns (passed, record). The cancel is written right
    after the request, so the driver has it queued before its emission can end; a request that
    still completed first is inconclusive and retried."""
    attempts = []
    for _ in range(CANCEL_ATTEMPTS):
        rid = uuid.uuid4().hex
        request = {"v": protocol, "id": rid, "op": "full", "revision": "cancel-" + rid,
                   "projectRoot": project_root, "output": "out/{0}.scip".format(rid),
                   "changed": [], "added": [], "deleted": [], "others": []}
        if protocol >= 2:
            request["expansions"] = "out/{0}.rax.json".format(rid)
        driver.write(request)
        started = time.monotonic()
        driver.write({"v": protocol, "op": "cancel", "id": rid})
        try:
            reply = driver.read(CANCEL_GRACE)
        except HarnessError as error:
            attempts.append({"outcome": str(error)})
            return False, {"attempts": attempts, "reason": "cancel not acknowledged: {0}".format(error)}
        secs = round(time.monotonic() - started, 3)
        kind, same = reply.get("type"), reply.get("id") == rid
        if kind == "cancelled" and same:
            attempts.append({"outcome": "cancelled", "secs": secs})
            return True, {"attempts": attempts, "secs": secs}
        if kind == "done" and same:
            attempts.append({"outcome": "completed first", "secs": secs})
            continue
        attempts.append({"outcome": "unexpected {0}".format(kind)})
        return False, {"attempts": attempts, "reason": "unexpected reply to a cancel: {0}".format(kind)}
    return False, {"attempts": attempts, "reason": "no cancel demonstrated"}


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


def load_sidecar(reply):
    """A `done` reply's sidecar: (entries by path, problems). It must be where the request said,
    with the length and SHA-256 the reply echoes, in format 1, with one entry for each document
    of the artifact, in the artifact's order."""
    echoed = reply.get("expansions")
    path = reply.get("sidecar")
    if not isinstance(echoed, dict) or path is None:
        return {}, ["no expansions echo"]
    try:
        data = Path(path).read_bytes()
    except OSError:
        return {}, ["no sidecar"]
    problems = []
    if echoed.get("bytes") != len(data) or echoed.get("sha256") != hashlib.sha256(data).hexdigest():
        problems.append("the sidecar differs from its echo")
    try:
        sidecar = json.loads(data)
    except ValueError:
        return {}, problems + ["malformed sidecar"]
    if not isinstance(sidecar, dict) or sidecar.get("v") != SIDECAR_FORMAT or not isinstance(
            sidecar.get("documents"), list):
        return {}, problems + ["sidecar is not format {0}".format(SIDECAR_FORMAT)]
    paths = [entry.get("path") if isinstance(entry, dict) else None for entry in sidecar["documents"]]
    order, _, _, _ = scip_read.load(reply["artifact"])
    if paths != list(order):
        problems.append("the sidecar's documents differ from the artifact's")
    return {entry["path"]: entry for entry in sidecar["documents"] if isinstance(entry, dict)}, problems


def records(entry):
    """A sidecar entry without its text hash: what it says about the document's expansions."""
    if not isinstance(entry, dict):
        return entry
    return {key: value for key, value in entry.items() if key != "sha256"}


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
        at = next(i for i, (x, y) in enumerate(zip(order_a, order_b)) if x != y)
        return "document order differs at {0}: {1} vs {2}".format(at, order_a[at], order_b[at])
    for path in order_a:
        if docs_a[path] != docs_b[path]:
            return "document {0}: {1}".format(path, scip_read.explain(docs_a[path], docs_b[path]))
    if ext_a != ext_b:
        if sorted(ext_a) == sorted(ext_b):
            return "external symbols in another order ({0})".format(len(ext_a))
        return "external symbols: {0} vs {1}".format(len(ext_a), len(ext_b))
    at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    return "bytes differ at offset {0} (lengths {1} and {2})".format(at, len(a), len(b))


class Corpus:
    def __init__(self, args, name, source, steps, scratch, home):
        self.args, self.name = args, name
        self.dir = scratch / name
        if self.dir.exists():
            shutil.rmtree(self.dir)
        self.server = self.dir / "server"
        self.worktree = self.server / "worktree"
        shutil.copytree(source, self.worktree, ignore=IGNORE, symlinks=False)
        (self.server / "out").mkdir()
        self.worktree = Path(os.path.realpath(self.worktree))
        self.mismatches = Path(args.mismatch_dir)
        self.env = dict(os.environ)
        # rustup and cargo keep their real homes; everything else gets a private HOME.
        self.env.setdefault("RUSTUP_HOME", os.path.expanduser("~/.rustup"))
        self.env.setdefault("CARGO_HOME", os.path.expanduser("~/.cargo"))
        self.env.update({"HOME": str(home), "CARGO_TARGET_DIR": str(self.dir / "target"),
                         "RUSTUP_AUTO_INSTALL": "0", "RA_LOG": "error"})
        for key in ("RUSTUP_TOOLCHAIN", "RUSTC_WRAPPER", "TRELLIS_SEARCH_MODEL"):
            self.env.pop(key, None)
        self.steps_path = steps
        self.project_root = "file://" + str(self.worktree)
        self.revision = 0
        self.base = None
        self.driver = None
        self.starts = 0
        self.protocol = None
        self.record = {"corpus": name, "checks": {}, "steps": [], "failures": [], "mismatches": []}

    def fail(self, what):
        self.record["failures"].append(what)
        print("FAIL {0}: {1}".format(self.name, what), flush=True)

    def start(self):
        sha = hashlib.sha256(Path(self.args.driver).read_bytes()).hexdigest()
        command = ["rustup", "run", self.args.toolchain, str(Path(self.args.driver).resolve()),
                   "--driver-sha256", sha]
        self.starts += 1
        self.driver = Driver(command, self.worktree, self.env,
                             self.dir / "driver-{0}.stderr".format(self.starts), self.args.timeout)
        ready = self.driver.ready
        if ready.get("type") != "ready" or ready.get("driverSha256") != sha:
            raise HarnessError("bad ready line: {0}".format(ready))
        protocol = ready.get("v")
        if protocol not in PROTOCOLS or (protocol >= 2 and ready.get("expansions") != SIDECAR_FORMAT):
            raise HarnessError("not protocol 1, or protocol 2 with sidecar format {0}: {1}".format(
                SIDECAR_FORMAT, ready))
        if self.protocol is not None and protocol != self.protocol:
            raise HarnessError("a restarted driver speaks protocol {0}, not {1}".format(protocol, self.protocol))
        self.protocol = protocol
        if ready.get("rustAnalyzer") != self.args.rust_analyzer:
            self.fail("driver reports {0}".format(ready.get("rustAnalyzer")))

    def cli(self, label):
        out = self.dir / (label + ".cli.scip")
        started = time.monotonic()
        try:
            result = subprocess.run(
                ["rustup", "run", self.args.toolchain, "rust-analyzer", "scip", ".", "--output", str(out)],
                cwd=self.worktree, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                timeout=self.args.timeout)
        except subprocess.TimeoutExpired:
            raise HarnessError("rust-analyzer scip timed out")
        if result.returncode != 0 or not out.is_file():
            raise HarnessError("rust-analyzer scip failed: {0}".format(result.stderr[-2000:].decode(errors="replace")))
        return out, time.monotonic() - started

    def request(self, op, changed=(), added=(), deleted=(), others=(), base=None):
        """One request. A `reload` reply (a build input changed) restarts the driver, as Trellis
        does, and the new driver's full emission is the reply."""
        previous = self.revision
        self.revision += 1
        rid = uuid.uuid4().hex
        value = {"v": self.protocol, "id": rid, "op": op, "revision": "r{0}".format(self.revision),
                 "projectRoot": self.project_root, "output": "out/{0}.scip".format(rid),
                 "changed": sorted(changed), "added": sorted(added), "deleted": sorted(deleted),
                 "others": sorted(others)}
        if self.protocol >= 2:
            value["expansions"] = "out/{0}.rax.json".format(rid)
        if op == "delta":
            value["from"] = "r{0}".format(previous)
            value["base"] = base or self.base
        started = time.monotonic()
        self.driver.write(value)
        reply = self.driver.read(self.args.timeout)
        if reply.get("id") != rid:
            raise HarnessError("{0}: reply to another request: {1}".format(op, reply))
        if reply.get("type") == "reload":
            self.driver.stop()
            self.start()
            reloaded = self.request("full")
            reloaded["reloaded"] = reply.get("reason") or "reload"
            reloaded["wall"] = time.monotonic() - started
            return reloaded
        reply["wall"] = time.monotonic() - started
        if reply.get("type") != "done" or reply.get("mode") not in ("full", "delta"):
            raise HarnessError("{0}: unexpected reply {1}".format(op, reply))
        if reply["mode"] == "full":
            self.base = value["revision"]
        reply["artifact"] = self.server / value["output"]
        if not reply["artifact"].is_file():
            raise HarnessError("{0}: no artifact".format(op))
        for problem in echo_problems(reply, self.worktree):
            self.fail("{0}: {1}".format(op, problem))
        if self.protocol < 2:
            # No sidecar: every sidecar comparison below is over nothing.
            reply["sidecar"], reply["entries"] = None, {}
            return reply
        reply["sidecar"] = self.server / value["expansions"]
        reply["entries"], problems = load_sidecar(reply)
        for problem in problems:
            self.fail("{0}: {1}".format(op, problem))
        return reply

    @staticmethod
    def sidecar_bytes(reply):
        """A reply's sidecar bytes; none for a protocol-1 driver."""
        return Path(reply["sidecar"]).read_bytes() if reply.get("sidecar") else b""

    @staticmethod
    def discard(reply):
        """Remove a reply's artifact and sidecar."""
        for key in ("artifact", "sidecar"):
            path = reply.get(key)
            if path is not None and Path(path).exists():
                Path(path).unlink()

    def compare_entries(self, entries, expected, paths, where):
        """Each of `paths` has the same entry in `entries` as in `expected`; returns how many."""
        equal = 0
        for path in sorted(paths):
            if path not in entries or path not in expected:
                self.fail("{0}: {1}: no sidecar entry to compare".format(where, path))
            elif entries[path] != expected[path]:
                self.fail("{0}: {1}: sidecar entry differs".format(where, path))
            else:
                equal += 1
        return equal

    def check_revert_sidecar(self, back, edited, base_entries, where):
        """After a revert, every document's entry equals the base's: a full revert's own, and
        for a delta revert, each re-emitted entry and each entry it inherits from the edited
        tree (`edited`, the revert's base). Comparing only the re-emitted entries would pass a
        sidecar-only change the revert left in place."""
        if back["mode"] == "full":
            held = dict(back["entries"])
        else:
            held = dict(edited, **back["entries"])
        return self.compare_entries(held, base_entries, set(base_entries) | set(held), where)

    def check_step_sidecar(self, reply, base_entries, fresh, base_docs, step_docs, where):
        """After an edit: each re-emitted entry equals the fresh full emission's, and each
        inherited document's base entry equals the fresh one. Returns the row fields, with the
        documents whose SCIP is unchanged from the base while their entry changed."""
        emitted = set(reply["entries"]) if reply["mode"] == "delta" else set(fresh)
        inherited = set(fresh) - emitted
        row = {"sidecarReemittedEqual": self.compare_entries(reply["entries"], fresh, emitted, where),
               "sidecarInheritedEqual": self.compare_entries(base_entries, fresh, inherited,
                                                             where + " (inherited)")}
        row["sidecarOnly"] = sorted(path for path in fresh
                                    if base_docs.get(path) == step_docs.get(path) is not None
                                    and records(base_entries.get(path)) != records(fresh[path]))
        return row

    def check_full(self, artifact, cli, label):
        """A full emission must equal the CLI's bytes; the first mismatches are kept and
        recorded."""
        difference = first_difference(artifact, cli)
        if difference is None:
            return True
        self.fail("{0}: full emission differs from the CLI: {1}".format(label, difference))
        if len(self.record["mismatches"]) < 3:
            kept = self.mismatches / "{0}-{1}".format(self.name, len(self.record["mismatches"]))
            kept.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(artifact, kept / "driver.scip")
            shutil.copyfile(cli, kept / "cli.scip")
            self.record["mismatches"].append({"label": label, "difference": difference,
                                              "kept": kept.name})
        return False

    def compare_docs(self, artifact, expected, where):
        """Every document of `artifact` equals `expected`'s (a document map). Returns the
        artifact's paths and the (bytes, evidence-only) counts."""
        _, docs, _, _ = scip_read.load(artifact)
        exact = evidence = 0
        for path, data in docs.items():
            other = expected.get(path)
            if other == data:
                exact += 1
            elif other is not None and scip_read.evidence(other) == scip_read.evidence(data):
                evidence += 1
            else:
                self.fail("{0}: {1}: {2}".format(where, path, scip_read.explain(data, other or b"")))
        return set(docs), exact, evidence

    def check_delta(self, reply, cli_docs, base_docs, where):
        """A delta holds exactly what it says it emitted, every re-emitted document the CLI
        emits, each equal to the CLI's, and every other document is unchanged from the base."""
        paths, exact, evidence = self.compare_docs(reply["artifact"], cli_docs, where)
        emitted, reemitted = set(reply.get("emitted", [])), set(reply.get("reemitted", []))
        if paths != emitted:
            self.fail("{0}: the artifact holds {1}, the reply says {2}".format(where, sorted(paths), sorted(emitted)))
        if not emitted <= reemitted:
            self.fail("{0}: emitted documents outside the re-emitted set".format(where))
        for path in reemitted:
            if path in cli_docs and path not in paths:
                self.fail("{0}: {1} re-emitted without its output".format(where, path))
        for path in set(cli_docs) | set(base_docs):
            if path not in reemitted and cli_docs.get(path) != base_docs.get(path):
                self.fail("{0}: {1} changed outside the delta".format(where, path))
        return exact, evidence

    def run(self):
        print("== {0}".format(self.name), flush=True)
        try:
            self.run_checks()
        except HarnessError as error:
            self.fail("error: {0}".format(error))
        except Exception as error:  # anything else fails closed too
            self.fail("error: {0!r}".format(error))
        finally:
            if self.driver is not None:
                self.record["peakRssMiB"] = round(self.driver.peak / 1024)
                self.driver.stop()

    def run_checks(self):
        self.start()
        self.record["warmupSecs"] = round(self.driver.warmup, 2)
        time.sleep(2)
        self.record["rssAfterLoadMiB"] = round(self.driver.rss() / 1024)
        base_cli, cli_secs = self.cli("base")
        self.record["cliSecs"] = round(cli_secs, 2)
        full = self.request("full")
        self.record["firstFullSecs"] = round(full["wall"], 2)
        self.record["checks"]["fullBytesEqual"] = self.check_full(full["artifact"], base_cli, "base")
        first_sidecar = self.sidecar_bytes(full)
        self.record["sidecarBytes"] = len(first_sidecar)
        base_entries = full["entries"]
        order, cli_docs, _, _ = scip_read.load(base_cli)
        self.record["documents"] = len(order)
        # Order: each document emitted alone, and alone in its artifact.
        alone = escalated = reloaded = sidecar_alone = 0
        checked = []
        if self.args.shard:
            self.record["manifestSha256"] = fingerprint(order)
            self.record["checkedDocuments"] = checked
        for at in shard_indexes(len(order), self.args.shard):
            path = order[at]
            reply = self.request("delta", changed=[path], base="r{0}".format(self.revision))
            if reply.get("reloaded"):
                reloaded += 1
                self.check_full(reply["artifact"], base_cli, "alone {0} (reloaded)".format(path))
            elif reply["mode"] == "full":
                escalated += 1
                self.check_full(reply["artifact"], base_cli, "alone {0} (escalated)".format(path))
            else:
                paths, exact, evidence = self.compare_docs(reply["artifact"], cli_docs, "alone")
                if paths != {path}:
                    self.fail("alone {0}: the artifact holds {1}".format(path, sorted(paths)))
                if evidence:
                    self.fail("alone: {0} differs in bytes".format(path))
                alone += exact
            # The sidecar: a full emission's equals the base's bytes; a lone document's entry
            # equals its entry in the full run.
            if reply["mode"] == "full":
                if self.sidecar_bytes(reply) != first_sidecar:
                    self.fail("alone {0}: the full sidecar differs from the base's".format(path))
            else:
                sidecar_alone += self.compare_entries(reply["entries"], base_entries,
                                                      set(reply["entries"]), "alone {0}".format(path))
            self.discard(reply)
            checked.append(at)
        self.record["checks"]["aloneEqual"] = alone
        self.record["checks"]["aloneEscalated"] = escalated
        self.record["checks"]["aloneReloaded"] = reloaded
        self.record["checks"]["sidecarAloneEqual"] = sidecar_alone
        planned = self.load_steps(base_cli)
        picked = shard_indexes(len(planned), self.args.shard)
        steps = [planned[at] for at in picked]
        checked = []
        if self.args.shard:
            self.record["plannedSteps"] = len(planned)
            self.record["planSha256"] = fingerprint(planned)
            self.record["checkedSteps"] = checked
        full = self.request("full")
        if self.sidecar_bytes(full) != first_sidecar:
            self.fail("steps: the base full sidecar differs from the first")
        self.discard(full)
        base_text = {}
        for step in steps:
            for path in list(step.get("files", {})) + list(step.get("delete", [])):
                base_text.setdefault(path, (self.worktree / path).read_bytes())
        timings = []
        for at, step in zip(picked, steps):
            self.run_step(step, base_text, cli_docs, base_cli, base_entries, timings)
            checked.append(at)
        final = self.request("full")
        self.record["checks"]["finalFullBytesEqual"] = self.check_full(final["artifact"], base_cli, "final")
        same = self.sidecar_bytes(final) == first_sidecar
        self.record["checks"]["finalSidecarBytesEqual"] = same
        if not same:
            self.fail("final: the full sidecar differs from the first")
        self.record["warmFullSecs"] = round(final["wall"], 2)
        self.discard(final)
        time.sleep(2)
        self.record["rssAfterFullMiB"] = round(self.driver.rss() / 1024)
        if timings:
            self.record["delta"] = summary(timings)
        passed, record = cancel_probe(self.driver, self.project_root, self.protocol)
        self.record["cancel"] = record
        if not passed:
            self.fail("cancel: {0}".format(record["reason"]))

    def run_step(self, step, base_text, cli_docs, base_cli, base_entries, timings):
        sid = step.get("id")
        self.apply(step, base_text)
        rust, others = split(step.get("files", {}))
        added, added_others = split(step.get("add", {}))
        deleted, deleted_others = split(step.get("delete", []))
        others = sorted(others + added_others + deleted_others)
        reply = self.request("delta", changed=rust, added=added, deleted=deleted, others=others)
        # Without an expectation any outcome passes on equality; a reload is legitimate for an
        # edit that happens to touch a build input.
        expect = step.get("expect")
        if reply.get("reloaded"):
            mode = "reload"
        else:
            mode = reply["mode"]
            if mode == "delta":
                timings.append(reply["wall"])
        row = {"id": sid, "kind": step.get("kind"), "mode": mode,
               "reason": reply.get("reloaded") or reply.get("reason"), "secs": round(reply["wall"], 3)}
        cli, _ = self.cli("step")
        _, step_docs, _, _ = scip_read.load(cli)
        if mode in ("full", "reload"):
            self.check_full(reply["artifact"], cli, "step {0}".format(sid))
        else:
            row["bytesEqual"], row["evidenceEqual"] = self.check_delta(
                reply, step_docs, cli_docs, "step {0}".format(sid))
        # A fresh full emission of the edited tree is the sidecar's oracle (a full reply is one).
        # The entries Trellis holds after the step: the revert delta's base.
        edited = {}
        if self.protocol >= 2:
            fresh = reply if mode in ("full", "reload") else self.request("full")
            edited = dict(fresh["entries"])
            self.check_full(fresh["artifact"], cli, "step {0} fresh".format(sid))
            row.update(self.check_step_sidecar(reply, base_entries, fresh["entries"], cli_docs,
                                               step_docs, "step {0}".format(sid)))
            if step.get("sidecarOnly") and not row["sidecarOnly"]:
                self.fail("step {0} ({1}) changed no sidecar entry without its SCIP".format(
                    sid, step.get("kind")))
            if fresh is not reply:
                self.discard(fresh)
        if expect == "escalate" and mode != "full":
            self.fail("step {0} ({1}) was not escalated".format(sid, step.get("kind")))
        if expect == "reload" and mode != "reload":
            self.fail("step {0} ({1}) did not restart the driver".format(sid, step.get("kind")))
        if expect == "delta" and mode == "reload":
            self.fail("step {0} ({1}) restarted the driver".format(sid, step.get("kind")))
        self.discard(reply)
        self.revert(step, base_text)
        back = self.request("delta", changed=rust, added=deleted, deleted=added, others=others)
        if back.get("reloaded") or back["mode"] == "full":
            self.check_full(back["artifact"], base_cli, "revert {0}".format(sid))
        else:
            row["revertBytesEqual"], row["revertEvidenceEqual"] = self.check_delta(
                back, cli_docs, cli_docs, "revert {0}".format(sid))
        row["revertSidecarEqual"] = self.check_revert_sidecar(back, edited, base_entries,
                                                              "revert {0}".format(sid))
        self.discard(back)
        cli.unlink()
        self.record["steps"].append(row)
        touched = sorted(list(step.get("files", {})) + list(step.get("add", {})) + list(step.get("delete", [])))
        print("step {0} {1} {2} {3} {4:.3f}s".format(sid, step.get("kind"), touched, mode, reply["wall"]), flush=True)

    def load_steps(self, base_cli):
        if self.steps_path:
            return json.loads(Path(self.steps_path).read_text())
        count = self.args.generate.get(self.name, 0)
        if not count:
            return []
        out = self.dir / "steps.json"
        sys.argv = ["edits.py", str(self.worktree), str(base_cli), str(out), str(count)]
        edit_gen.main()
        return json.loads(out.read_text())

    def apply(self, step, base_text):
        for path, splices in step.get("files", {}).items():
            data = base_text[path]
            for start, end, text in sorted(splices, key=lambda splice: -splice[0]):
                data = data[:start] + text.encode() + data[end:]
            (self.worktree / path).write_bytes(data)
        for path, text in step.get("add", {}).items():
            if (self.worktree / path).exists():
                raise HarnessError("step adds {0}, which exists".format(path))
            (self.worktree / path).parent.mkdir(parents=True, exist_ok=True)
            (self.worktree / path).write_text(text)
        for path in step.get("delete", []):
            (self.worktree / path).unlink()

    def revert(self, step, base_text):
        for path in list(step.get("files", {})) + list(step.get("delete", [])):
            (self.worktree / path).write_bytes(base_text[path])
        for path in step.get("add", {}):
            (self.worktree / path).unlink()


def shard_indexes(length, shard):
    """The indexes a shard (K, N) covers: those that are K modulo N; all without a shard."""
    if not shard:
        return list(range(length))
    index, count = shard
    return list(range(index, length, count))


def shard_of(items, shard):
    items = list(items)
    return [items[at] for at in shard_indexes(len(items), shard)]


def fingerprint(value):
    """The SHA-256 of a JSON value's canonical text: a document manifest or a step plan."""
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def parse_shard(value):
    index, _, count = (value or "").partition("/")
    try:
        index, count = int(index), int(count)
    except ValueError:
        raise argparse.ArgumentTypeError("--shard is K/N")
    if not 0 <= index < count:
        raise argparse.ArgumentTypeError("--shard K/N needs 0 <= K < N")
    return index, count


def split(files):
    """A step's Rust documents and its other documents, as Trellis lists them."""
    rust = sorted(path for path in files if path.endswith(".rs"))
    return rust, sorted(path for path in files if not path.endswith(".rs"))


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
    parser.add_argument("--toolchain", required=True)
    parser.add_argument("--rust-analyzer", help="the version the driver must report "
                        "(default: the toolchain's `rust-analyzer --version`, which differs by target)")
    parser.add_argument("--out", required=True)
    parser.add_argument("--scratch", required=True)
    parser.add_argument("--corpus", action="append", required=True)
    parser.add_argument("--generate", action="append")
    parser.add_argument("--timeout", type=float, default=1800.0,
                        help="the bound on every driver reply and CLI run, in seconds")
    parser.add_argument("--shard", type=parse_shard, help="K/N: cover only the documents and "
                        "steps whose index is K modulo N (merge.py joins the shards)")
    parser.add_argument("--mismatch-dir", help="where the first mismatching artifacts are kept "
                        "(default: `mismatches` beside --out)")
    args = parser.parse_args()
    args.generate = {name: int(count) for name, count in pairs(args.generate).items()}
    args.mismatch_dir = args.mismatch_dir or str(Path(args.out).resolve().parent / "mismatches")
    if not args.rust_analyzer:
        printed = subprocess.run(["rustup", "run", args.toolchain, "rust-analyzer", "--version"],
                                 capture_output=True, text=True, timeout=120)
        args.rust_analyzer = printed.stdout.strip().removeprefix("rust-analyzer ")
        if printed.returncode != 0 or not args.rust_analyzer:
            raise SystemExit("cannot read the toolchain's rust-analyzer version")
    Path(args.out).resolve().parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(args.scratch).resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    home = scratch / "home"
    home.mkdir(exist_ok=True)
    corpora = []
    protocols = set()
    for name, spec in pairs(args.corpus).items():
        path, _, steps = spec.partition(":")
        corpus = Corpus(args, name, Path(path), steps or None, scratch, home)
        corpus.run()
        corpora.append(corpus.record)
        protocols.add(corpus.protocol)
    failures = sum(len(record["failures"]) for record in corpora)
    steps = sum(len(record["steps"]) for record in corpora)
    protocols = sorted(protocol for protocol in protocols if protocol is not None)
    result = {
        "harnessVersion": HARNESS_VERSION,
        "driverProtocol": protocols[0] if len(protocols) == 1 else protocols,
        "rustAnalyzerVersion": args.rust_analyzer,
        "driverSha256": hashlib.sha256(Path(args.driver).read_bytes()).hexdigest(),
        "recordedOn": datetime.date.today().isoformat(),
        "corpora": [record["corpus"] for record in corpora],
        "steps": steps,
        "result": "passed" if failures == 0 and corpora else "failed",
        "details": corpora,
    }
    if args.shard:
        result["shard"] = list(args.shard)
    Path(args.out).write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps({k: v for k, v in result.items() if k != "details"}))
    sys.exit(0 if result["result"] == "passed" else 1)


if __name__ == "__main__":
    main()
