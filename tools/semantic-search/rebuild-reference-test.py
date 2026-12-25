#!/usr/bin/env python3
"""Tests of rebuild-reference.py's declaration IDs, on the recorded query answers and a small index."""
import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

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


def index(path, source_set):
    """A Java file: its module, a type `A`, a method `m(String...)` and a class inside the method."""
    signature = {"parameterTypes": ["String"], "typeParameterCount": 1, "variadic": True}
    owner, method = R.key("type", "A", 0), R.key("method", "m", 0, signature)
    make = lambda ancestors, declaration: R.declaration_id(source_set, "A.java", "java", ancestors, declaration)
    module, outer = make([], R.key("module", None, 0)), make([], owner)
    inner, local = make([owner], method), make([owner, method], R.key("type", "L", 0))
    with sqlite3.connect(path) as db:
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
            with sqlite3.connect(self.root / f"{name}-copy.db") as db:
                tables = [row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")]
                self.assertNotIn("unrelated", tables)
                copies.append([db.execute(f"SELECT * FROM {table}").fetchall() for table in sorted(tables)
                               if table != "document_versions"])
            self.assertFalse(set(old) & set(R.SID.findall(repr(copies[-1]))))
        self.assertEqual(copies[0], copies[1])

    def test_a_stored_id_that_cannot_be_recomputed_stops_it(self):
        index(self.root / "i.db", "source-set:v1:path-one")
        with sqlite3.connect(self.root / "i.db") as db:
            db.execute("UPDATE native_version_declarations SET key_ordinal = 7 WHERE name = 'L'")
        with self.assertRaisesRegex(R.Mismatch, "cannot recompute the stored ID .* type L in A.java"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)

    def test_a_reference_to_an_unknown_declaration_stops_it(self):
        index(self.root / "i.db", "source-set:v1:path-one")
        with sqlite3.connect(self.root / "i.db") as db:
            db.execute("UPDATE native_version_calls SET owner_syntax_id = 'sid:v1:gone'")
        with self.assertRaisesRegex(R.Mismatch, "native_version_calls refers to an unknown declaration"):
            R.repin(self.root / "i.db", self.root / "copy.db", RECORDED)

    def test_an_old_id_left_anywhere_in_the_copy_stops_it(self):
        old = index(self.root / "i.db", "source-set:v1:path-one")
        with sqlite3.connect(self.root / "i.db") as db:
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


if __name__ == "__main__":
    unittest.main()
