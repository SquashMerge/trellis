#!/usr/bin/env python3
"""The resident scip-java driver's equality harness (#1547; amendment 0017/1547).

It qualifies the driver compiled into one `trellis` binary, with one scip-java launcher, as the
pin's delta mode records it. For each corpus it makes two copies of one commit: `warm/`, where
it runs the driver as Trellis does (`trellis resident-java-driver` in the checkout, a scratch
HOME, a scratch Gradle user home, no `GRADLE_OPTS`), and `ref/`, where
the scip-java CLI (`index --build-tool Gradle`, as a trusted batch run) is the oracle after every
step. It checks:

1. full: the driver's first full emission equals the CLI's, byte for byte, for every document
   outside a build output directory (`build/`, `target/`); generated documents there, which
   batch writing drops (#1510 item 7), are compared and recorded, not required;
2. steps: after each edit, applied identically to both copies and cumulatively, the index
   admission would publish (#1416) equals a fresh CLI run on the edited tree under admitted
   evidence INCLUDING every relationship (#1545), over every document outside a build output
   directory, with a missing or extra one failing. A delta is composed against the LAST FULL
   emission, exactly as admission composes it: the delta's artifact documents, then every base
   document that is neither re-emitted nor deleted since the base (`compose`); a full reply is
   the new base. Byte equality is recorded. The artifact holds exactly the documents the reply
   says it emitted, a subset of the re-emitted ones. A step with `expect: full` must escalate;
   any other step that escalates is recorded and still compared. A run that skips the oracle on
   any step (`--oracle-steps`) is never `passed`;
3. ownership: the server's Gradle daemon (which Gradle starts in a session of its own) runs
   from the server's own daemon registry, and the driver stops it: after end of input neither the
   daemon nor anything of the driver's group is left.

It fails closed: every read from the driver and every CLI run is bounded, any error fails the
corpus, and the result is written in every case. The result holds no host paths.

usage:
  harness.py --trellis BIN --launcher SCIP_JAVA --jdk JAVA_HOME --out RESULT.json --scratch DIR
             --corpus NAME=PATH[+OVERLAY][:STEPS.json] ... [--exclude-task T ...]
             [--gradle-properties 'k=v;k=v'] [--timeout SECS] [--oracle-steps all|none|i,j]

A corpus PATH is copied (without `.git`, `build`, `.gradle`), an OVERLAY directory's files are
copied over it and its `build-append.gradle`, if any, appended to `build.gradle`; the copy is
then committed to a fresh Git repository (a build may read its commit). A PATH that is a Git
checkout is cloned instead (`git clone --local --no-hardlinks`) and left untouched. STEPS.json is
a list of `{"id", "kind", "ops": [{"op": "replace", "path", "old", "new"} | {"op": "add", "path",
"text"} | {"op": "delete", "path"}], "expect"?}`.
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
REPO = HERE.parent.parent
sys.path.insert(0, str(REPO / "tools/resident-ra"))
import scip_read  # noqa: E402

HARNESS_VERSION = 1
DRIVER_FILES = ["src/producer/java_driver.rs", "src/producer/drivers/scip-java-resident-init.gradle"]
OUTPUT_DIRS = ("build", "target")


class HarnessError(Exception):
    """A failure that ends a corpus."""


def log(*parts):
    print(time.strftime("%H:%M:%S"), *parts, flush=True)


def driver_sha256():
    """The driver's identity as build.rs computes it: path, NUL, length, bytes, per file."""
    h = hashlib.sha256()
    for name in DRIVER_FILES:
        data = (REPO / name).read_bytes()
        h.update(name.encode())
        h.update(b"\0")
        h.update(len(data).to_bytes(8, "little"))
        h.update(data)
    return h.hexdigest()


def file_sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


# --- Comparison ---------------------------------------------------------------------------

