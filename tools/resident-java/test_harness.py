"""Unit tests of the resident scip-java harness's comparison and corpus handling (#1547)."""
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import harness  # noqa: E402


def varint(value):
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def field(number, payload):
    return varint(number << 3 | 2) + varint(len(payload)) + payload


def flag(number, value):
    return varint(number << 3) + varint(value)


def relationship(symbol, implementation=True):
    return field(1, symbol.encode()) + flag(2, 1) + flag(3, int(implementation))


def document(path, relationships=()):
    info = field(1, b"demo/Shape#name().")
    for rel in relationships:
        info += field(4, rel)
    return field(1, path.encode()) + field(3, info) + field(4, b"java")


class CompareTest(unittest.TestCase):
    def test_relationships_are_compared_in_any_order(self):
        a = document("src/Shape.java", [relationship("demo/Square#name()."),
                                        relationship("demo/Circle#name().")])
        b = document("src/Shape.java", [relationship("demo/Circle#name()."),
                                        relationship("demo/Square#name().")])
        result = harness.compare({"src/Shape.java": a}, {"src/Shape.java": b})
        self.assertTrue(result["equal"])
        self.assertEqual(result["bytesEqual"], 0)
        self.assertEqual(result["admittedEqual"], 1)

    def test_a_missing_overrider_fails_even_when_occurrences_agree(self):
        ours = document("src/Shape.java", [relationship("demo/Square#name().")])
        oracle = document("src/Shape.java", [relationship("demo/Square#name()."),
                                             relationship("demo/Triangle#name().")])
        result = harness.compare({"src/Shape.java": ours}, {"src/Shape.java": oracle})
        self.assertFalse(result["equal"])
        mismatch = result["handWritten"][0]
        self.assertTrue(mismatch["evidenceEqual"] or "relationshipDiff" in mismatch)
        self.assertEqual(mismatch["relationshipDiff"][0]["symbol"], "demo/Shape#name().")

    def test_generated_documents_are_recorded_not_required(self):
        result = harness.compare({"build/generated/G.java": document("build/generated/G.java")},
                                 {})
        self.assertTrue(result["equal"])
        self.assertEqual(result["generatedDiffer"], 1)
        missing = harness.compare({}, {"src/A.java": document("src/A.java")})
        self.assertFalse(missing["equal"])


class ComposeTest(unittest.TestCase):
    def test_a_delta_is_composed_against_the_last_full_not_the_previous_delta(self):
        # Prime2's counterexample (#1548 review): delta 1 re-emits Override with a new inverse
        # relationship; delta 2 omits it because it did not change since delta 1. Admission
        # composes delta 2 on the full base, so Override reverts to the base's relationships,
        # which the clean oracle does not have: the harness must fail.
        old = document("src/Override.java", [relationship("demo/Old#name().")])
        new = document("src/Override.java", [relationship("demo/Old#name()."),
                                             relationship("demo/New#name().")])
        edited = {i: document("src/Edited.java", [relationship(f"demo/E{i}#name().")])
                  for i in range(3)}
        base = {"src/Override.java": old, "src/Edited.java": edited[0]}
        oracle = {"src/Override.java": new, "src/Edited.java": edited[2]}
        omitted = harness.compose(base, set(), {"src/Edited.java"},
                                  {"src/Edited.java": edited[2]})
        self.assertFalse(harness.compare(omitted, oracle)["equal"])
        closed = harness.compose(base, set(), {"src/Edited.java", "src/Override.java"},
                                 {"src/Edited.java": edited[2], "src/Override.java": new})
        self.assertTrue(harness.compare(closed, oracle)["equal"])
        # A dependent that returns to its base output is correctly inherited again.
        reverted = harness.compose(base, set(), {"src/Edited.java"},
                                   {"src/Edited.java": edited[2]})
        self.assertTrue(harness.compare(reverted, {"src/Override.java": old,
                                                   "src/Edited.java": edited[2]})["equal"])

    def test_documents_deleted_since_the_base_are_not_inherited(self):
        base = {"src/A.java": document("src/A.java"), "src/B.java": document("src/B.java")}
        composed = harness.compose(base, {"src/B.java"}, set(), {})
        self.assertEqual(sorted(composed), ["src/A.java"])
        self.assertFalse(harness.compare(composed, base)["equal"])


