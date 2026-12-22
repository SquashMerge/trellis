#!/usr/bin/env python3
"""Check Trellis's "who calls X" answers against rustc, on the fixtures here. See README.md."""

import argparse
import collections
import json
import os
from pathlib import Path
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare
from compare import Broken, Place

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
FIXTURES = ("macros", "contexts")
# Crates of the fixtures that use unstable features; the probe allows them for these alone.
UNSTABLE = "app"
DRIVER = "trellis-rust-analyzer-driver"
PAGE = 2


def run(argv, env, cwd, log):
    with open(log, "ab") as out:
        done = subprocess.run([str(a) for a in argv], env=env, cwd=cwd, stdout=subprocess.PIPE, stderr=out)
        out.write(done.stdout)
    if done.returncode:
        tail = Path(log).read_text(errors="replace")[-3000:]
        raise Broken(f"{argv[0]} {argv[1]} failed ({done.returncode}):\n{tail}")
    return done.stdout.decode()


class Mcp:
    """One MCP session with the built Trellis, on one of its tool sets."""

    def __init__(self, trellis, tools, env, workspace, log):
        self.workspace, self.next = str(workspace), 0
        self.process = subprocess.Popen([trellis, "mcp", "--tools", tools, "--workspace", self.workspace], env=env, cwd=workspace,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(log, "ab"))
        self.send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "rustc-check", "version": "1"}})
        self.write({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def write(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def send(self, method, params):
        self.next += 1
        self.write({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})
        while True:
            if not select.select([self.process.stdout], [], [], 120)[0]:
                raise Broken(f"no answer to {method}")
            line = self.process.stdout.readline()
            if not line:
                raise Broken(f"the MCP session ended during {method}")
            message = json.loads(line)
            if message.get("id") == self.next:
                return message

    def call(self, tool, **arguments):
        for _ in range(120):
            message = self.send("tools/call", {"name": tool, "arguments": {"schemaVersion": 1, **arguments}})
            if "error" in message:
                raise Broken(f"{tool} {arguments}: {message['error']}")
            answer = message["result"].get("structuredContent") or json.loads(message["result"]["content"][0]["text"])
            if "error" not in answer:
                return answer
            if not answer["error"].get("retryable"):
                raise Broken(f"{tool} {arguments}: {answer['error']}")
            time.sleep(1)
        raise Broken(f"{tool} {arguments}: still {answer['error']['code']}")

    def close(self):
        self.process.stdin.close()
        self.process.wait(30)


def token(document, span, text, sources):
    """The name token of a callee: the last identifier of the path it spells."""
    data = sources[document][span["start"]:span["end"]]
    if data.decode() != text:
        raise Broken(f"{document}: a row's text {text!r} isn't at its range")
    last = list(re.finditer(r"\w+", re.sub(r"::<.*>$", "", text, flags=re.S)))[-1]
    start = span["start"] + len(text[:last.start()].encode())
    return Place(document, start, start + len(last[0].encode()))


def reference(item):
    return Place(item["document"]["path"], item["range"]["start"], item["range"]["end"])


class Asker:
    """Reads both forms of an answer, every page at one pin."""

    def __init__(self, mcp, explorer, basis, sources):
        self.mcp, self.explorer, self.basis, self.sources = mcp, explorer, basis, sources

    def pinned(self, answer, documents):
        basis = answer.get("evidenceBasis") or answer.get("basis")
        if basis != self.basis or answer["catchingUp"]:
            raise Broken(f"an answer from {basis}, not from the checked {self.basis}")
        for doc in documents:
            path = doc["document"]["path"]
            if doc["contentHash"] != compare.hashlib.sha256(self.sources[path]).hexdigest():
                raise Broken(f"{path}: Trellis answered from other bytes than rustc compiled")

    def declaration(self, case):
        """The function a case asks about: its ID, and where its name is declared."""
        path, _, inner = case["ask"].partition("::")
        name = inner.split("::")[-1]
        answer = self.mcp.call("trellis_find_symbols", query=name, limit=50)
        self.pinned(answer, answer["data"]["documents"])
        hits = [(s["symbolId"], Place(path, s["nameRange"]["start"], s["nameRange"]["end"]))
                for s in answer["data"]["symbols"] if s["stableLookupKey"] == case["ask"]]
        if "declared" in case:
            place = compare.find(self.sources, path, [case["declared"], name], case["name"])
            hits = [hit for hit in hits if hit[1] == place]
        if len(hits) != 1:
            raise Broken(f"{case['name']}: {len(hits)} functions are {case['ask']}")
        return hits[0]

    def row(self, path, row):
        return {"place": token(path, row["calleeRange"], row["calleeText"], self.sources),
                "binding": row["bindingMatch"]}

    @staticmethod
    def key(item):
        return json.dumps([item["document"], item["range"], item["provenanceId"]], sort_keys=True)

    @staticmethod
    def keep(rows, key, row):
        if key in rows:
            raise Broken(f"one row on two pages: {row}")
        rows[key] = row

    @staticmethod
    def following(offset, page):
        after = page["nextOffset"]
        if after is not None and after <= offset:
            raise Broken("a page that makes no progress")
        return after

    def standalone(self, symbol):
        rows, references, offset = {}, {}, 0
        while offset is not None:
            answer = self.mcp.call("trellis_incoming_calls", symbolId=symbol, limit=PAGE, offset=offset,
                                   expectedBasis=self.basis)
            data = answer["data"]
            self.pinned(answer, data["documents"])
            for row in data["callers"]:
                path = data["documents"][row["doc"]]["document"]["path"]
                self.keep(rows, row["callId"], self.row(path, row))
            for item in data["references"]["items"]:
                self.keep(references, self.key(item), reference(item))
            offset = self.following(offset, data["page"])
        return self.answer(symbol, rows, references, data["completeness"], data["references"]["total"])

    def answer(self, symbol, rows, references, completeness, total):
        """One answer from all its pages, whose own counts must agree with them."""
        bound = sum(row["binding"] == "boundHere" for row in rows.values())
        if completeness["truncated"] or completeness["boundSites"] != bound or total != len(references):
            raise Broken(f"{symbol}: the answer counts {completeness['boundSites']} bound calls and {total} references, "
                         f"but its pages hold {bound} and {len(references)}")
        return {"status": completeness["status"], "limits": sorted(completeness["limits"]),
                "unverified": completeness["unverifiedIncludes"],
                "candidates": {c["path"] for c in completeness["gapCandidates"]},
                "rows": sorted(rows.values(), key=str), "references": sorted(references.values())}

    def explore(self, symbol):
        """The same relation as an Explore section."""
        rows, references, offset, documents = {}, {}, 0, {}
        while offset is not None:
            answer = self.explorer.call("trellis_explore", target=symbol, aspects=["callers"], detail="full", limit=PAGE,
                                   offset=offset, expectedBasis=self.basis)
            [section] = answer["data"]["sections"]
            native = section["meta"]["native"]
            self.pinned(answer, native["documents"])
            for tagged in section["rows"]:
                row = tagged["row"]
                if tagged["type"] == "incoming_call":
                    path = native["documents"][row["doc"]]["document"]["path"]
                    self.keep(rows, row["callId"], self.row(path, row))
                elif tagged["type"] == "references":
                    self.keep(references, self.key(row), reference(row))
                else:
                    raise Broken(f"{symbol}: Explore lists a row of an unknown type, {tagged['type']}")
            offset = self.following(offset, section["page"])
        total = section["page"]["total"] - len(rows)
        return self.answer(symbol, rows, references, native["incoming"]["completeness"], total)


def materialize(fixture, into):
    """The fixture's workspace, as a Git checkout: each file here has `.in` after its real name."""
    for source in sorted((HERE / "fixtures" / fixture).rglob("*.in")):
        target = into / source.relative_to(HERE / "fixtures" / fixture).with_suffix("")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    git = ["git", "-c", "user.name=rustc-check", "-c", "user.email=rustc-check@localhost", "-c", "commit.gpgsign=false"]
    for argv in (["init", "-q", "."], ["add", "-A"], ["commit", "-qm", fixture]):
        subprocess.run([*git, *argv], cwd=into, check=True, stdout=subprocess.DEVNULL)


def compile_fixture(tools, workspace, work):
    """Compile every target with the probe and return the ledgers."""
    out = work / "ledgers"
    out.mkdir()
    env = {**tools["env"], "RUSTC_WORKSPACE_WRAPPER": str(tools["probe"]), "RUSTC_CHECK_OUT": str(out),
           "RUSTC_CHECK_UNSTABLE": UNSTABLE, "CARGO_TARGET_DIR": str(work / "target"),
           tools["library path"]: str(tools["sysroot"] / "lib")}
    run(["cargo", "check", "--locked", "--workspace", "--all-targets"], env, workspace, work / "compile.log")
    return [compare.ledger(p.read_text().splitlines(), p.name) for p in sorted(out.iterdir())]


CONFIG = """[auto.rust-analyzer]
enabled = true
resident = true
quietSecs = 2
minIntervalSecs = 5
batteryGate = false
loadGate = false
"""


def index(tools, env, workspace, work):
    """Index the workspace and import what the driver emits for it."""
    log, trellis = work / "trellis.log", tools["trellis"]
    producer = ["--workspace", workspace, "--producer", "rust-analyzer", "--trust", "trusted"]
    # A run by hand approves the producer. It uses rust-analyzer's own command, so an edit made
    # before it and undone after it has the daemon run the driver on the sources rustc compiled.
    edited = workspace / subprocess.run(["git", "ls-files", "*/src/lib.rs"], cwd=workspace, check=True,
                                        capture_output=True, text=True).stdout.split()[0]
    text = edited.read_bytes()
    edited.write_bytes(text + b"// edited\n")
    try:
        run([trellis, "index", "--workspace", workspace], env, workspace, log)
        plan = json.loads(run([trellis, "producer", "plan", *producer], env, workspace, log))
        run([trellis, "producer", "run", *producer, "--plan-sha256", plan["planSha256"]], env, workspace, log)
    finally:
        edited.write_bytes(text)
    status = [trellis, "producer", "status", "--workspace", workspace]
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        time.sleep(2)
        last = json.loads(run(status, env, workspace, log))["producers"]
        last = next(p["lastRun"] for p in last if p["name"] == "rust-analyzer")
        if last["origin"] == "manual" or last["finishedAt"] is None:
            continue
        record = json.loads(run([*status, "--run", last["runId"]], env, workspace, log))["run"]
        if record["outcome"] != "imported" or not re.match(r"resident: (full|delta)", record["resident"] or ""):
            raise Broken(f"the driver's run: {json.dumps(record, indent=1)}")
        return
    raise Broken("the driver's run never came")


def check(fixture, tools, work):
    """The findings of one fixture."""
    started = time.monotonic()
    workspace = work / "checkout"
    workspace.mkdir(parents=True)
    materialize(fixture, workspace)
    (workspace / ".trellis").mkdir()
    (workspace / ".trellis" / "producers.toml").write_text(CONFIG)
    cases = tomllib.loads((HERE / "fixtures" / fixture / "cases.toml").read_text())
    for broken in cases.get("broken", []):
        loads = subprocess.run(["cargo", "metadata", "--offline", "--format-version=1"], env=tools["env"],
                               cwd=workspace / broken, capture_output=True)
        if loads.returncode == 0:
            raise Broken(f"{broken}: Cargo loads the workspace that should fail")
    ledgers = compile_fixture(tools, workspace, work)
    compiled = time.monotonic()

    real, output = str(workspace.resolve()) + "/", re.compile(r".*/target/debug/build/[^/]+/out/")

    def name(path):
        return output.sub("OUT_DIR/", path) if output.match(path) else path.removeprefix(real)

    by_build = compare.builds(ledgers, cases["contexts"], name)
    sources = {}
    for led in ledgers:
        for row in led["file"].values():
            if os.path.isabs(row["path"]):
                sources[name(row["path"])] = Path(row["path"]).read_bytes()
    tracked = subprocess.run(["git", "ls-files", "-z"], cwd=workspace, check=True, capture_output=True).stdout
    for path in filter(None, tracked.decode().split("\0")):
        sources[path] = (workspace / path).read_bytes()
    compare.check_sources(by_build, sources, name)

    home = work / "home"
    home.mkdir()
    # A `test-support` build takes the driver this names, also one its pin doesn't.
    env = {**tools["env"], "HOME": str(home), "TRELLIS_TEST_RA_DRIVER": str(tools["driver"])}
    found, statuses, listed, places = collections.Counter(), collections.Counter(), 0, 0
    try:
        index(tools, env, workspace, work)
        indexed = time.monotonic()
        mcp, explore = (Mcp(tools["trellis"], which, env, workspace, work / "mcp.log") for which in ("all", "explore"))
        basis = mcp.call("trellis_workspace_describe")["evidenceBasis"]
        asker = Asker(mcp, explore, basis, sources)
        for case in cases["case"]:
            symbol, asked = asker.declaration(case)
            want = compare.truth(case, asked, by_build, sources, name)
            answer, explored = asker.standalone(symbol), asker.explore(symbol)
            if explored != answer:
                found[f"{case['name']}: Explore differs from trellis_incoming_calls"] += 1
            statuses[answer["status"]] += 1
            here = compare.listed(want, answer)
            listed, places = listed + here[0], places + here[1]
            for finding, n in compare.judge(want, answer, by_build, sources, name).items():
                found[f"{case['name']}: {finding}"] += n
        mcp.close()
        explore.close()
    finally:
        subprocess.run([tools["trellis"], "daemon", "stop"], env=env, cwd=workspace, capture_output=True, timeout=60)
    print(f"{fixture}: {len(cases['case'])} cases, {len(by_build)} builds; answers {dict(statuses)}; "
          f"{listed} of {places} places with calls listed; compile {compiled - started:.0f}s, index and producer {indexed - compiled:.0f}s, "
          f"read and compare {time.monotonic() - indexed:.0f}s")
    return found


def known(fixture):
    path = HERE / "fixtures" / fixture / "known.txt"
    lines = (line.strip() for line in path.read_text().splitlines()) if path.exists() else ()
    return collections.Counter(line for line in lines if line and not line.startswith("#"))


def prepare(args, work):
    version = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    keep = ("PATH", "HOME", "USER", "LANG", "RUSTUP_HOME", "CARGO_HOME", "SDKROOT", "DEVELOPER_DIR")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    env.update(RUSTUP_TOOLCHAIN=version, TMPDIR=str(work), CARGO_BUILD_JOBS=str(args.jobs))
    sysroot = Path(subprocess.run(["rustc", "--print", "sysroot"], env=env, check=True, capture_output=True,
                                  text=True).stdout.strip())
    if not list((sysroot / "lib" / "rustlib").glob("manifest-rustc-dev-*")):
        raise Broken(f"the probe needs rustc's own crates: rustup component add --toolchain {version} "
                     "rustc-dev llvm-tools")
    target = args.probe_target or work / "probe"
    # The probe alone may use unstable features. It is never set for the code the probe compiles.
    run(["cargo", "build", "--locked", "--manifest-path", HERE / "probe" / "Cargo.toml"],
        {**env, "RUSTC_BOOTSTRAP": "1", "CARGO_TARGET_DIR": str(target)}, HERE, work / "probe.log")
    beside = work / "bin"
    beside.mkdir()
    for source, called in ((args.trellis, "trellis"), (args.driver, DRIVER)):
        shutil.copy2(source, beside / called)
    return {"env": env, "sysroot": sysroot, "probe": Path(target) / "debug" / "rustc-check-probe",
            "library path": "DYLD_LIBRARY_PATH" if sys.platform == "darwin" else "LD_LIBRARY_PATH",
            "trellis": beside / "trellis", "driver": beside / DRIVER}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trellis", required=True, type=Path, help="the trellis binary to check")
    parser.add_argument("--driver", required=True, type=Path, help="the trellis-rust-analyzer-driver to run beside it")
    parser.add_argument("--fixture", choices=FIXTURES, help="only this one")
    parser.add_argument("--probe-target", type=Path, help="a Cargo target directory to keep the probe's build in")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--keep", action="store_true", help="keep the work directory")
    args = parser.parse_args()
    # Short, because the daemon's socket path must fit in about 100 bytes.
    work = Path(tempfile.mkdtemp(prefix="rc", dir="/tmp")).resolve()
    failed = False
    try:
        tools = prepare(args, work)
        for fixture in [args.fixture] if args.fixture else FIXTURES:
            found = check(fixture, tools, work / fixture[0])
            new, gone = compare.settle(found, known(fixture))
            for finding in new:
                print(f"  NEW   {finding}")
            for finding in gone:
                print(f"  GONE  {finding}")
            failed |= bool(new or gone)
            print(f"  {sum(found.values())} findings, {sum((found & known(fixture)).values())} of them known")
    except Broken as problem:
        print(f"no result: {problem}", file=sys.stderr)
        return 2
    finally:
        if args.keep:
            print(f"kept {work}")
        else:
            shutil.rmtree(work, ignore_errors=True)
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
