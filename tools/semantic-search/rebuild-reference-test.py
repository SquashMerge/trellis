#!/usr/bin/env python3
"""Tests of rebuild-reference.py: its declaration IDs, on the recorded query answers and a small index,
and its steps, with the commands they run replaced."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("rebuild", Path(__file__).with_name("rebuild-reference.py"))
R = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(R)
RECORDED = json.loads(R.MANIFEST.read_text())["inputs"]["sourceSetId"]
SCHEMA = """
CREATE TABLE native_revisions(id TEXT PRIMARY KEY, published_index_revision INTEGER);
CREATE TABLE revision_documents(revision_id TEXT, language TEXT, path TEXT, document_version_id TEXT, ordinal INTEGER);
CREATE TABLE document_versions(id TEXT PRIMARY KEY, source_set_id TEXT, language TEXT, path TEXT, source_bytes BLOB);
CREATE TABLE native_version_declarations(version_id TEXT, syntax_id TEXT, owner_syntax_id TEXT, kind TEXT, name TEXT,
  key_signature_present INTEGER, key_type_parameter_count INTEGER, key_variadic INTEGER, key_ordinal INTEGER,
  PRIMARY KEY(version_id, syntax_id));
CREATE TABLE native_version_declaration_ancestors(version_id TEXT, syntax_id TEXT, ordinal INTEGER, kind TEXT,
  name TEXT, sibling_ordinal INTEGER, signature_present INTEGER, type_parameter_count INTEGER, variadic INTEGER);
CREATE TABLE native_version_own_signature_types(version_id TEXT, syntax_id TEXT, ordinal INTEGER, type_name TEXT);
CREATE TABLE native_version_ancestor_signature_types(version_id TEXT, syntax_id TEXT, ancestor_ordinal INTEGER,
  ordinal INTEGER, type_name TEXT);