def relationships(b):
    """Each SymbolInformation's relationships, sorted, keyed by symbol (Decision 0002 admits one
    relationship envelope per nested relationship). scip_read.evidence includes them once #1545
    lands; they are compared here either way."""
    out = []
    for f, v in scip_read.fields(b):
        if f != 3:
            continue
        sym, rels = "", []
        for g, x in scip_read.fields(v):
            if g == 1:
                sym = bytes(x).decode()
            elif g == 4:
                r = ["", 0, 0, 0, 0]
                for h, y in scip_read.fields(x):
                    if h == 1:
                        r[0] = bytes(y).decode()
                    elif 2 <= h <= 5:
                        r[h - 1] = y
                rels.append(tuple(r))
        out.append((sym, tuple(sorted(rels))))
    return sorted(out)


def admitted(b):
    return scip_read.evidence(b), relationships(b)


def generated(path):
    return any(part in OUTPUT_DIRS for part in path.split("/")[:-1])


def compare(ours, oracle):
    """Compare two {path: Document bytes} maps."""
    res = {"documents": [len(ours), len(oracle)], "bytesEqual": 0, "admittedEqual": 0,
           "onlyOurs": sorted(set(ours) - set(oracle))[:20],
           "onlyOracle": sorted(set(oracle) - set(ours))[:20], "handWritten": [],
           "generated": 0, "generatedDiffer": 0}
    for path in sorted(set(ours) | set(oracle)):
        a, b = ours.get(path), oracle.get(path)
        if generated(path):
            res["generated"] += 1
            if a is None or b is None or admitted(a) != admitted(b):
                res["generatedDiffer"] += 1
            continue
        if a is None or b is None:
            res["handWritten"].append({"path": path, "missing": "ours" if a is None else "oracle"})
            continue
        if a == b:
            res["bytesEqual"] += 1
            res["admittedEqual"] += 1
            continue
        if admitted(a) == admitted(b):
            res["admittedEqual"] += 1
            continue
        ra, rb = dict(relationships(a)), dict(relationships(b))
        res["handWritten"].append({
            "path": path,
            "evidenceEqual": scip_read.evidence(a) == scip_read.evidence(b),
            "relationshipDiff": [{"symbol": s, "ours": ra.get(s), "oracle": rb.get(s)}
                                 for s in sorted(set(ra) | set(rb)) if ra.get(s) != rb.get(s)][:5],
            "explain": scip_read.explain(a, b)[:400],
        })
    res["equal"] = not res["handWritten"]
    res["handWritten"] = res["handWritten"][:20]
    return res


# --- The driver ---------------------------------------------------------------------------

class Driver:
    def __init__(self, argv, cwd, env, stderr_path, timeout):
        self.timeout = timeout
        self.stderr = open(stderr_path, "w")
        self.proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=self.stderr,
                                     start_new_session=True)
        self.lines = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line.decode())
        self.lines.put(None)

    def reply(self, timeout=None):
        try:
            line = self.lines.get(timeout=timeout or self.timeout)
        except queue.Empty:
            raise HarnessError("no reply in time")
        if line is None:
            raise HarnessError("the driver exited")
        return json.loads(line)

    def send(self, value):
        self.proc.stdin.write((json.dumps(value) + "\n").encode())
        self.proc.stdin.flush()

    def group(self):
        """(pid, rss KiB, command) of every process in the driver's group."""
        out = subprocess.run(["ps", "-axo", "pid=,pgid=,rss=,command="], capture_output=True,
                             text=True).stdout
        rows = []
        for line in out.splitlines():
            parts = line.split(None, 3)
            if len(parts) >= 3 and parts[1] == str(self.proc.pid):
                rows.append((int(parts[0]), int(parts[2]), parts[3] if len(parts) > 3 else ""))
        return rows

    def close(self):
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout=120)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, 9)
            self.proc.wait()
        self.stderr.close()


# --- A corpus -----------------------------------------------------------------------------

