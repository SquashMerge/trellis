#!/usr/bin/env python3
"""Check the re-import identity harness's pure parts, without a Trellis binary or daemon."""
import importlib.util
import io
import sqlite3
import tempfile
import unittest
from contextlib import closing, redirect_stderr
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("semantic_identity", TOOLS / "semantic-identity.py")
H = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(H)


def field(number, payload):
    return H._length_field(number, payload)


def varint_field(number, value):
    return H._encode_varint(number << 3) + H._encode_varint(value)


class ProjectRoot(unittest.TestCase):
    def index(self, root):
        tool = field(1, b"rust-analyzer") + field(2, b"1.99.1")
        metadata = varint_field(1, 0) + field(2, tool) + field(3, root.encode()) + varint_field(4, 1)
        document = field(1, b"src/lib.rs") + field(4, b"python")
        return field(1, metadata) + field(2, document) + field(2, document) + field(3, b"external")

    def test_only_the_project_root_changes(self):
        before = self.index("file:///runs/abc/worktree")
        after = H.rewrite_project_root(before, "file:///work/space")
        self.assertEqual(after, self.index("file:///work/space"))

    def test_a_root_longer_than_127_bytes_reencodes_lengths(self):
        root = "file:///" + "d/" * 100
        after = H.rewrite_project_root(self.index("file:///x"), root)
        self.assertEqual(after, self.index(root))

    def test_missing_metadata_is_refused(self):
        with self.assertRaises(ValueError):
            H.rewrite_project_root(field(2, b"doc"), "file:///x")

    def test_truncated_input_is_refused(self):
        with self.assertRaises(ValueError):
            H.rewrite_project_root(self.index("file:///x")[:-3], "file:///y")

    def test_file_uri_percent_encodes(self):
        self.assertEqual(H.file_uri("/a b/c"), "file:///a%20b/c")