class CorpusTest(unittest.TestCase):
    def test_an_overlay_is_copied_and_its_build_lines_appended(self):
        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            base, overlay = temp / "base", temp / "overlay"
            (base / "src").mkdir(parents=True)
            (base / "build.gradle").write_text("plugins { id 'java' }\n")
            (base / "src/A.java").write_text("class A {}\n")
            (overlay / "src").mkdir(parents=True)
            (overlay / "src/B.java").write_text("class B {}\n")
            (overlay / "build-append.gradle").write_text("dependencies {}\n")
            dest = temp / "tree"
            harness.prepare_tree((base, overlay), dest)
            self.assertEqual((dest / "src/B.java").read_text(), "class B {}\n")
            self.assertTrue((dest / "build.gradle").read_text().endswith("dependencies {}\n"))
            self.assertFalse((dest / "build-append.gradle").exists())
            self.assertTrue((dest / ".git").is_dir())
            step = {"id": "s", "ops": [
                {"op": "replace", "path": "src/A.java", "old": "class A", "new": "final class A"},
                {"op": "add", "path": "src/C.java", "text": "class C {}\n"},
                {"op": "delete", "path": "src/B.java"}]}
            lists = harness.apply(step, (dest,))
            self.assertEqual(lists, {"changed": ["src/A.java"], "added": ["src/C.java"],
                                     "deleted": ["src/B.java"]})
            with self.assertRaises(harness.HarnessError):
                harness.apply({"id": "t", "ops": [{"op": "replace", "path": "src/A.java",
                                                   "old": "missing", "new": "x"}]}, (dest,))

    def test_the_probe_steps_apply_to_the_fixture_with_its_overlay(self):
        repo = harness.REPO
        steps = json.loads((repo / "tests/fixtures/resident-java/probe-steps.json").read_text())
        with tempfile.TemporaryDirectory() as temp:
            dest = Path(temp) / "tree"
            harness.prepare_tree((repo / "tests/fixtures/producers/java-gradle",
                                  repo / "tests/fixtures/resident-java/probe"), dest)
            for step in steps:
                harness.apply(step, (dest,))

    def printed(self, call, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            call(*args)
        return out.getvalue().splitlines()

    def test_a_failed_producer_run_prints_the_end_of_its_log(self):
        script = "for i in range(500): print('line', i)\nraise SystemExit({0})"
        with tempfile.TemporaryDirectory() as temp:
            def run(source, timeout=60):
                harness.run([sys.executable, "-uc", source], temp, {},
                            Path(temp) / "oracle-00.log", timeout)

            def fails():
                with self.assertRaises(harness.HarnessError) as raised:
                    run(script.format(1))
                self.assertEqual(str(raised.exception), "oracle-00.log: exit 1")

            def times_out():
                with self.assertRaises(harness.subprocess.TimeoutExpired):
                    run("import time\nprint('waiting')\ntime.sleep(60)", 3)

            self.assertEqual(self.printed(run, script.format(0)), [])
            self.assertEqual(self.printed(fails), ["--- the end of oracle-00.log:"]
                             + [f"line {i}" for i in range(440, 500)])
            self.assertEqual(self.printed(times_out), ["--- the end of oracle-00.log:", "waiting"])

    def test_a_missing_log_prints_nothing(self):
        with tempfile.TemporaryDirectory() as temp:
            self.assertEqual(self.printed(harness.print_tail, Path(temp) / "none.log"), [])

    def test_a_long_log_with_invalid_utf8_is_cut_to_its_end(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "long.log"
            path.write_bytes(b"start\n" + b"\xff" * 40000 + b"\nend\n")
            self.assertEqual(self.printed(harness.print_tail, path),
                             ["--- the end of long.log:", "\ufffd" * (16384 - 5), "end"])


if __name__ == "__main__":
    unittest.main()