def registry_daemons(server):
    """The PIDs of the daemons the server's own registry has logs for."""
    out = []
    for log_file in (server / "gradle/daemon").glob("*/daemon-*.out.log"):
        try:
            out.append(int(log_file.name[len("daemon-"):-len(".out.log")]))
        except ValueError:
            pass
    return out


def alive(pid):
    """Whether `pid` is a live Gradle daemon (its command line names Gradle's daemon main)."""
    cmd = subprocess.run(["ps", "-o", "command=", "-p", str(pid)], capture_output=True,
                         text=True).stdout
    return "GradleDaemon" in cmd


def rss_kib(pid):
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True,
                         text=True).stdout.strip()
    return int(out) if out.isdigit() else 0


def print_tail(path, lines=60, size=16384):
    """The end of a failed producer's log, which only the scratch directory holds otherwise.
    Never raises: the failure it explains must be the one reported."""
    try:
        with open(path, "rb") as log_file:
            log_file.seek(max(0, os.fstat(log_file.fileno()).st_size - size))
            data = log_file.read(size)
        if data:
            print(f"--- the end of {Path(path).name}:")
            print("\n".join(data.decode(errors="replace").splitlines()[-lines:]), flush=True)
    except Exception:
        pass


def run(cmd, cwd, env, log_path, timeout):
    t = time.monotonic()
    try:
        with open(log_path, "w") as out:
            p = subprocess.run(cmd, cwd=cwd, env=env, stdout=out, stderr=subprocess.STDOUT,
                               timeout=timeout)
    except subprocess.TimeoutExpired:
        print_tail(log_path)
        raise
    if p.returncode != 0:
        print_tail(log_path)
        raise HarnessError(f"{Path(log_path).name}: exit {p.returncode}")
    return time.monotonic() - t


def prepare_tree(spec, dest):
    path, overlay = spec
    if (path / ".git").exists() and overlay is None:
        subprocess.run(["git", "clone", "-q", "--local", "--no-hardlinks", str(path), str(dest)],
                       check=True)
        return
    shutil.copytree(path, dest, ignore=shutil.ignore_patterns(".git", "build", ".gradle"))
    if overlay is not None:
        for src in overlay.rglob("*"):
            rel = src.relative_to(overlay)
            if src.is_dir() or rel.as_posix() == "build-append.gradle":
                continue
            (dest / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dest / rel)
        append = overlay / "build-append.gradle"
        if append.exists():
            with open(dest / "build.gradle", "a") as out:
                out.write("\n" + append.read_text())
    git = ["git", "-c", "user.name=harness", "-c", "user.email=harness@localhost",
           "-c", "commit.gpgsign=false"]
    subprocess.run(git + ["init", "-q"], cwd=dest, check=True)
    subprocess.run(git + ["add", "-A"], cwd=dest, check=True)
    subprocess.run(git + ["commit", "-qm", "corpus"], cwd=dest, check=True)


def apply(step, trees):
    lists = {"changed": [], "added": [], "deleted": []}
    for tree in trees:
        for op in step["ops"]:
            p = tree / op["path"]
            if op["op"] == "replace":
                text = p.read_text()
                if text.count(op["old"]) != 1:
                    raise HarnessError(f"{step['id']}: {op['path']}: old text found "
                                       f"{text.count(op['old'])} times")
                p.write_text(text.replace(op["old"], op["new"]))
            elif op["op"] == "add":
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(op["text"])
            elif op["op"] == "delete":
                p.unlink()
            else:
                raise HarnessError(f"unknown op {op['op']}")
    for op in step["ops"]:
        key = {"replace": "changed", "add": "added", "delete": "deleted"}[op["op"]]
        if op["path"].endswith(".java") and op["path"] not in lists[key]:
            lists[key].append(op["path"])
    return lists