class Digests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.temp.cleanup()

    def db(self, name, rows, metadata=(("2026-01-01", 7),)):
        path = Path(self.temp.name) / name
        with closing(sqlite3.connect(path)) as conn:
            conn.execute("CREATE TABLE facts(id, body, blob)")
            conn.execute("CREATE TABLE index_metadata(indexed_at TEXT, last_opened_at INTEGER)")
            conn.executemany("INSERT INTO facts VALUES(?,?,?)", rows)
            conn.executemany("INSERT INTO index_metadata VALUES(?,?)", metadata)
            conn.commit()
        return path

    def test_row_order_does_not_matter(self):
        a = self.db("a.db", [(1, "x", b"\x00"), (2, "y", None)])
        b = self.db("b.db", [(2, "y", None), (1, "x", b"\x00")])
        self.assertEqual(H.compare(H.digest_db(a, []), H.digest_db(b, [])), [])

    def test_a_changed_value_type_or_duplicate_is_a_difference(self):
        a = H.digest_db(self.db("a.db", [(1, "x", None)]), [])
        for name, rows in (("type.db", [(1, b"x", None)]), ("int.db", [("1", "x", None)]),
                           ("dup.db", [(1, "x", None), (1, "x", None)]), ("value.db", [(1, "z", None)])):
            self.assertEqual(H.compare(a, H.digest_db(self.db(name, rows), [])), ["facts"], name)

    def test_volatile_columns_and_substituted_tokens_are_normalized(self):
        a = self.db("a.db", [(1, "gen-aaaa in text", b"req-1")], metadata=(("t1", 1),))
        b = self.db("b.db", [(1, "gen-bbbb in text", b"req-2")], metadata=(("t2", 2),))
        first = H.digest_db(a, [("gen-aaaa", "<g>"), ("req-1", "<r>")])
        second = H.digest_db(b, [("gen-bbbb", "<g>"), ("req-2", "<r>")])
        self.assertEqual(H.compare(first, second), [])
        self.assertEqual(H.compare(first, H.digest_db(b, [])), ["facts"])

    def test_random_identities_become_markers(self):
        path = Path(self.temp.name) / "tokens.db"
        with closing(sqlite3.connect(path)) as conn:
            conn.execute("CREATE TABLE index_metadata(index_generation TEXT)")
            conn.execute("CREATE TABLE semantic_raw_batches(producer_id TEXT, descriptor_bytes BLOB)")
            conn.execute("INSERT INTO index_metadata VALUES('g-1')")
            conn.execute("INSERT INTO semantic_raw_batches VALUES('scip-typescript', ?)",
                         (b'{"generation":{"generationId":"abc123"}}',))
            conn.commit()
        self.assertEqual(H.db_tokens(path), [("abc123", "<generation:scip-typescript>"),
                                             ("g-1", "<index-generation>")])

    def test_another_row_count_is_a_difference_even_with_equal_digests(self):
        one = {"t": {"rows": 1, "columns": ["a"], "digest": "00"}}
        two = {"t": {"rows": 2, "columns": ["a"], "digest": "00"}}
        self.assertEqual(H.compare(one, two), ["t"])
        self.assertEqual(H.compare(one, dict(one)), [])

    def test_a_masked_column_still_compares_null_and_storage_class(self):
        # NULL against a value, and TEXT against BLOB, differ in a volatile column and in a
        # cross-binary column; equal storage classes with other values do not.
        def db(name, key, ordinal):
            path = Path(self.temp.name) / name
            with closing(sqlite3.connect(path)) as conn:
                conn.execute("CREATE TABLE semantic_payloads(payload_id, payload_key)")
                conn.execute("CREATE TABLE refs(provenance_ordinal)")
                conn.execute("INSERT INTO semantic_payloads VALUES(1, ?)", (key,))
                conn.execute("INSERT INTO refs VALUES(?)", (ordinal,))
                conn.commit()
            return H.digest_db(path, [], H.CROSS_BINARY)
        base = db("base.db", "k1", 3)
        self.assertEqual(H.compare(base, db("same.db", "k2", 4)), [])
        self.assertEqual(H.compare(base, db("null.db", None, 3)), ["semantic_payloads"])
        self.assertEqual(H.compare(base, db("blob.db", b"k1", 3)), ["semantic_payloads"])
        self.assertEqual(H.compare(base, db("nullord.db", "k1", None)), ["refs"])
        self.assertEqual(H.compare(base, db("textord.db", "k1", "3")), ["refs"])

    def test_sample_names_the_rows_on_each_side(self):
        a = self.db("a.db", [(1, "same", None), (2, "left", None)])
        b = self.db("b.db", [(1, "same", None), (2, "right", None)])
        sample = H.sample_difference(a, [], b, [], "facts")
        self.assertEqual(sample["onlyFirst"], [[2, "left", None]])
        self.assertEqual(sample["onlySecond"], [[2, "right", None]])


class CrossBinary(unittest.TestCase):
    def test_only_the_binary_identity_is_masked(self):
        with tempfile.TemporaryDirectory() as temp:
            def index(name, exe, toolchain, revision, proof, span):
                path = Path(temp) / name
                with closing(sqlite3.connect(path)) as conn:
                    conn.executescript(
                        "CREATE TABLE native_producers(id, executable_hash);"
                        "CREATE TABLE native_revisions(id, toolchain_hash, native_revision_id, published_index_revision);"
                        "CREATE TABLE revision_capture_inputs(revision_id, input_key, payload);"
                        "CREATE TABLE semantic_raw_proofs(capture_id, proof_id, fact_digest);"
                        "CREATE TABLE semantic_references(spelling, start_byte, provenance_ordinal, revision);")
                    conn.execute("INSERT INTO native_producers VALUES('trellis', ?)", (exe,))
                    conn.execute("INSERT INTO native_revisions VALUES('pin:1', ?, ?, 1)", (toolchain, revision))
                    conn.execute("INSERT INTO revision_capture_inputs VALUES('pin:1', ?, ?)",
                                 (f"executable:/bin/{exe}", f'{{"hash":"{exe}","inode":7}}'))
                    conn.execute("INSERT INTO semantic_raw_proofs VALUES(1, ?, 'fact')", (proof,))
                    conn.execute("INSERT INTO semantic_references VALUES('env', ?, ?, ?)", (span, len(proof), f"in {revision}"))
                    conn.commit()
                return path

            def digests(path, cross):
                subs = H.binary_tokens(path) if cross else []
                return H.digest_db(path, subs, H.CROSS_BINARY if cross else ())

            a = index("a.db", "exe-a", "tool-a", "revision:a", "p1", 10)
            b = index("b.db", "exe-b", "tool-b", "revision:b", "p22", 10)
            self.assertEqual(H.compare(digests(a, True), digests(b, True)), [])
            self.assertNotEqual(H.compare(digests(a, False), digests(b, False)), [])
            # A change in any other column is still a difference.
            c = index("c.db", "exe-c", "tool-c", "revision:c", "p333", 11)
            self.assertEqual(H.compare(digests(a, True), digests(c, True)), ["semantic_references"])


