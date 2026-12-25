#!/usr/bin/env python3
"""Rebuild the parity reference corpus (docs/semantic-search-eval/README.md) in any folder.

usage: python3 tools/semantic-search/rebuild-reference.py --root <folder> [--downloads-only]

Every input is pinned in docs/semantic-search-eval/reference-corpus.json: the source commit, the
harness scripts, the Python packages and the model. Each step checks its result against that file
and the run stops at the first difference. A step whose result is already there and right is
skipped, so an interrupted run can be started again. Needs git, cargo with rustup, uv and an ARM64
Mac.

The harness reads declaration IDs, which are hashes over a source-set ID, and the source-set ID of
a snapshot without `.git` is a hash of its folder's path. The recorded source-set ID is therefore
used as a fixed name: `repin` copies what the cards need from the index and recomputes the IDs
with that name, so neither the snapshot's folder nor the corpus's matters.
"""
import argparse
from contextlib import closing, suppress
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parents[2]
MANIFEST = REPO / "docs/semantic-search-eval/reference-corpus.json"
QUERIES = REPO / "docs/semantic-search-eval/queries.json"
SCRIPTS = Path(__file__).resolve().parent / "reference"
MODEL = "voyage-4-nano"
# Marks a folder that this script may write to and clean up.
MARKER = ".trellis-parity-reference"
# Written into the Python environment once its install has finished.
INSTALLED = "trellis-install-complete"
KEEP = """# Keep this folder

This is the parity reference corpus of Trellis's semantic search. Every release needs it:
`docs/releases.md` blocks a release unless `check-parity.py --verify-reference` passes here.
It belongs to no single issue, so don't delete it with an issue's evidence.

The folder can be anywhere. The source-set ID in the corpus (`source-set:v1:path-...`) is only a
fixed name: it was once the hash of a folder's path, and that folder isn't needed.

If the corpus is lost, this command in a Trellis checkout rebuilds it with the same hashes:

    python3 tools/semantic-search/rebuild-reference.py --root <folder>
"""

SID = re.compile(r"sid:v1:[0-9a-f]{32}")
ID_COLUMNS = {"syntax_id", "owner_syntax_id"}
# What cards.py reads, and the signatures that Java declaration IDs hash.
TABLES = ("native_revisions", "revision_documents", "document_versions", "native_version_declarations",
          "native_version_declaration_ancestors", "native_version_own_signature_types",
          "native_version_ancestor_signature_types", "native_version_headers",
          "native_version_header_items", "native_version_parameters", "native_version_calls")


class Mismatch(Exception):
    """A result differs from what the manifest records."""


