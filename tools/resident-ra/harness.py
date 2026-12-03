#!/usr/bin/env python3
"""The resident rust-analyzer driver's equality harness (#1419 design §6, amendment A4).

It qualifies one driver binary for one rust-analyzer pin. For each corpus it runs the driver as
Trellis would (under `rustup run <toolchain>`, in a private copy of the corpus) and checks:

1. full: the driver's full emission is byte-identical to `rust-analyzer scip .`, as a whole
   index, on the base tree and once more at the end;
2. order: every document the CLI emits, emitted alone (a one-document delta), equals its bytes
   in the CLI's full run;
3. steps: after each edit, every document of the delta equals the CLI's output for the edited
   tree, every other document's CLI output is unchanged from the base (the delta is closed), and
   a step marked `expect: escalate` is escalated to a full emission that equals the CLI's.
   Each step is reverted with another delta, whose documents must equal the base again.
   A document passes on byte equality, or else on admitted-evidence equality (#1417 A5),
   which the result records.

Every `done` reply's echoed document hashes are checked against the worktree.

usage:
  harness.py --driver BIN --toolchain 1.99.1 --out RESULT.json --scratch DIR
             --corpus NAME=PATH[:STEPS.json] ... [--generate NAME=COUNT]

STEPS.json is a list of {"id", "kind", "files": {path: [[start, end, text], ...]}, "expect"?},
byte offsets into the base text (`edits.py` writes them). `--generate` makes COUNT steps from
the base index instead. The result also records warm-up, resident set sizes and each step's
edit-to-emission time, and holds no host paths.
"""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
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