class Arguments(unittest.TestCase):
    def test_env_sets_only_measurement_switches_of_known_labels(self):
        self.assertEqual(H.parse_env(["head=TRELLIS_1415_BASELINE=1", "head=TRELLIS_7_X=a=b"], {"base", "head"}),
                         {"head": {"TRELLIS_1415_BASELINE": "1", "TRELLIS_7_X": "a=b"}})
        for bad in ("nobody=TRELLIS_1_X=1", "head=TRELLIS_1_X", "head==1"):
            with self.assertRaises(SystemExit), redirect_stderr(io.StringIO()):
                H.parse_env([bad], {"base", "head"})

    def test_env_never_routes_a_run_elsewhere(self):
        for key in ("HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR", "TMPDIR", "PATH", "TRELLIS_SEARCH_MODEL",
                    "TRELLIS_DATA_DIR", "TRELLIS_1415", "trellis_1415_x"):
            with self.assertRaises(SystemExit) as exit, redirect_stderr(io.StringIO()) as err:
                H.parse_env([f"head={key}=/somewhere"], {"base", "head"})
            self.assertEqual(exit.exception.code, 2, key)
            self.assertIn("only a measurement switch", err.getvalue(), key)

    def test_a_routing_env_is_refused_before_anything_runs(self):
        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            for name in ("a.scip", "trellis"):
                (temp / name).write_bytes(b"x")
            scratch = temp / "scratch"
            argv = ["--workspace", str(temp), "--artifact", f"rust-analyzer={temp / 'a.scip'}",
                    "--binary", f"a={temp / 'trellis'}", "--binary", f"b={temp / 'trellis'}",
                    "--env", f"b=HOME={temp}", "--scratch", str(scratch)]
            with self.assertRaises(SystemExit) as exit, redirect_stderr(io.StringIO()):
                H.main(argv)
            self.assertEqual(exit.exception.code, 2)
            self.assertFalse(scratch.exists())

    def test_a_producer_given_twice_is_refused_before_anything_runs(self):
        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            for name in ("a.scip", "b.scip", "trellis"):
                (temp / name).write_bytes(b"x")
            scratch = temp / "scratch"
            argv = ["--workspace", str(temp), "--artifact", f"rust-analyzer={temp / 'a.scip'}",
                    "--artifact", f"rust-analyzer={temp / 'b.scip'}", "--binary", f"a={temp / 'trellis'}",
                    "--binary", f"b={temp / 'trellis'}", "--scratch", str(scratch)]
            with self.assertRaises(SystemExit) as exit, redirect_stderr(io.StringIO()) as err:
                H.main(argv)
            self.assertEqual(exit.exception.code, 2)
            self.assertIn("rust-analyzer is given more than once", err.getvalue())
            self.assertFalse(scratch.exists())


if __name__ == "__main__":
    unittest.main()