def require(condition, message):
    if not condition:
        raise Mismatch(message)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as source:
        for chunk in iter(lambda: source.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


# ------------------------------------------------------------------ declaration IDs

def canonical(value):
    """`native_ids::canonical` at the pinned commit: sorted keys, only control characters,
    quotes and backslashes escaped."""
    if isinstance(value, str):
        escaped = re.sub(r'[\x00-\x1f"\\]',
                         lambda c: "\\" + c[0] if c[0] in '"\\' else f"\\u{ord(c[0]):04x}", value)
        return f'"{escaped}"'
    if isinstance(value, list):
        return "[" + ",".join(map(canonical, value)) + "]"
    if isinstance(value, dict):
        return "{" + ",".join(f"{canonical(k)}:{canonical(value[k])}" for k in sorted(value)) + "}"
    return json.dumps(value)


def declaration_id(source_set, path, language, ancestors, declaration):
    text = canonical({"sourceSet": source_set, "path": path, "language": language,
                      "ancestors": ancestors, "declaration": declaration})
    return "sid:v1:" + hashlib.sha256(b"trellis.syntax.v1\0" + text.encode()).hexdigest()[:32]


def key(kind, name, ordinal, signature=None):
    return {"kind": kind, "name": name, "signature": signature, "ordinal": ordinal}


def signature(present, type_parameters, variadic, parameter_types):
    if not present:
        return None
    return {"parameterTypes": parameter_types, "typeParameterCount": type_parameters, "variadic": bool(variadic)}


def recomputed_ids(db, source_set):
    """Every declaration ID of the index, with the ID it has under `source_set`. The stored ID is
    recomputed first, so a wrong reading of the index can't pass."""
    own, ancestor_types, ancestors = {}, {}, {}
    for version, sid, name in db.execute(
            "SELECT version_id, syntax_id, type_name FROM native_version_own_signature_types "
            "ORDER BY version_id, syntax_id, ordinal"):
        own.setdefault((version, sid), []).append(name)
    for version, sid, ancestor, name in db.execute(
            "SELECT version_id, syntax_id, ancestor_ordinal, type_name "
            "FROM native_version_ancestor_signature_types "
            "ORDER BY version_id, syntax_id, ancestor_ordinal, ordinal"):
        ancestor_types.setdefault((version, sid, ancestor), []).append(name)
    for version, sid, ordinal, kind, name, sibling, present, count, variadic in db.execute(
            "SELECT version_id, syntax_id, ordinal, kind, name, sibling_ordinal, signature_present, "
            "type_parameter_count, variadic FROM native_version_declaration_ancestors "
            "ORDER BY version_id, syntax_id, ordinal"):
        types = ancestor_types.get((version, sid, ordinal), [])
        ancestors.setdefault((version, sid), []).append(
            key(kind, name, sibling, signature(present, count, variadic, types)))
    ids = {}
    for version, sid, kind, name, ordinal, present, count, variadic, stored_set, path, language in db.execute(
            "SELECT d.version_id, d.syntax_id, d.kind, d.name, d.key_ordinal, d.key_signature_present, "
            "d.key_type_parameter_count, d.key_variadic, v.source_set_id, v.path, v.language "
            "FROM native_version_declarations d JOIN document_versions v ON v.id = d.version_id"):
        parts = (path, language, ancestors.get((version, sid), []),
                 key(kind, name, ordinal, signature(present, count, variadic, own.get((version, sid), []))))
        require(declaration_id(stored_set, *parts) == sid,
                f"cannot recompute the stored ID {sid} of {kind} {name} in {path}")
        ids[sid] = declaration_id(source_set, *parts)
    require(len(set(ids.values())) == len(ids), "two declarations got the same recomputed ID")
    return ids


def repin(index, copy, source_set):
    """Write `copy`: the tables of `index` that the cards need, with every declaration ID
    recomputed under `source_set`. `index` is only read."""
    with closing(sqlite3.connect(Path(index).resolve().as_uri() + "?mode=ro", uri=True)) as source, \
            closing(sqlite3.connect(copy)) as out:
        ids = recomputed_ids(source, source_set)
        for table in TABLES:
            for (sql,) in source.execute(
                    "SELECT sql FROM sqlite_master WHERE tbl_name = ? AND type IN ('table', 'index') "
                    "AND sql IS NOT NULL ORDER BY type DESC", (table,)):
                out.execute(sql)
            rows = source.execute(f"SELECT * FROM {table}")
            columns = [column[0] for column in rows.description]
            holds_id = [column in ID_COLUMNS for column in columns]

            def mapped(row):
                for value, is_id in zip(row, holds_id):
                    require(not is_id or value is None or value in ids,
                            f"{table} refers to an unknown declaration {value}")
                return [ids[value] if is_id and value is not None else value for value, is_id in zip(row, holds_id)]

            out.executemany(f"INSERT INTO {table} VALUES ({','.join('?' * len(columns))})", map(mapped, rows))
        out.commit()
        old = set(ids) - set(ids.values())
        for table in TABLES:
            for row in out.execute(f"SELECT * FROM {table}"):
                for value in row:
                    text = value.decode("utf-8", "replace") if isinstance(value, bytes) else value
                    if isinstance(text, str) and "sid:v1:" in text:
                        left = old.intersection(SID.findall(text))
                        require(not left, f"{table} still holds the old ID {min(left, default='')}")
    return len(ids)


# --------------------------------------------------------------------------- steps

def clean_environment(root):
    """No Trellis or uv setting and no Hugging Face login of the caller reaches a step."""
    env = {name: value for name, value in os.environ.items()
           if not name.startswith(("TRELLIS_", "HF_", "HUGGING_FACE_", "OTEL_", "PYTHON", "XDG_", "UV_"))
           and name not in ("RUSTUP_TOOLCHAIN", "NETRC")}
    env.update(HF_HOME=str(root / "hf-home"), HF_HUB_DISABLE_IMPLICIT_TOKEN="1", HF_HUB_DISABLE_TELEMETRY="1",
               UV_CACHE_DIR=str(root / "uv-cache"))
    return env


def python_step(root, env):
    """The harness's Python never sees the caller's HOME, which may hold a login or a `.netrc`."""
    return {**env, "HOME": str(root / "hf-home")}


def run(argv, cwd, env):
    print("+", *argv, flush=True)
    subprocess.run([str(arg) for arg in argv], cwd=cwd, env=env, check=True)


def matches(root, pins):
    return all((root / name).is_file() and sha256(root / name) == digest for name, digest in pins.items())


def check(root, pins):
    for name, digest in pins.items():
        actual = sha256(root / name) if (root / name).is_file() else "missing"
        require(actual == digest, f"{name}: {actual}, recorded {digest}")


def scripts(root, manifest):
    for name in manifest["scripts"]:
        (root / name).parent.mkdir(exist_ok=True)
        shutil.copyfile(SCRIPTS / Path(name).name, root / name)
    (root / "eval").mkdir(exist_ok=True)
    shutil.copyfile(QUERIES, root / manifest["queries"]["path"])
    check(root, {**manifest["scripts"], manifest["queries"]["path"]: manifest["queries"]["sha256"]})


def python_versions(python, recorded, env):
    """The Python and package versions of `python`, or None if they can't all be read."""
    code = ("import json,platform; from importlib.metadata import version as v; "
            f"print(json.dumps([platform.python_version(), {{n: v(n) for n in {list(recorded['packages'])}}}]))")
    if not python.exists():
        return None
    result = subprocess.run([python, "-I", "-c", code], env=env, capture_output=True, text=True)
    return json.loads(result.stdout) if result.returncode == 0 else None


def python_environment(root, manifest, env):
    recorded, python = manifest["environment"], root / "venv/bin/python"
    expected = [recorded["python"], recorded["packages"]]
    # An interrupted install leaves an interpreter without some of its packages, and only the
    # main ones have a recorded version: install again unless the last install finished.
    installed = root / "venv" / INSTALLED
    if not installed.is_file() or python_versions(python, recorded, env) != expected:
        installed.unlink(missing_ok=True)
        run(["uv", "venv", "--no-config", "--clear", "--python", recorded["python"], root / "venv"], root, env)
        cutoff = re.search(r"--exclude-newer (\S+)", recorded["resolution"])[1]
        run(["uv", "pip", "install", "--no-config", "--python", python, "--exclude-newer", cutoff, "onnxruntime",
             *(f"{name}=={version}" for name, version in recorded["packages"].items())], root, env)
    found = python_versions(python, recorded, env)
    require(found == expected, f"Python environment differs: {found}")
    installed.touch()
    return python


def model(root, manifest, python, env):
    pin = manifest["modelPinManifest"]
    files = {f"models/{MODEL}/{name}": entry["sha256"] for name, entry in pin["content"]["reference"]["files"].items()}
    if not matches(root, files):
        run([python, "-I", "scripts/download.py", root / "models", MODEL], root, python_step(root, env))
    check(root, files)
    (root / pin["path"]).write_text(json.dumps(pin["content"], indent=2, ensure_ascii=False) + "\n")
    check(root, {pin["path"]: pin["sha256"]})


def stop_daemon(binary):
    """Stop the daemon that indexing with `binary` started, by its exact command line."""
    def running():
        listing = subprocess.check_output(["ps", "-axww", "-o", "pid=,command="], text=True)
        return [int(line.split(None, 1)[0]) for line in listing.splitlines()
                if line.split(None, 1)[1].strip() == f"{binary} daemon"]
    for pid in running():
        with suppress(ProcessLookupError):  # it stopped by itself
            os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + 120
    while running():
        require(time.monotonic() < deadline, f"the daemon of {binary} did not stop")
        time.sleep(.2)


def cards(root, manifest, python, env):
    pin = {manifest["cards"]["path"]: manifest["cards"]["sha256"]}
    (root / "results").mkdir(exist_ok=True)
    if matches(root, pin):
        return
    work = root / "build"
    snapshot, home, binary = work / "snapshot", work / "home", work / "target/release/trellis"
    # A run that was killed can leave its daemon behind, still using this folder.
    stop_daemon(binary)
    shutil.rmtree(work, ignore_errors=True)
    snapshot.mkdir(parents=True)
    home.mkdir()
    commit = manifest["inputs"]["sourceCommit"]
    run(["git", "-C", REPO, "archive", "-o", work / "snapshot.tar", commit], work, env)
    run(["tar", "-xf", work / "snapshot.tar", "-C", snapshot], work, env)
    run(["cargo", "build", "--locked", "--release", "--bin", "trellis"], snapshot,
        {**env, "CARGO_TARGET_DIR": str(work / "target")})
    try:
        run([binary, "index", "--workspace", snapshot], work, {**env, "HOME": str(home)})
    finally:
        stop_daemon(binary)
    indexes = list(home.rglob("index.db"))
    require(len(indexes) == 1, f"expected one index, found {len(indexes)}")
    count = repin(indexes[0], work / "repinned.db", manifest["inputs"]["sourceSetId"])
    print(f"recomputed {count} declaration IDs", flush=True)
    run([python, "-I", "scripts/cards.py", "build/repinned.db", manifest["cards"]["path"]], root,
        python_step(root, env))
    if not matches(root, pin):
        explain_cards(root, manifest)
    check(root, pin)


def explain_cards(root, manifest):
    """The recorded cards are only known by their hash, so say what can be said."""
    rows = [json.loads(line) for line in (root / manifest["cards"]["path"]).open()]
    order = hashlib.sha256(("\n".join(row["id"] for row in rows) + "\n").encode()).hexdigest()
    same = order == manifest["cards"]["orderedIdSha256"]
    print(f"{len(rows)} cards, recorded {manifest['cards']['count']}; IDs and their order "
          f"{'match, so the text of a card differs' if same else 'differ'}", file=sys.stderr)
    ids = {row["id"] for row in rows}
    for query in json.loads(QUERIES.read_text())["queries"]:
        for answer in query["answers"]:
            if answer["declarationId"] not in ids:
                print(f"first recorded answer without a card: {json.dumps(answer)}", file=sys.stderr)
                return


def vectors(root, manifest, python, env):
    if not matches(root, manifest["embeddings"]):
        run([python, "-I", "scripts/embed.py", MODEL, root / "models", manifest["cards"]["path"],
             manifest["queries"]["path"], "results/emb", "a,b,c", str(manifest["environment"]["maxTokens"])],
            root, {**python_step(root, env), "HF_HUB_OFFLINE": "1"})
        check(root, manifest["embeddings"])
    evaluation = {manifest["evaluation"]["path"]: manifest["evaluation"]["sha256"]}
    if not matches(root, evaluation):
        run([python, "-I", "scripts/evaluate.py", manifest["cards"]["path"], manifest["queries"]["path"],
             "results/emb", manifest["evaluation"]["path"], MODEL], root, python_step(root, env))
    check(root, evaluation)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, required=True, help="the corpus's folder; created if it doesn't exist")
    parser.add_argument("--downloads-only", action="store_true",
                        help="only fetch the Python packages and the model, which needs no heavy work")
    args = parser.parse_args()
    root, manifest = args.root.resolve(), json.loads(MANIFEST.read_text())
    root.mkdir(parents=True, exist_ok=True)
    if any(root.iterdir()) and not (root / MARKER).is_file():
        parser.error(f"{root} is not empty and holds no parity corpus (no {MARKER})")
    (root / MARKER).touch()
    (root / "KEEP.md").write_text(KEEP)
    env = clean_environment(root)
    # End like any exit, so that the daemon this run started is stopped.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        scripts(root, manifest)
        python = python_environment(root, manifest, env)
        model(root, manifest, python, env)
        if args.downloads_only:
            return 0
        cards(root, manifest, python, env)
        vectors(root, manifest, python, env)
    except (Mismatch, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    for scratch in ("build", "uv-cache", "hf-home"):
        shutil.rmtree(root / scratch, ignore_errors=True)
    return subprocess.run([python, Path(__file__).with_name("check-parity.py"), "--verify-reference",
                           "--evidence-root", root, "--model-pin-manifest",
                           root / manifest["modelPinManifest"]["path"]], env=env).returncode


if __name__ == "__main__":
    sys.exit(main())