CREATE TABLE native_version_headers(version_id TEXT, syntax_id TEXT, kind TEXT);
CREATE TABLE native_version_header_items(version_id TEXT, syntax_id TEXT, value TEXT);
CREATE TABLE native_version_parameters(version_id TEXT, syntax_id TEXT, name TEXT);
CREATE TABLE native_version_calls(version_id TEXT, id TEXT, owner_syntax_id TEXT, spelling TEXT);
CREATE INDEX native_version_calls_owner ON native_version_calls(version_id, owner_syntax_id);
CREATE TABLE unrelated(syntax_id TEXT);
"""


def connect(path):
    return contextlib.closing(sqlite3.connect(path, isolation_level=None))


def index(path, source_set):
    """A Java file: its module, a type `A`, a method `m(String...)` and a class inside the method."""
    signature = {"parameterTypes": ["String"], "typeParameterCount": 1, "variadic": True}
    owner, method = R.key("type", "A", 0), R.key("method", "m", 0, signature)
    make = lambda ancestors, declaration: R.declaration_id(source_set, "A.java", "java", ancestors, declaration)
    module, outer = make([], R.key("module", None, 0)), make([], owner)
    inner, local = make([owner], method), make([owner, method], R.key("type", "L", 0))
    with connect(path) as db:
        db.executescript(SCHEMA)
        db.execute("INSERT INTO native_revisions VALUES ('r', 1)")
        db.execute("INSERT INTO revision_documents VALUES ('r', 'java', 'A.java', 'v', 0)")
        db.execute("INSERT INTO document_versions VALUES ('v', ?, 'java', 'A.java', ?)",
                   (source_set, b"// an ID in the source: sid:v1:" + b"0" * 32))
        db.executemany("INSERT INTO native_version_declarations VALUES ('v',?,?,?,?,?,?,?,0)", [
            (module, None, "module", None, 0, None, None), (outer, module, "type", "A", 0, None, None),
            (inner, outer, "method", "m", 1, 1, 1), (local, inner, "type", "L", 0, None, None)])
        db.executemany("INSERT INTO native_version_declaration_ancestors VALUES ('v',?,?,?,?,0,?,?,?)", [
            (inner, 0, "type", "A", 0, None, None), (local, 0, "type", "A", 0, None, None),
            (local, 1, "method", "m", 1, 1, 1)])
        db.execute("INSERT INTO native_version_own_signature_types VALUES ('v',?,0,'String')", (inner,))
        db.execute("INSERT INTO native_version_ancestor_signature_types VALUES ('v',?,1,0,'String')", (local,))
        db.execute("INSERT INTO native_version_calls VALUES ('v','occ',?,'f')", (inner,))
    return [module, outer, inner, local]


class RecomputedIds(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_recorded_answers_follow_from_path_ancestors_and_name(self):
        """The recorded source-set ID is a name: with it, every recorded ID comes out of public facts."""
        answers = {a["declarationId"]: a for q in json.loads(R.QUERIES.read_text())["queries"] for a in q["answers"]}
        self.assertEqual(len(answers), 73)
        for recorded, answer in answers.items():
            *owners, name = answer["qualifiedName"].split(".")
            chains = [[]]
            for owner in owners:
                kind, _, ordinal = owner.partition("@")
                keys = ([R.key(kind, None, int(ordinal))] if ordinal else
                        [R.key(kind, owner, 0) for kind in ("type", "namespace", "function", "method")])
                chains = [chain + [key] for chain in chains for key in keys]
            found = {R.declaration_id(RECORDED, answer["path"], answer["language"], chain,
                                      R.key(answer["kind"], name, ordinal)) for chain in chains for ordinal in range(4)}
            self.assertIn(recorded, found, answer["qualifiedName"])

    def test_the_folder_does_not_change_the_copy(self):
        copies = []
        for name in ("one", "two"):
            old = index(self.root / f"{name}.db", f"source-set:v1:path-{name}")
            before = (self.root / f"{name}.db").read_bytes()
            self.assertEqual(R.repin(self.root / f"{name}.db", self.root / f"{name}-copy.db", RECORDED), 4)
            self.assertEqual((self.root / f"{name}.db").read_bytes(), before)
            with connect(self.root / f"{name}-copy.db") as db:
                tables = [row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")]
                self.assertNotIn("unrelated", tables)
                copies.append([db.execute(f"SELECT * FROM {table}").fetchall() for table in sorted(tables)
                               if table != "document_versions"])
            self.assertFalse(set(old) & set(R.SID.findall(repr(copies[-1]))))
        self.assertEqual(copies[0], copies[1])

    def test_a_folder_name_with_uri_characters(self):
        folder = self.root / "issue#1904?mode=rwc"
        folder.mkdir()
        index(folder / "index.db", "source-set:v1:path-one")
        self.assertEqual(R.repin(folder / "index.db", folder / "copy.db", RECORDED), 4)
        self.assertEqual([path.name for path in self.root.iterdir()], [folder.name])

    def test_a_stored_id_that_cannot_be_recomputed_stops_it(self):
        index(self.root / "i.db", "source-set:v1:path-one")
        with connect(self.root / "i.db") as db:
            db.execute("UPDATE native_version_declarations SET key_ordinal = 7 WHERE name = 'L'")
        with self.assertRaisesRegex(R.Mismatch, "cannot recompute the stored ID .* type L in A.java"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)

    def test_a_reference_to_an_unknown_declaration_stops_it(self):
        index(self.root / "i.db", "source-set:v1:path-one")
        with connect(self.root / "i.db") as db:
            db.execute("UPDATE native_version_calls SET owner_syntax_id = 'sid:v1:gone'")
        with self.assertRaisesRegex(R.Mismatch, "native_version_calls refers to an unknown declaration"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)

    def test_an_old_id_left_anywhere_in_the_copy_stops_it(self):
        old = index(self.root / "i.db", "source-set:v1:path-one")
        with connect(self.root / "i.db") as db:
            db.execute("UPDATE native_version_calls SET spelling = ?", (f"f({old[1]})",))
        with self.assertRaisesRegex(R.Mismatch, f"native_version_calls still holds the old ID {old[1]}"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)

    def test_two_declarations_with_one_recomputed_id_stop_it(self):
        index(self.root / "i.db", "source-set:v1:path-one")
        real = R.declaration_id
        R.declaration_id = lambda source_set, *parts: "same" if source_set == RECORDED else real(source_set, *parts)
        self.addCleanup(setattr, R, "declaration_id", real)
        with self.assertRaisesRegex(R.Mismatch, "two declarations got the same recomputed ID"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)


class Steps(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve() / "corpus#1"
        self.manifest = json.loads(R.MANIFEST.read_text())
        self.ran = []

    def main(self, *arguments):
        """main()'s exit code and what it printed as errors."""
        errors = io.StringIO()
        with patch.object(sys, "argv", ["rebuild-reference.py", "--root", str(self.root), *arguments]), \
                contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO()):
            try:
                return R.main(), errors.getvalue()
            except SystemExit as exit:
                return exit.code, errors.getvalue()

    def test_an_interrupted_install_starts_again(self):
        """uv makes the interpreter first and the packages later, not all of them with a recorded version."""
        recorded = self.manifest["environment"]
        python = self.root / "venv/bin/python"
        python.parent.mkdir(parents=True)
        good = json.dumps([recorded["python"], recorded["packages"]])

        def run(argv, cwd, env):
            self.assertFalse(stamp.exists(), "an install starts without the stamp")
            self.ran.append([str(arg) for arg in argv[:2]])
            if argv[1] == "pip":
                python.write_text(f"#!/bin/sh\necho '{good}'\n")

        stamp = self.root / "venv" / R.INSTALLED
        for printed, finished in (("", True), ('["3.12.14", {}]', True), (good, False)):
            python.write_text(f"#!/bin/sh\necho '{printed}'\n" if printed else "#!/bin/sh\nexit 1\n")
            python.chmod(0o755)
            stamp.touch() if finished else stamp.unlink(missing_ok=True)
            self.ran.clear()
            with patch.object(R, "run", run):
                self.assertEqual(R.python_environment(self.root, self.manifest, {}), python)
                self.assertEqual(self.ran, [["uv", "venv"], ["uv", "pip"]])
                R.python_environment(self.root, self.manifest, {})
            self.assertEqual(len(self.ran), 2, "a complete environment is kept")

    def test_wrong_cards_stop_before_the_vectors(self):
        def run(argv, cwd, env):
            self.ran.append(Path(argv[2]).name if "-I" in argv else argv[0])
            if "scripts/cards.py" in argv:
                # Relative, because cards.py puts the path into a URI too.
                self.assertEqual(argv[-2:], ["build/repinned.db", "results/cards.jsonl"])
                self.assertNotEqual(env["HOME"], os.environ["HOME"])
                (cwd / argv[-1]).write_text('{"id": "sid:v1:other"}\n')
            elif "index" in argv:
                (Path(env["HOME"]) / "index.db").touch()

        with patch.object(R, "run", run), patch.object(R, "stop_daemon"), patch.object(R, "repin", return_value=1), \
                patch.object(R, "python_environment", return_value="python"), patch.object(R, "model"):
            code, errors = self.main()
        self.assertEqual(code, 1)
        self.assertRegex(errors, r"error: results/cards.jsonl: [0-9a-f]{64}, recorded " + self.manifest["cards"]["sha256"])
        self.assertIn("1 cards, recorded 6722", errors)
        self.assertEqual(self.ran[-1], "cards.py")
        self.assertNotIn("embed.py", self.ran)

    def test_a_killed_run_leaves_no_daemon_in_the_way(self):
        """The folder goes only after the last run's daemon, and SIGTERM stops this run's."""
        left_over = self.root / "build/home/left-over"
        left_over.parent.mkdir(parents=True)
        left_over.touch()
        (self.root / R.MARKER).touch()
        stops = []

        def run(argv, cwd, env):
            if "index" in argv:
                os.kill(os.getpid(), signal.SIGTERM)

        self.addCleanup(signal.signal, signal.SIGTERM, signal.getsignal(signal.SIGTERM))
        with patch.object(R, "run", run), patch.object(R, "stop_daemon", lambda _: stops.append(left_over.exists())), \
                patch.object(R, "python_environment", return_value="python"), patch.object(R, "model"):
            code, _ = self.main()
        self.assertEqual((code, stops), (143, [True, False]))

    def test_a_daemon_that_stops_by_itself_is_no_error(self):
        listings = iter(["  7 /x/trellis daemon\n  8 /y/trellis daemon\n", "  8 /y/trellis daemon\n"])
        with patch.object(R.subprocess, "check_output", lambda *_, **__: next(listings)), \
                patch.object(R.os, "kill", side_effect=ProcessLookupError) as kill:
            R.stop_daemon(Path("/x/trellis"))
        kill.assert_called_once_with(7, signal.SIGTERM)

    def test_the_callers_settings_stay_out(self):
        with patch.dict(os.environ, {"UV_INDEX_URL": "x", "HF_TOKEN": "x", "NETRC": "x", "TRELLIS_SEARCH_MODEL": "x"}):
            env = R.clean_environment(self.root)
        self.assertFalse({"UV_INDEX_URL", "HF_TOKEN", "NETRC", "TRELLIS_SEARCH_MODEL"} & set(env))

    def test_a_foreign_folder_is_left_alone(self):
        (self.root / "build").mkdir(parents=True)
        (self.root / "KEEP.md").write_text("mine")
        with patch.object(R, "run", lambda *_: self.fail("ran a command")):
            code, errors = self.main("--downloads-only")
        self.assertEqual(code, 2)
        self.assertIn("is not empty and holds no parity corpus", errors)
        self.assertEqual(sorted(path.name for path in self.root.iterdir()), ["KEEP.md", "build"])
        self.assertEqual((self.root / "KEEP.md").read_text(), "mine")


if __name__ == "__main__":
    unittest.main()