def compose(base, deleted_since_base, reemitted, artifact):
    """The documents admission publishes for a delta (#1416): every document of the delta's
    artifact, and every document of the last full base that the delta neither re-emits nor
    lost to a deletion since that base. Nothing of an earlier delta survives."""
    out = {p: b for p, b in base.items() if p not in reemitted and p not in deleted_since_base}
    out.update(artifact)
    return out


def load_docs(path):
    _, docs, _, _ = scip_read.load(str(path))
    return docs


def corpus(a, name, spec, steps, work, result):
    home, gradle_home, tmp = work / "home", work / "gradle-home", work / "tmp"
    server = work / "server"
    for d in (home, gradle_home, tmp, server / "out", server / "tmp", work / "logs"):
        d.mkdir(parents=True, exist_ok=True)
    if a.gradle_properties:
        (gradle_home / "gradle.properties").write_text(a.gradle_properties.replace(";", "\n") + "\n")
    warm, ref = work / "warm", work / "ref"
    prepare_tree(spec, warm)
    prepare_tree(spec, ref)
    env = {"HOME": str(home), "GRADLE_USER_HOME": str(gradle_home), "JAVA_HOME": a.jdk,
           "PATH": f"{a.jdk}/bin:/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": str(tmp),
           "LANG": "en_US.UTF-8", "TERM": "dumb"}
    driver_env = dict(env)
    oracle_env = dict(env, GRADLE_OPTS="-Dorg.gradle.daemon=false")
    sha = driver_sha256()
    argv = [a.trellis, "resident-java-driver", "--driver-sha256", sha, "--launcher", a.launcher,
            "--build", str(warm / "gradlew"), "--server", str(server),
            "--memory-bytes", str(a.memory_mib << 20)]
    for task in a.exclude_task:
        argv += ["--exclude-task", task]
    logs = work / "logs"
    row = {"name": name, "steps": [], "result": "failed"}
    result["corpora"].append(row)

    def oracle(label):
        out = work / f"oracle-{label}.scip"
        tr = work / "oracle-targetroot"
        shutil.rmtree(tr, ignore_errors=True)
        secs = run([a.launcher, "index", "--output", str(out), "--build-tool", "Gradle",
                    "--targetroot", str(tr)], ref, oracle_env, logs / f"oracle-{label}.log",
                   a.timeout)
        docs = load_docs(out)
        out.unlink()
        return docs, round(secs, 2)

    log(name, "oracle base")
    ref_docs, row["oracleBaseSecs"] = oracle("00")
    t = time.monotonic()
    driver = Driver(argv, warm, driver_env, logs / "driver.stderr", a.timeout)
    try:
        ready = driver.reply(timeout=120)
        row["readySecs"] = round(time.monotonic() - t, 2)
        if ready.get("type") != "ready" or ready.get("driverSha256") != sha:
            raise HarnessError(f"bad ready line {ready}")
        row["scipJava"] = ready.get("scipJava")

        revision, n = "r0", 0

        def request(op, lists, base):
            nonlocal n
            n += 1
            rid = uuid.uuid4().hex
            req = {"v": 1, "id": rid, "revision": f"r{n}", "projectRoot": f"file://{warm}",
                   "output": f"out/{rid}.scip", "op": op["op"], "others": [],
                   "changed": lists["changed"], "added": lists["added"],
                   "deleted": lists["deleted"]}
            if op["op"] == "delta":
                req.update({"from": op["from"], "base": base})
            t = time.monotonic()
            driver.send(req)
            reply = driver.reply()
            secs = time.monotonic() - t
            if reply.get("id") != rid:
                raise HarnessError(f"reply to another request: {reply}")
            out = server / req["output"]
            docs = load_docs(out) if out.exists() else None
            if out.exists():
                out.unlink()
            return req["revision"], reply, docs, round(secs, 2)

        log(name, "full")
        revision, reply, docs, secs = request({"op": "full"}, {"changed": [], "added": [],
                                                               "deleted": []}, None)
        if reply.get("type") != "done" or reply.get("mode") != "full":
            raise HarnessError(f"full: {reply}")
        base = revision
        base_docs, deleted_since_base = dict(docs), set()
        effective = dict(docs)
        full = compare(effective, ref_docs)
        hand_bytes = all(effective.get(p) == ref_docs.get(p)
                         for p in set(effective) | set(ref_docs) if not generated(p))
        row["full"] = dict(full, secs=secs, handWrittenBytesEqual=hand_bytes)
        if not (full["equal"] and hand_bytes):
            raise HarnessError("full emission differs from the CLI")
        group = driver.group()
        daemons = registry_daemons(server)
        row["daemons"] = len(daemons)
        row["groupRssMiBAfterFull"] = round(sum(r for _, r, _ in group) / 1024, 1)
        row["daemonRssMiBAfterFull"] = round(sum(rss_kib(p) for p in daemons) / 1024, 1)
        if not any(alive(p) for p in daemons):
            raise HarnessError("no live Gradle daemon in the server's registry")

        oracle_steps = a.oracle_steps
        for i, step in enumerate(steps, 1):
            label = f"{i:02d}-{step['id']}"
            log(name, "step", label)
            lists = apply(step, (warm, ref))
            revision, reply, docs, secs = request({"op": "delta", "from": revision}, lists, base)
            srow = {"id": step["id"], "kind": step.get("kind"), "secs": secs,
                    "type": reply.get("type"), "mode": reply.get("mode"),
                    "reason": reply.get("reason")}
            if reply.get("type") != "done":
                raise HarnessError(f"{label}: {reply}")
            if docs is None:
                raise HarnessError(f"{label}: no artifact")
            deleted_since_base |= set(lists["deleted"])
            deleted_since_base -= set(lists["added"])
            if reply["mode"] == "full":
                base_docs, deleted_since_base = dict(docs), set()
                effective = dict(docs)
                base = revision
            else:
                reemitted, emitted = set(reply["reemitted"]), set(reply["emitted"])
                if set(docs) != emitted or not emitted <= reemitted:
                    raise HarnessError(f"{label}: artifact {sorted(docs)} vs emitted {sorted(emitted)}")
                effective = compose(base_docs, deleted_since_base, reemitted, docs)
                srow["reemitted"] = len(reemitted)
                srow["reemittedHandWritten"] = len([p for p in reemitted if not generated(p)])
                srow["touched"] = len(lists["changed"]) + len(lists["added"])
            if step.get("expect") == "full" and reply["mode"] != "full":
                raise HarnessError(f"{label}: expected a full emission, got {reply['mode']}")
            if oracle_steps == "all" or str(i) in oracle_steps.split(","):
                ref_docs, srow["oracleSecs"] = oracle(label)
                cmp = compare(effective, ref_docs)
                srow["compare"] = cmp
                srow["bytesEqual"] = cmp["bytesEqual"]
                log(name, "  ", reply["mode"], reply.get("reason") or "", f"{secs}s",
                    "admitted+relationships", "equal" if cmp["equal"] else "DIFFER")
                if not cmp["equal"]:
                    row["steps"].append(srow)
                    raise HarnessError(f"{label}: differs from the CLI")
            else:
                srow["unchecked"] = True
            row["steps"].append(srow)
        group = driver.group()
        row["groupRssMiBAtEnd"] = round(sum(r for _, r, _ in group) / 1024, 1)
        row["daemonRssMiBAtEnd"] = round(sum(rss_kib(p) for p in registry_daemons(server)
                                              if alive(p)) / 1024, 1)
        deltas = [s["secs"] for s in row["steps"] if s["mode"] == "delta"]
        if deltas:
            row["deltaSecs"] = {"p50": round(statistics.median(deltas), 2),
                                "max": max(deltas), "n": len(deltas)}
        row["fullEscalations"] = [s["id"] for s in row["steps"] if s["mode"] == "full"]
        unchecked = [s["id"] for s in row["steps"] if s.get("unchecked")]
        if unchecked:
            raise HarnessError(f"steps without an oracle comparison: {unchecked}")
        row["result"] = "passed"
    finally:
        pgid = driver.proc.pid
        driver.close()

        def members():
            rows = subprocess.run(["ps", "-axo", "pid=,pgid="], capture_output=True,
                                  text=True).stdout.splitlines()
            return [r.split()[0] for r in rows if len(r.split()) == 2 and r.split()[1] == str(pgid)]

        deadline = time.monotonic() + 30
        left = members()
        while left and time.monotonic() < deadline:
            time.sleep(0.5)
            left = members()
        row["groupEmptyAfterEnd"] = not left
        if left:
            # Only this harness's own group; never a pattern kill.
            os.killpg(pgid, 9)
        deadline = time.monotonic() + 30
        daemons = registry_daemons(server)
        while any(alive(p) for p in daemons) and time.monotonic() < deadline:
            time.sleep(0.5)
        row["daemonsStoppedAfterEnd"] = not any(alive(p) for p in daemons)
        if not row["daemonsStoppedAfterEnd"]:
            raise HarnessError("the driver left its Gradle daemon running")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--trellis", required=True)
    ap.add_argument("--launcher", required=True)
    ap.add_argument("--jdk", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--scratch", required=True)
    ap.add_argument("--corpus", action="append", required=True)
    ap.add_argument("--exclude-task", action="append", default=[])
    ap.add_argument("--gradle-properties", default="")
    ap.add_argument("--timeout", type=int, default=1800)
    ap.add_argument("--oracle-steps", default="all")
    ap.add_argument("--memory-mib", type=int, default=8192)
    a = ap.parse_args()
    a.trellis = str(Path(a.trellis).resolve())
    a.launcher = str(Path(a.launcher).resolve())
    scratch = Path(a.scratch).resolve()
    result = {"harnessVersion": HARNESS_VERSION, "driverSha256": driver_sha256(),
              "launcherSha256": file_sha256(a.launcher),
              "recordedOn": datetime.date.today().isoformat(),
              "excludedTasks": a.exclude_task, "corpora": [], "result": "failed"}
    try:
        release = Path(a.jdk, "release").read_text()
        result["jdk"] = next((l.split("=", 1)[1].strip('"') for l in release.splitlines()
                              if l.startswith("JAVA_VERSION=")), None)
    except OSError:
        result["jdk"] = None
    failures = []
    for spec in a.corpus:
        name, rest = spec.split("=", 1)
        steps_path = None
        if ":" in rest:
            rest, steps_path = rest.rsplit(":", 1)
        path, overlay = (rest.split("+", 1) + [None])[:2]
        steps = json.loads(Path(steps_path).read_text()) if steps_path else []
        work = scratch / name
        if work.exists():
            shutil.rmtree(work)
        work.mkdir(parents=True)
        try:
            corpus(a, name, (Path(path), Path(overlay) if overlay else None), steps, work,
                   result)
        except (HarnessError, subprocess.SubprocessError, OSError, ValueError) as error:
            failures.append(f"{name}: {error}")
            result["corpora"][-1]["error"] = str(error)[:2000] if result["corpora"] else None
            log(name, "FAILED", error)
            print_tail(work / "logs/driver.stderr")
        Path(a.out).write_text(json.dumps(result, indent=1))
    result["steps"] = sum(len(c["steps"]) for c in result["corpora"])
    result["result"] = "passed" if not failures and all(
        c["result"] == "passed" for c in result["corpora"]) else "failed"
    result["failures"] = failures
    text = json.dumps(result, indent=1)
    for p in (str(scratch), a.trellis, a.launcher, a.jdk):
        text = text.replace(p, "<path>")
    Path(a.out).write_text(text)
    log("result", result["result"], "steps", result["steps"])
    sys.exit(0 if result["result"] == "passed" else 1)


if __name__ == "__main__":
    main()
