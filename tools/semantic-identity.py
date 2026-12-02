#!/usr/bin/env python3
"""Re-import identity harness (#1415): does a change publish the same semantic evidence?

Each binary imports the same saved SCIP artifacts into a fresh index of the same workspace, and
the harness compares the published `index.db` table by table. Every row of every table (native,
semantic, payload, proof and search head) counts, as an order-free multiset of normalized rows.

usage:
  semantic-identity.py --workspace WS --artifact rust-analyzer=A.scip [--artifact P=B.scip ...]
      --binary base=TRELLIS --binary head=TRELLIS [--env LABEL=KEY=VALUE ...] [--cross-binary]
      --scratch DIR [--json OUT] [--keep]

For each binary, in turn:
- a new private HOME under DIR (the caller's HOME, user daemon and state are never used);
- its own daemon, a first `trellis index`, then `trellis producer pickup` for each artifact, in
  argument order, each awaited until the checkout is settled; then `trellis daemon stop`.

An artifact saved from a `producer run` names that run's private worktree as its project root.
The harness writes a copy whose `Metadata.project_root` is the workspace's file URI, the only
root a pickup accepts. Nothing else in the artifact changes.

Values that differ between two imports by the same binary are normalized. The random index
generation (inside every revision key), each pickup's generation ID (inside its descriptor), its
request ID and its descriptor digest are replaced by markers wherever they occur in a value; the
columns in VOLATILE (wall-clock times and digests over those random values) are masked: NULL stays
NULL, and any other value becomes a placeholder that keeps its storage class. To confirm
that the normalization is complete, compare one binary with itself (`--binary a=X --binary b=X`):
that must report `identical`. FTS5 virtual tables are compared through their shadow tables.

Two different Trellis binaries never publish byte-identical evidence. The native index captures
the running executable's own digest: it is part of the toolchain hash, so of every native
revision ID, and of every proof and provenance ID derived from one (and the order of provenance,
which is by ID). So:

- **Strict comparison, one binary:** to show a code change publishes the same evidence, build
  the change with a measurement-only switch that restores the old path under an environment
  variable, give that one binary twice, and set the variable for one run with
  `--env LABEL=KEY=VALUE`. That comparison must report `identical`. `--env` accepts only switch
  names of the form TRELLIS_<issue>_<NAME>, so a run can never be pointed at another HOME, data
  root, socket or daemon.
- **`--cross-binary`:** compares two different binaries with the binary's identity masked: its
  executable digest, path and stat, each native revision's toolchain hash and revision ID
  (replaced by markers wherever they occur), the columns derived from them, and the payloads'
  join-input digest (of the build's join sources and limits), listed in CROSS_BINARY. Every other
  column, and every table's row count, must still match. It is a
  second check, which catches what a switch might miss; it is not a byte-identity proof.

The private HOMEs are removed after the report unless `--keep` is given; the report is
`DIR/report.json`.

Exit status: 0 identical, 1 different, 2 usage or run failure. The comparison is strict: a
row whose only change is a different integer ID is still a difference.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import time
from contextlib import closing, suppress
from pathlib import Path
from urllib.parse import quote

# Columns that differ between two imports by one binary: (table, column) -> reason. Each was
# found by comparing a binary with itself. The digests are over values that name the random
# index generation or the pickup's random generation ID, so they cannot match.
VOLATILE = {
    ("index_metadata", "indexed_at"): "publication wall-clock time",
    ("index_metadata", "last_opened_at"): "wall-clock time",
    ("native_revision_supersessions", "superseded_at"): "wall-clock time",
    ("revision_producer_bindings", "binding_sha"): "digest over the revision key, which names the index generation",
    ("semantic_payloads", "payload_key"): "digest over the descriptor, which names the generation ID",
}
# With --cross-binary, also masked: columns that are, or are ordered by, digests over the
# binary's identity. ("*", column) masks that column in every table.
CROSS_BINARY = {
    ("native_producers", "executable_hash"): "the Trellis executable's digest",
    ("revision_producer_bindings", "producer_sha"): "the Trellis executable's digest",
    ("semantic_raw_proofs", "proof_id"): "digest over the captured native revision",
    ("semantic_provenance", "provenance_id"): "digest over the captured native revision",
    ("semantic_provenance", "derived_from_provenance_id"): "digest over the captured native revision",
    ("semantic_provenance", "ordinal"): "provenance is ordered by its ID",
    ("*", "provenance_ordinal"): "an index into provenance, which is ordered by its ID",
    ("semantic_payloads", "join_inputs"): "digest of the build's join sources and limits; differs whenever they do",
}
# --env sets only measurement switches, named TRELLIS_<issue>_<NAME>. Anything else could route
# a run to the caller's HOME, data, socket or daemon (HOME, XDG_*, TMPDIR, TRELLIS_* roots).
MEASUREMENT_SWITCH = re.compile(r"TRELLIS_[0-9]+_[A-Z0-9_]+")
MAX_SAMPLE_ROWS = 5
TIMEOUT = 3600


def die(message):
    print(f"semantic-identity: {message}", file=sys.stderr)
    sys.exit(2)


# --- SCIP: rewrite Metadata.project_root (Index field 1, Metadata field 3) -------------------

def _varint(data, at):
    shift = value = 0
    while True:
        if at >= len(data):
            raise ValueError("truncated varint")
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return value, at
        shift += 7
        if shift > 63:
            raise ValueError("varint too long")


def _encode_varint(value):
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def _fields(data):
    """(field number, wire type, raw field bytes including its key, payload) for each field."""
    at = 0
    while at < len(data):
        start = at
        key, at = _varint(data, at)
        number, wire = key >> 3, key & 7
        if wire == 0:
            _, at = _varint(data, at)
            payload = None
        elif wire == 1:
            at += 8
            payload = None
        elif wire == 2:
            length, at = _varint(data, at)
            payload = data[at:at + length]
            at += length
        elif wire == 5:
            at += 4
            payload = None
        else:
            raise ValueError(f"unsupported wire type {wire}")
        if at > len(data):
            raise ValueError("truncated field")
        yield number, wire, data[start:at], payload


def _length_field(number, payload):
    return _encode_varint(number << 3 | 2) + _encode_varint(len(payload)) + payload


def rewrite_project_root(index, project_root):
    """`index` with its Metadata.project_root replaced; every other byte is kept as it was."""
    out = bytearray()
    seen = False
    for number, wire, raw, payload in _fields(index):
        if number == 1 and wire == 2:
            if seen:
                raise ValueError("two Metadata fields")
            seen = True
            metadata = bytearray()
            replaced = False
            for inner, inner_wire, inner_raw, _ in _fields(payload):
                if inner == 3 and inner_wire == 2:
                    if not replaced:
                        metadata += _length_field(3, project_root.encode())
                    replaced = True
                else:
                    metadata += inner_raw
            if not replaced:
                metadata += _length_field(3, project_root.encode())
            out += _length_field(1, bytes(metadata))
        else:
            out += raw
    if not seen:
        raise ValueError("artifact has no Metadata")
    return bytes(out)


def file_uri(path):
    return "file://" + quote(str(Path(path).resolve()))


# --- Canonical table digests ---------------------------------------------------------------

def _encode(value):
    if value is None:
        return b"n"
    if isinstance(value, int):
        return b"i" + str(value).encode()
    if isinstance(value, float):
        return b"f" + repr(value).encode()
    if isinstance(value, str):
        return b"t" + value.encode()
    return b"b" + bytes(value)


def _placeholder(kind, value):
    """A masked value: NULL stays NULL, and anything else keeps its storage class, so a masked
    column still compares NULL-ness and type."""
    if value is None:
        return None
    storage = {int: "integer", float: "real", str: "text"}.get(type(value), "blob")
    return f"<{kind}:{storage}>"


def normalize(table, columns, row, substitutions, masked=()):
    out = []
    for column, value in zip(columns, row):
        if (table, column) in VOLATILE:
            out.append(_placeholder("volatile", value))
            continue
        if (table, column) in masked or ("*", column) in masked:
            out.append(_placeholder("binary-identity", value))
            continue
        if isinstance(value, str):
            for token, marker in substitutions:
                if token in value:
                    value = value.replace(token, marker)
        elif isinstance(value, (bytes, bytearray)):
            for token, marker in substitutions:
                if token.encode() in value:
                    value = bytes(value).replace(token.encode(), marker.encode())
        out.append(value)
    return out


def row_digest(row):
    h = hashlib.sha256()
    for value in row:
        encoded = _encode(value)
        h.update(len(encoded).to_bytes(8, "big"))
        h.update(encoded)
    return h.digest()


def tables(conn):
    # A virtual table is read through its shadow tables, which are ordinary tables here.
    names = [r[0] for r in conn.execute(
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' "
        "AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name")]
    return names


def table_rows(conn, table):
    cursor = conn.execute(f'SELECT * FROM "{table}"')
    columns = [d[0] for d in cursor.description]
    return columns, cursor


def db_tokens(path):
    """Substitutions for the random identities a fresh index and each pickup carry: the index
    generation (inside every revision key) and each batch's generation ID (inside its
    descriptor)."""
    out = []
    with closing(sqlite3.connect(f"file:{path}?mode=ro", uri=True)) as conn:
        names = set(tables(conn))
        if "index_metadata" in names:
            for (generation,) in conn.execute("SELECT index_generation FROM index_metadata"):
                out.append((str(generation), "<index-generation>"))
        if "native_binding_epoch" in names:
            for (generation,) in conn.execute("SELECT index_generation FROM native_binding_epoch"):
                out.append((str(generation), "<index-generation>"))
        if "semantic_raw_batches" in names:
            for producer, descriptor in conn.execute("SELECT producer_id, descriptor_bytes FROM semantic_raw_batches"):
                generation = (json.loads(bytes(descriptor)).get("generation") or {}).get("generationId")
                if generation:
                    out.append((generation, f"<generation:{producer}>"))
    return sorted(set(out))


def binary_tokens(path):
    """With --cross-binary: substitutions for the binary's identity. The executable's digest,
    path and capture payload, and each native revision's toolchain hash and revision ID, in
    revision order."""
    out = []
    with closing(sqlite3.connect(f"file:{path}?mode=ro", uri=True)) as conn:
        names = set(tables(conn))
        if "native_producers" in names:
            for (digest,) in conn.execute("SELECT executable_hash FROM native_producers"):
                out.append((digest, "<trellis-executable>"))
        if "revision_capture_inputs" in names:
            for key, payload in conn.execute(
                    "SELECT DISTINCT input_key, payload FROM revision_capture_inputs WHERE input_key LIKE 'executable:%'"):
                out.append((payload, "<trellis-executable-input>"))
                out.append((key, "executable:<trellis-executable-path>"))
        if "native_revisions" in names:
            for ordinal, (toolchain, revision) in enumerate(conn.execute(
                    "SELECT toolchain_hash, native_revision_id FROM native_revisions ORDER BY published_index_revision, id")):
                out.append((toolchain, "<toolchain>"))
                out.append((revision, f"<native-revision:{ordinal}>"))
    # Longer tokens first, so a token inside another is replaced inside it, not split.
    return sorted(set(out), key=lambda item: (-len(item[0]), item))


def digest_db(path, substitutions, masked=()):
    """{table: {"rows": n, "digest": hex}}: an order-free multiset digest of normalized rows."""
    out = {}
    with closing(sqlite3.connect(f"file:{path}?mode=ro", uri=True)) as conn:
        for table in tables(conn):
            columns, cursor = table_rows(conn, table)
            total = count = 0
            for row in cursor:
                total = (total + int.from_bytes(row_digest(normalize(table, columns, row, substitutions, masked)), "big")) % (1 << 256)
                count += 1
            out[table] = {"rows": count, "columns": columns, "digest": f"{total:064x}"}
    return out


def sample_difference(path_a, subs_a, path_b, subs_b, table, masked=()):
    """Up to MAX_SAMPLE_ROWS normalized rows of `table` found on only one side."""
    def rows(path, subs):
        with closing(sqlite3.connect(f"file:{path}?mode=ro", uri=True)) as conn:
            columns, cursor = table_rows(conn, table)
            seen = {}
            for row in cursor:
                normalized = normalize(table, columns, row, subs, masked)
                key = row_digest(normalized)
                entry = seen.setdefault(key, [0, normalized])
                entry[0] += 1
            return columns, seen
    columns, a = rows(path_a, subs_a)
    _, b = rows(path_b, subs_b)

    def only(x, y):
        out = []
        for key, (n, row) in x.items():
            if y.get(key, [0])[0] != n:
                out.append([_show(v) for v in row])
                if len(out) >= MAX_SAMPLE_ROWS:
                    break
        return out
    return {"columns": columns, "onlyFirst": only(a, b), "onlySecond": only(b, a)}


def _show(value):
    if isinstance(value, (bytes, bytearray)):
        return "x'" + bytes(value)[:64].hex() + ("…" if len(value) > 64 else "") + "'"
    if isinstance(value, str) and len(value) > 300:
        return value[:300] + "…"
    return value


def compare(first, second):
    """Names of tables whose rows differ: a missing table, other columns, another row count or
    another multiset of rows."""
    names = sorted(set(first) | set(second))
    return [name for name in names
            if any((first.get(name) or {}).get(field) != (second.get(name) or {}).get(field)
                   for field in ("rows", "columns", "digest"))]


# --- Running one binary ----------------------------------------------------------------------

class Session:
    def __init__(self, binary, workspace, home, extra_env=None):
        self.binary, self.workspace, self.home = binary, workspace, home
        real = Path.home()
        env = {k: v for k, v in os.environ.items() if not k.startswith("TRELLIS_")}
        for key in ("XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR"):
            env.pop(key, None)
        # The toolchain stays the caller's: the native index captures it.
        env.setdefault("RUSTUP_HOME", str(real / ".rustup"))
        env.setdefault("CARGO_HOME", str(real / ".cargo"))
        env["HOME"] = str(home)
        env.update(extra_env or {})
        self.env = env
        self.daemon = None

    def run(self, *argv, check=True, timeout=TIMEOUT):
        p = subprocess.run([self.binary, *argv], cwd=self.workspace, env=self.env,
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)
        if check and p.returncode != 0:
            raise RuntimeError(f"trellis {' '.join(argv)}: exit {p.returncode}: {p.stderr[-2000:]}")
        return p

    def start(self, log):
        self.daemon = subprocess.Popen([self.binary, "daemon"], cwd=self.workspace, env=self.env,
                                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                       stderr=log, start_new_session=True)
        # Ready once it listens. A long private HOME moves the socket out of HOME, so the
        # daemon's own open sockets are asked, not a path.
        deadline = time.monotonic() + 60
        while not self._listening():
            if self.daemon.poll() is not None:
                raise RuntimeError("daemon exited before it was ready")
            if time.monotonic() > deadline:
                raise RuntimeError("daemon not ready in 60 s")
            time.sleep(0.05)

    def _listening(self):
        try:
            p = subprocess.run(["lsof", "-a", "-p", str(self.daemon.pid), "-U", "-Fn"],
                               capture_output=True, text=True, timeout=30)
        except FileNotFoundError:
            time.sleep(2)  # no lsof: the CLI's own connect retries cover a slow start
            return True
        return any(line.endswith("/daemon.sock") for line in p.stdout.splitlines())

    def settle(self):
        deadline = time.monotonic() + TIMEOUT
        while True:
            p = self.run("status", "--workspace", str(self.workspace), check=False)
            if p.returncode == 0 and not json.loads(p.stdout).get("catchingUp"):
                return json.loads(p.stdout)
            if p.returncode != 0 and not any(code in p.stderr for code in ("storage_busy", "rebuild_in_progress", "index_not_ready")):
                raise RuntimeError(f"status: {p.stderr[-2000:]}")
            if time.monotonic() > deadline:
                raise RuntimeError("checkout did not settle")
            time.sleep(0.25)

    def stop(self):
        if not self.daemon:
            return
        self.run("daemon", "stop", check=False, timeout=300)
        try:
            self.daemon.wait(timeout=120)
        except subprocess.TimeoutExpired:
            self.daemon.send_signal(signal.SIGKILL)  # only the daemon this harness started
            self.daemon.wait()
        self.daemon = None


def import_with(label, binary, workspace, artifacts, scratch, extra_env=None, cross_binary=False):
    home = scratch / f"{label}-home"
    if home.exists():
        die(f"{home} exists; use a new --scratch directory")
    home.mkdir(mode=0o700, parents=True)
    session = Session(binary, workspace, home, extra_env)
    record = {"label": label, "binary": str(binary), "env": dict(extra_env or {}), "imports": []}
    substitutions = []
    with (scratch / f"{label}-daemon.log").open("ab") as log:
        try:
            session.start(log)
            session.run("index", "--workspace", str(workspace))
            session.settle()
            for producer, path in artifacts:
                p = session.run("producer", "pickup", "--workspace", str(workspace),
                                "--producer", producer, "--artifact", str(path))
                reply = json.loads(p.stdout)
                record["imports"].append(reply)
                if reply.get("state") != "done":
                    raise RuntimeError(f"pickup {producer}: {json.dumps(reply)[:2000]}")
                session.settle()
                for key, marker in (("generationId", "generation"), ("requestId", "request")):
                    token = _find(reply, key)
                    if token:
                        substitutions.append((token, f"<{marker}:{producer}>"))
                descriptor = _find(reply, "descriptorSha256")
                if descriptor:
                    substitutions.append((descriptor, f"<descriptor:{producer}>"))
        finally:
            session.stop()
    found = [p for p in home.rglob("index.db") if p.parent.parent.name == "indexes"]
    if len(found) != 1:
        raise RuntimeError(f"expected one index.db, found {len(found)}")
    record["index"] = str(found[0])
    record["substitutions"] = substitutions + db_tokens(found[0])
    if cross_binary:
        record["substitutions"] = binary_tokens(found[0]) + record["substitutions"]
    return record


def parse_env(items, labels):
    """`--env LABEL=KEY=VALUE` items as {label: {key: value}}, for known labels and measurement
    switches (TRELLIS_<issue>_<NAME>) only."""
    out = {}
    for item in items:
        label, _, assignment = item.partition("=")
        key, _, value = assignment.partition("=")
        if label not in labels or not key or "=" not in assignment:
            die(f"--env {item}: want LABEL=KEY=VALUE for a --binary label")
        if not MEASUREMENT_SWITCH.fullmatch(key):
            die(f"--env {item}: only a measurement switch named TRELLIS_<issue>_<NAME> may be set; "
                f"{key} could route the run to another HOME, data root, socket or daemon")
        out.setdefault(label, {})[key] = value
    return out


def _find(value, key):
    if isinstance(value, dict):
        if isinstance(value.get(key), str):
            return value[key]
        for inner in value.values():
            found = _find(inner, key)
            if found:
                return found
    if isinstance(value, list):
        for inner in value:
            found = _find(inner, key)
            if found:
                return found
    return None


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--workspace", required=True, type=Path)
    ap.add_argument("--artifact", action="append", required=True, help="producer=path")
    ap.add_argument("--binary", action="append", required=True, help="label=path; two or more")
    ap.add_argument("--scratch", required=True, type=Path, help="new directory for HOMEs and copies")
    ap.add_argument("--json", type=Path, help="write the report here too")
    ap.add_argument("--keep", action="store_true", help="keep the private HOMEs and their indexes")
    ap.add_argument("--env", action="append", default=[], help="LABEL=KEY=VALUE, set for that run only")
    ap.add_argument("--cross-binary", action="store_true",
                    help="mask the binary's own identity (see the docstring); not a byte-identity proof")
    args = ap.parse_args(argv)
    workspace = args.workspace.resolve()
    if args.scratch.exists():
        die(f"{args.scratch} exists; give a new directory")
    if len(args.binary) < 2:
        die("give at least two --binary")
    binaries = []
    for item in args.binary:
        label, _, path = item.partition("=")
        if not label or not path or not Path(path).is_file():
            die(f"--binary {item}: want label=path to an existing file")
        binaries.append((label, Path(path).resolve()))
    if len({label for label, _ in binaries}) != len(binaries):
        die("binary labels must differ")
    envs = parse_env(args.env, {label for label, _ in binaries})
    masked = CROSS_BINARY if args.cross_binary else ()
    sources = []
    for item in args.artifact:
        producer, _, path = item.partition("=")
        if not producer or not Path(path).is_file():
            die(f"--artifact {item}: want producer=path to an existing file")
        # One pickup entry per producer: a second artifact would replace the first.
        if producer in (p for p, _ in sources):
            die(f"--artifact {item}: {producer} is given more than once; give one artifact per producer")
        sources.append((producer, Path(path)))
    args.scratch.mkdir(parents=True)
    scratch = args.scratch.resolve()
    artifacts = []
    for producer, source in sources:
        copy = scratch / f"{producer}.scip"
        copy.write_bytes(rewrite_project_root(source.read_bytes(), file_uri(workspace)))
        artifacts.append((producer, copy))
    report = {"workspace": str(workspace), "artifacts": {p: hashlib.sha256(Path(a).read_bytes()).hexdigest() for p, a in artifacts},
              "mode": "cross-binary" if args.cross_binary else "strict", "runs": [], "comparisons": []}
    try:
        for label, binary in binaries:
            started = time.monotonic()
            run = import_with(label, binary, workspace, artifacts, scratch, envs.get(label), args.cross_binary)
            run["digests"] = digest_db(run["index"], run["substitutions"], masked)
            run["seconds"] = round(time.monotonic() - started, 1)
            report["runs"].append(run)
            print(f"{label}: imported and digested {len(run['digests'])} tables in {run['seconds']} s", flush=True)
    except (RuntimeError, OSError, ValueError, subprocess.TimeoutExpired) as error:
        die(str(error))
    first = report["runs"][0]
    status = 0
    for other in report["runs"][1:]:
        differing = compare(first["digests"], other["digests"])
        entry = {"first": first["label"], "second": other["label"], "mode": report["mode"],
                 "result": "different" if differing else "identical",
                 "tables": len(first["digests"]), "rows": sum(t["rows"] for t in first["digests"].values()),
                 "differingTables": {}}
        for table in differing:
            entry["differingTables"][table] = {
                "rows": [(first["digests"].get(table) or {}).get("rows"), (other["digests"].get(table) or {}).get("rows")],
                **(sample_difference(first["index"], first["substitutions"], other["index"], other["substitutions"], table, masked)
                   if table in first["digests"] and table in other["digests"] else {}),
            }
        report["comparisons"].append(entry)
        print(f"{first['label']} vs {other['label']} ({report['mode']}): {entry['result']} ({entry['tables']} tables, {entry['rows']} rows)"
              + (f"; differing: {', '.join(differing)}" if differing else ""), flush=True)
        if differing:
            status = 1
    text = json.dumps(report, indent=1, default=str)
    (scratch / "report.json").write_text(text)
    if args.json:
        args.json.write_text(text)
    if not args.keep:
        for label, _ in binaries:
            shutil.rmtree(scratch / f"{label}-home", ignore_errors=True)
    return status


if __name__ == "__main__":
    sys.exit(main())