HARNESS_VERSION = 1
IGNORE = shutil.ignore_patterns(".git", "target", ".trellis", "node_modules")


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
    def __init__(self, args, worktree, env, log):
        sha = hashlib.sha256(Path(args.driver).read_bytes()).hexdigest()
        self.t0 = time.monotonic()
        self.process = subprocess.Popen(
            ["rustup", "run", args.toolchain, str(Path(args.driver).resolve()), "--driver-sha256", sha],
            cwd=worktree, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=open(log, "w"), bufsize=0)
        self.peak = 0
        threading.Thread(target=self._sample, daemon=True).start()
        ready = self.read()
        if ready.get("type") != "ready" or ready.get("driverSha256") != sha:
            raise SystemExit("bad ready line: {0}".format(ready))
        self.ready = ready
        self.warmup = time.monotonic() - self.t0

    def _sample(self):
        while self.process.poll() is None:
            try:
                self.peak = max(self.peak, tree_rss_kib(self.process.pid))
            except Exception:
                pass
            time.sleep(0.5)

    def rss(self):
        return tree_rss_kib(self.process.pid)

    def read(self):
        line = self.process.stdout.readline()
        if not line:
            raise SystemExit("driver ended")
        return json.loads(line)

    def write(self, value):
        self.process.stdin.write((json.dumps(value) + "\n").encode())
        self.process.stdin.flush()

    def stop(self):
        self.process.stdin.close()
        try:
            self.process.wait(60)
        except subprocess.TimeoutExpired:
            self.process.kill()  # the process this harness started
            self.process.wait()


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
        self.record = {"corpus": name, "checks": {}, "steps": [], "failures": []}

    def fail(self, what):
        self.record["failures"].append(what)
        print("FAIL {0}: {1}".format(self.name, what), flush=True)

    def cli(self, label):
        out = self.dir / (label + ".cli.scip")
        started = time.monotonic()
        result = subprocess.run(
            ["rustup", "run", self.args.toolchain, "rust-analyzer", "scip", ".", "--output", str(out)],
            cwd=self.worktree, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        if result.returncode != 0:
            raise SystemExit("rust-analyzer scip failed on {0}: {1}".format(self.name, result.stderr[-2000:]))
        return out, time.monotonic() - started

    def request(self, op, changed=(), added=(), deleted=(), base=None):
        previous = self.revision
        self.revision += 1
        rid = uuid.uuid4().hex
        value = {"v": 1, "id": rid, "op": op, "revision": "r{0}".format(self.revision),
                 "projectRoot": self.project_root, "output": "out/{0}.scip".format(rid),
                 "changed": sorted(changed), "added": sorted(added), "deleted": sorted(deleted)}
        if op == "delta":
            value["from"] = "r{0}".format(previous)
            value["base"] = base or self.base
        started = time.monotonic()
        self.driver.write(value)
        reply = self.driver.read()
        reply["wall"] = time.monotonic() - started
        if reply.get("type") != "done":
            raise SystemExit("{0}: {1} reply {2}".format(self.name, op, reply))
        if reply["mode"] == "full":
            self.base = value["revision"]
        for entry in reply.get("documents", []):
            actual = hashlib.sha256((self.worktree / entry["path"]).read_bytes()).hexdigest()
            if actual != entry["sha256"]:
                self.fail("echoed hash of {0} differs from the worktree".format(entry["path"]))
        reply["artifact"] = self.server / value["output"]
        return reply

    def compare_docs(self, artifact, cli_docs, where):
        """Every document of `artifact` equals the CLI's; returns (bytes, evidence-only) counts."""
        _, docs, _, _ = scip_read.load(artifact)
        exact = evidence = 0
        for path, data in docs.items():
            other = cli_docs.get(path)
            if other == data:
                exact += 1
            elif other is not None and scip_read.evidence(other) == scip_read.evidence(data):
                evidence += 1
            else:
                self.fail("{0}: {1}: {2}".format(where, path, scip_read.explain(data, other or b"")))
        return exact, evidence

    def run(self):
        print("== {0}".format(self.name), flush=True)
        self.driver = Driver(self.args, self.worktree, self.env, self.dir / "driver.stderr")
        self.record["warmupSecs"] = round(self.driver.warmup, 2)
        time.sleep(2)
        self.record["rssAfterLoadMiB"] = round(self.driver.rss() / 1024)
        if self.driver.ready.get("rustAnalyzer") != self.args.rust_analyzer:
            self.fail("driver reports {0}".format(self.driver.ready.get("rustAnalyzer")))
        base_cli, cli_secs = self.cli("base")
        self.record["cliSecs"] = round(cli_secs, 2)
        full = self.request("full")
        self.record["firstFullSecs"] = round(full["wall"], 2)
        same = full["artifact"].read_bytes() == base_cli.read_bytes()
        self.record["checks"]["fullBytesEqual"] = same
        if not same:
            self.fail("full emission differs from the CLI")
        order, cli_docs, _, _ = scip_read.load(base_cli)
        self.record["documents"] = len(order)
        # Order: each document emitted alone.
        alone = escalated = 0
        for path in order:
            reply = self.request("delta", changed=[path], base="r{0}".format(self.revision))
            if reply["mode"] == "full":
                escalated += 1
                continue
            exact, evidence = self.compare_docs(reply["artifact"], cli_docs, "alone")
            alone += exact
            if evidence:
                self.fail("alone: {0} differs in bytes".format(path))
            reply["artifact"].unlink()
        self.record["checks"]["aloneEqual"] = alone
        self.record["checks"]["aloneEscalated"] = escalated
        steps = self.load_steps(base_cli)
        full = self.request("full")
        full["artifact"].unlink()
        base_text = {}
        for step in steps:
            for path in step["files"]:
                base_text.setdefault(path, (self.worktree / path).read_bytes())
        timings = []
        for step in steps:
            self.apply(step, base_text)
            files = sorted(step["files"])
            reply = self.request("delta", changed=files)
            timings.append(reply["wall"])
            row = {"id": step.get("id"), "kind": step.get("kind"), "mode": reply["mode"],
                   "reason": reply.get("reason"), "secs": round(reply["wall"], 3)}
            cli, _ = self.cli("step")
            _, step_docs, _, _ = scip_read.load(cli)
            expect = step.get("expect", "delta")
            if reply["mode"] == "full":
                if reply["artifact"].read_bytes() != cli.read_bytes():
                    self.fail("step {0}: escalated full emission differs from the CLI".format(step.get("id")))
                if expect == "delta":
                    row["note"] = "escalated"
            else:
                if expect == "escalate":
                    self.fail("step {0} ({1}) was not escalated".format(step.get("id"), step.get("kind")))
                exact, evidence = self.compare_docs(reply["artifact"], step_docs, "step {0}".format(step.get("id")))
                row["bytesEqual"], row["evidenceEqual"] = exact, evidence
                reemitted = set(reply["reemitted"])
                for path in set(step_docs) | set(cli_docs):
                    if path not in reemitted and step_docs.get(path) != cli_docs.get(path):
                        self.fail("step {0}: {1} changed outside the delta".format(step.get("id"), path))
                for path in reemitted - set(reply["emitted"]):
                    if path in step_docs:
                        self.fail("step {0}: {1} re-emitted without output".format(step.get("id"), path))
            reply["artifact"].unlink()
            self.revert(step, base_text)
            back = self.request("delta", changed=files)
            if back["mode"] == "delta":
                self.compare_docs(back["artifact"], cli_docs, "revert {0}".format(step.get("id")))
            elif back["artifact"].read_bytes() != base_cli.read_bytes():
                self.fail("revert {0}: full emission differs from the base CLI".format(step.get("id")))
            back["artifact"].unlink()
            cli.unlink()
            self.record["steps"].append(row)
            print("step {0} {1} {2} {3} {4:.3f}s".format(step.get("id"), step.get("kind"), files, reply["mode"], reply["wall"]), flush=True)
        final = self.request("full")
        self.record["checks"]["finalFullBytesEqual"] = final["artifact"].read_bytes() == base_cli.read_bytes()
        if not self.record["checks"]["finalFullBytesEqual"]:
            self.fail("final full emission differs from the CLI")
        self.record["warmFullSecs"] = round(final["wall"], 2)
        time.sleep(2)
        self.record["rssAfterFullMiB"] = round(self.driver.rss() / 1024)
        final["artifact"].unlink()
        if timings:
            self.record["delta"] = summary(timings)
        self.record["cancel"] = self.cancel_probe()
        self.record["peakRssMiB"] = round(self.driver.peak / 1024)
        self.driver.stop()

    def cancel_probe(self):
        """A full emission cancelled mid-way answers `cancelled` within 2 s (A2)."""
        self.revision += 1
        rid = uuid.uuid4().hex
        self.driver.write({"v": 1, "id": rid, "op": "full", "revision": "r{0}".format(self.revision),
                           "projectRoot": self.project_root, "output": "out/{0}.scip".format(rid),
                           "changed": [], "added": [], "deleted": []})
        time.sleep(0.3)
        started = time.monotonic()
        self.driver.write({"v": 1, "op": "cancel", "id": rid})
        reply = self.driver.read()
        secs = time.monotonic() - started
        if reply.get("type") == "cancelled" and secs > 2:
            self.fail("cancel took {0:.2f}s".format(secs))
        return {"reply": reply.get("type"), "secs": round(secs, 3)}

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
        for path, splices in step["files"].items():
            data = base_text[path]
            for start, end, text in sorted(splices, key=lambda splice: -splice[0]):
                data = data[:start] + text.encode() + data[end:]
            (self.worktree / path).write_bytes(data)

    def revert(self, step, base_text):
        for path in step["files"]:
            (self.worktree / path).write_bytes(base_text[path])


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
    parser.add_argument("--rust-analyzer", default="1.99.1 (58cf8f9c 2026-10-13)")
    parser.add_argument("--out", required=True)
    parser.add_argument("--scratch", required=True)
    parser.add_argument("--corpus", action="append", required=True)
    parser.add_argument("--generate", action="append")
    args = parser.parse_args()
    args.generate = {name: int(count) for name, count in pairs(args.generate).items()}
    scratch = Path(args.scratch).resolve()
    scratch.mkdir(parents=True, exist_ok=True)
    home = scratch / "home"
    home.mkdir(exist_ok=True)
    corpora = []
    for name, spec in pairs(args.corpus).items():
        path, _, steps = spec.partition(":")
        corpus = Corpus(args, name, Path(path), steps or None, scratch, home)
        corpus.run()
        corpora.append(corpus.record)
    failures = sum(len(record["failures"]) for record in corpora)
    steps = sum(len(record["steps"]) for record in corpora)
    result = {
        "harnessVersion": HARNESS_VERSION,
        "rustAnalyzerVersion": args.rust_analyzer,
        "driverSha256": hashlib.sha256(Path(args.driver).read_bytes()).hexdigest(),
        "recordedOn": datetime.date.today().isoformat(),
        "corpora": [record["corpus"] for record in corpora],
        "steps": steps,
        "result": "passed" if failures == 0 else "failed",
        "details": corpora,
    }
    Path(args.out).write_text(json.dumps(result, indent=1) + "\n")
    print(json.dumps({k: v for k, v in result.items() if k != "details"}))
    sys.exit(0 if failures == 0 else 1)


if __name__ == "__main__":
    main()
