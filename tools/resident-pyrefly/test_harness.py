"""The resident Pyrefly harness fails closed (#1508): delta checks never pass on a missing
comparison, a document whose admitted evidence changed outside a delta fails while a
presentation-only change is recorded, the batch row's module roots and names are reproduced, and the edit
generator gives valid, seeded steps. Run with
`python3 -m unittest discover -s tools/resident-pyrefly -p 'test_*.py'`."""
import ast
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import harness  # noqa: E402
import edits  # noqa: E402
import python_plan  # noqa: E402


def varint(n):
    out = bytearray()
    while True:
        byte = n & 0x7F
        n >>= 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def field(number, payload):
    return varint(number << 3 | 2) + varint(len(payload)) + payload


def document(path, symbol="s", doc=None):
    """A Document: its path and one symbol information, with documentation when given."""
    info = field(1, symbol.encode()) + (field(3, doc.encode()) if doc else b"")
    return field(1, path.encode()) + field(3, info)


class CheckTests(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())

    def artifact(self, documents):
        path = self.dir / "out.scip"
        path.write_bytes(field(1, b"") + b"".join(field(2, d) for d in documents))
        return path

    def corpus(self):
        corpus = harness.Corpus.__new__(harness.Corpus)
        corpus.name = "probe"
        corpus.record = {"failures": []}
        return corpus

    def test_a_delta_never_passes_on_a_missing_comparison(self):
        corpus = self.corpus()
        cli = {"a.py": document("a.py"), "b.py": document("b.py")}
        reply = {"artifact": self.artifact([cli["a.py"]]), "emitted": ["a.py", "b.py"], "reemitted": ["a.py", "b.py"]}
        corpus.check_delta(reply, cli, cli, "step")
        failures = corpus.record["failures"]
        self.assertTrue(any("re-emitted without its output" in f for f in failures), failures)
        self.assertTrue(any("the artifact holds" in f for f in failures), failures)

    def test_inherited_presentation_is_recorded_and_evidence_fails(self):
        base = {"a.py": document("a.py"), "b.py": document("b.py", doc="old")}
        reply = {"artifact": self.artifact([base["a.py"]]), "emitted": ["a.py"], "reemitted": ["a.py"]}
        # b.py's hover text changed in the CLI's output: presentation only (C3 a).
        corpus = self.corpus()
        counts = corpus.check_delta(reply, dict(base, **{"b.py": document("b.py", doc="new")}), base, "step")
        self.assertEqual(corpus.record["failures"], [])
        self.assertEqual(counts["presentationOnlyInherited"], ["b.py"])
        self.assertEqual(counts["bytesEqual"], 1)
        # b.py's symbol changed: the delta is not closed.
        corpus = self.corpus()
        corpus.check_delta(reply, dict(base, **{"b.py": document("b.py", symbol="t")}), base, "step")
        self.assertTrue(any("b.py changed outside the delta" in f for f in corpus.record["failures"]))

    def test_a_reemitted_document_passes_on_evidence_and_fails_otherwise(self):
        cli = {"a.py": document("a.py", doc="cli")}
        corpus = self.corpus()
        reply = {"artifact": self.artifact([document("a.py", doc="driver")]), "emitted": ["a.py"],
                 "reemitted": ["a.py"]}
        counts = corpus.check_delta(reply, cli, cli, "step")
        self.assertEqual((counts["bytesEqual"], counts["evidenceEqual"]), (0, 1))
        corpus = self.corpus()
        reply["artifact"] = self.artifact([document("a.py", symbol="other")])
        corpus.check_delta(reply, cli, cli, "step")
        self.assertTrue(corpus.record["failures"])

    def test_a_delta_that_differs_only_in_a_relationship_fails(self):
        """#1545: a re-emitted document whose relationships differ from the CLI's is not equal,
        and one whose relationships differ only in order passes on admitted evidence."""
        def doc(*relationships):
            info = field(1, b"S#") + b"".join(field(4, field(1, t) + varint(3 << 3) + varint(1))
                                              for t in relationships)
            return field(1, b"a.py") + field(3, info)

        cli = {"a.py": doc(b"A#", b"B#")}
        for emitted, passes in ((doc(b"B#", b"A#"), True), (doc(b"A#"), False), (doc(b"A#", b"C#"), False)):
            corpus = self.corpus()
            reply = {"artifact": self.artifact([emitted]), "emitted": ["a.py"], "reemitted": ["a.py"]}
            counts = corpus.check_delta(reply, cli, cli, "step")
            if passes:
                self.assertEqual((counts["bytesEqual"], counts["evidenceEqual"], corpus.record["failures"]),
                                 (0, 1, []))
            else:
                self.assertEqual((counts["bytesEqual"], counts["evidenceEqual"]), (0, 0))
                self.assertTrue(any(f.startswith("step: a.py:") for f in corpus.record["failures"]),
                                corpus.record["failures"])


class PlanTests(unittest.TestCase):
    """The batch row's roots and module names, as `settings_tests` pins them for the plan."""

    def names(self, paths, pyproject=None):
        return python_plan.plan(paths, pyproject)[1]

    def ambiguous(self, names, path):
        return names.get(path) == python_plan.ambiguous_module_name(path) and "/" in names[path]

    def test_module_names_never_alias_a_module(self):
        found = self.names(["pkg/foo.bar.py", "pkg/foo/bar.py", "pkg/foo/__init__.py"])
        self.assertTrue(self.ambiguous(found, "pkg/foo.bar.py"), found)
        self.assertEqual(len(found), 1)
        found = self.names(["a/b.c-d.py", "a/b/c-d.py"])
        self.assertTrue(self.ambiguous(found, "a/b.c-d.py") and self.ambiguous(found, "a/b/c-d.py"))
        found = self.names(["x-y.py", "x-y.pyi", "z-w.py", "z-w/__init__.py", "q-r/s.py", "2024/report.py"])
        self.assertEqual((found["x-y.py"], found["x-y.pyi"]), ("x-y", "x-y"))
        self.assertTrue(self.ambiguous(found, "z-w.py") and self.ambiguous(found, "z-w/__init__.py"))
        self.assertEqual((found["q-r/s.py"], found["2024/report.py"]), ("q-r.s", "2024.report"))
        found = self.names(["src/pkg/a.py", "pkg/a.py", "src/pkg/b.py", "src/__init__.py", "src/my-tool/x.py"])
        self.assertTrue(self.ambiguous(found, "src/pkg/a.py") and self.ambiguous(found, "pkg/a.py"))
        self.assertNotIn("src/pkg/b.py", found)
        self.assertEqual((found["src/__init__.py"], found["src/my-tool/x.py"]), ("src", "src.my-tool.x"))
        found = self.names(["src/keep.py", "src/foo.bar.py", "foo/__init__.py", "foo/bar.py"])
        self.assertTrue(self.ambiguous(found, "src/foo.bar.py"))
        self.assertEqual(len(found), 1)
        src = b'[tool.setuptools]\npackage-dir = { "" = "src" }\n'
        found = self.names(["src/pkg/a.py", "pkg/a.py", "src/pkg/b.py"], src)
        self.assertTrue(self.ambiguous(found, "src/pkg/a.py") and self.ambiguous(found, "pkg/a.py"))
        self.assertNotIn("src/pkg/b.py", found)

    def test_search_paths_are_the_declared_roots_then_src_then_the_checkout(self):
        pyproject = (b'[tool.uv.workspace]\nmembers = ["plugins/x", "empty"]\n'
                     b'[tool.setuptools]\npackage-dir = { "" = "src" }\n')
        search, _ = python_plan.plan(["src/pkg/a.py", "plugins/x/m/b.py", "tools/c.py"], pyproject)
        self.assertEqual(search, ["plugins/x", "src", "."])
        layout = b'[project]\nname = "layout"\n'
        self.assertEqual(python_plan.plan(["src/pkg/__init__.py", "src/pkg/a.py", "tools/x.py"], layout)[0],
                         ["src", "."])
        self.assertEqual(python_plan.plan(["src/mod.py"], layout)[0], ["src", "."])
        self.assertEqual(python_plan.plan(["src/__init__.py", "src/my-tool/x.py"], layout)[0], ["."])


class CaptureTests(unittest.TestCase):
    def test_the_corpus_copy_takes_the_root_inputs_trellis_captures(self):
        import re
        source = (Path(__file__).resolve().parents[2] / "src/capture_records.rs").read_text()
        start = source.index("pub const ROOT_CONFIG_INPUTS")
        block = source[start:source.index("];", start)]
        self.assertEqual(harness.ROOT_CONFIGS, tuple(re.findall(r'^\s+"([^"]+)",', block, re.M)))
        for name in ("pytest.ini", "tox.ini", "pyrefly.toml", ".pyrefly.toml", "mypy.ini"):
            self.assertIn(name, harness.ROOT_CONFIGS)


class EditTests(unittest.TestCase):
    def test_generated_steps_are_seeded_unique_and_parse(self):
        root = Path(tempfile.mkdtemp())
        (root / "m.py").write_text(
            'LIMIT = 3\n\n\ndef f(a: int, b: int = 1) -> int:\n    """Docs."""\n    return a + b\n\n\n'
            "def g(x):\n    y = x\n    return y\n")
        first = edits.generate(root, 6, 7)
        self.assertEqual(first, edits.generate(root, 6, 7))
        self.assertEqual(len({s["where"] for s in first}), len(first))
        source = (root / "m.py").read_text()
        for step in first:
            (old, new), = step["replace"]["m.py"]
            self.assertEqual(source.count(old), 1, step)
            ast.parse(source.replace(old, new))
            self.assertEqual(step["expect"], "delta")
        self.assertTrue({"body", "signature-param", "module-constant-type"} <= {s["kind"] for s in first})
        # One file is every document, so any edit to it may escalate (#1767).
        self.assertTrue(all(s["allowFull"] == "everything affected" for s in first))
        json.dumps(first)

    def test_a_step_may_come_back_full_only_when_every_file_depends_on_its_edit(self):
        # producers-python: every module loads `pkg`, and b imports a (#1767).
        root = Path(tempfile.mkdtemp())
        (root / "pkg").mkdir()
        (root / "pkg/__init__.py").write_text('VERSION = "1"\n')
        (root / "pkg/a.py").write_text('def greet(name):\n    return "hello " + name\n')
        (root / "pkg/b.py").write_text(
            'from pkg.a import greet\n\n\ndef welcome(user):\n    return greet(user) + "!"\n')
        steps = edits.generate(root, 99, 1508)
        allowed = {path for step in steps if "allowFull" in step for path in step["replace"]}
        self.assertEqual(allowed, {"pkg/__init__.py"})
        self.assertNotIn("allowFull", harness.delta_probe_step(steps))
        self.assertTrue(all(step["expect"] == "delta" for step in steps))
        self.assertTrue({"pkg/a.py", "pkg/b.py"} <= {p for step in steps for p in step["replace"]})
        # A relative import and a parent package count; an unrelated sibling does not.
        (root / "pkg/a.py").write_text("from . import b\n")
        (root / "other.py").write_text("X = 1\n")
        users = edits.dependents(root, sorted(root.rglob("*.py")))
        self.assertEqual(users[root / "pkg/b.py"], {root / "pkg/b.py", root / "pkg/a.py"})
        self.assertEqual(users[root / "pkg/__init__.py"],
                         {root / "pkg/__init__.py", root / "pkg/a.py", root / "pkg/b.py"})
        self.assertEqual(users[root / "other.py"], {root / "other.py"})

    def test_an_import_that_resolves_to_no_corpus_file_adds_no_dependency(self):
        # Prime2's #1778 corpus: each file imports the other's bare name, which no search root
        # (only `.`) resolves, so neither depends on the other and the step must stay a delta.
        root = Path(tempfile.mkdtemp())
        (root / "left").mkdir()
        (root / "right").mkdir()
        (root / "left/prime2_a.py").write_text(
            'import prime2_b\n\nA = "alpha"\n\ndef a(name):\n    return "left " + name\n')
        (root / "right/prime2_b.py").write_text(
            'import prime2_a\n\nB = "beta"\n\ndef b(name):\n    return "right " + name\n')
        steps = edits.generate(root, 1, 1508)
        self.assertEqual(len(steps), 1)
        self.assertEqual(steps[0]["expect"], "delta")
        self.assertNotIn("allowFull", steps[0])
        self.assertIs(harness.delta_probe_step(steps), steps[0])
        for path, users in edits.dependents(root, sorted(root.rglob("*.py"))).items():
            self.assertEqual(users, {path})

    def test_relative_imports_start_from_the_planned_package(self):
        # Prime2's second #1778 corpus: `src` is a search root, so these are top-level modules
        # with no package, and their relative imports resolve to nothing.
        root = Path(tempfile.mkdtemp())
        (root / "src").mkdir()
        (root / "src/prime2_a.py").write_text(
            'from . import prime2_b\n\nA = "alpha"\n\ndef a(name):\n    return "left " + name\n')
        (root / "src/prime2_b.py").write_text(
            'from . import prime2_a\n\nB = "beta"\n\ndef b(name):\n    return "right " + name\n')
        steps = edits.generate(root, 1, 1508)
        self.assertEqual(len(steps), 1)
        self.assertEqual(steps[0]["expect"], "delta")
        self.assertNotIn("allowFull", steps[0])
        self.assertIs(harness.delta_probe_step(steps), steps[0])
        for path, users in edits.dependents(root, sorted(root.rglob("*.py"))).items():
            self.assertEqual(users, {path})
        # Within a package: `..` from pkg.sub reaches pkg; `...` climbs above the top package.
        root = Path(tempfile.mkdtemp())
        (root / "pkg/sub").mkdir(parents=True)
        (root / "pkg/__init__.py").write_text("")
        (root / "pkg/sub/__init__.py").write_text("from . import m\n")
        (root / "pkg/sub/m.py").write_text("from .. import other\n")
        (root / "pkg/other.py").write_text("from ... import top\n")
        (root / "top.py").write_text("")
        users = edits.dependents(root, sorted(root.rglob("*.py")))
        self.assertEqual(users[root / "pkg/other.py"], {root / "pkg/other.py", root / "pkg/sub/m.py",
                                                        root / "pkg/sub/__init__.py"})
        self.assertEqual(users[root / "pkg/sub/m.py"], {root / "pkg/sub/m.py",
                                                        root / "pkg/sub/__init__.py"})
        self.assertEqual(users[root / "top.py"], {root / "top.py"})

    def test_absolute_imports_resolve_against_the_harness_search_roots(self):
        # `src` is a search root here, so the planned module is `pkg.a`; `src.pkg.a` names no
        # planned module.
        root = Path(tempfile.mkdtemp())
        (root / "src/pkg").mkdir(parents=True)
        (root / "tools").mkdir()
        (root / "src/pkg/__init__.py").write_text("")
        (root / "src/pkg/a.py").write_text("X = 1\n")
        (root / "tools/x.py").write_text("from pkg.a import X\n")
        (root / "tools/y.py").write_text("import src.pkg.a\n")
        (root / "tools/z.py").write_text("import a\nfrom tools import missing\n")
        users = edits.dependents(root, sorted(root.rglob("*.py")))
        self.assertEqual(users[root / "src/pkg/a.py"], {root / "src/pkg/a.py", root / "tools/x.py"})
        self.assertEqual(users[root / "src/pkg/__init__.py"],
                         {root / p for p in ("src/pkg/__init__.py", "src/pkg/a.py", "tools/x.py")})
        self.assertEqual(users[root / "tools/z.py"], {root / "tools/z.py"})

    def test_a_plain_module_is_no_parent_package(self):
        # Prime2's #1778 corpus: `prime2_pkg.py` beside `prime2_pkg/leaf.py`, with no imports
        # and no `__init__.py`. The module does not contain the leaf, so the body step must stay
        # a delta and the probe runs on it.
        root = Path(tempfile.mkdtemp())
        (root / "prime2_pkg").mkdir()
        (root / "prime2_pkg.py").write_text('def f(name):\n    return "a " + name\n')
        (root / "prime2_pkg/leaf.py").write_text("pass\n")
        steps = edits.generate(root, 1, 1508)
        self.assertEqual(len(steps), 1)
        self.assertEqual(steps[0]["expect"], "delta")
        self.assertNotIn("allowFull", steps[0])
        self.assertIs(harness.delta_probe_step(steps), steps[0])
        for path, users in edits.dependents(root, sorted(root.rglob("*.py"))).items():
            self.assertEqual(users, {path})
        # A direct import of the plain module still resolves to it.
        (root / "prime2_pkg/leaf.py").write_text("import prime2_pkg\n")
        users = edits.dependents(root, sorted(root.rglob("*.py")))
        self.assertEqual(users[root / "prime2_pkg.py"],
                         {root / "prime2_pkg.py", root / "prime2_pkg/leaf.py"})

    def test_a_module_the_plan_names_by_path_is_never_an_import_target(self):
        # trellisbot's #1778 corpus: `a.py` and `src/a.py` both plan as `a`, so python_plan
        # gives both path-bound `trellis-ambiguous/...` names, and `import a` reaches neither.
        root = Path(tempfile.mkdtemp())
        (root / "src").mkdir()
        (root / "a.py").write_text('import b\n\nA = "alpha"\n\ndef f(name):\n    return "a " + name\n')
        (root / "src/a.py").write_text('S = "src"\n\ndef g(name):\n    return "s " + name\n')
        (root / "src/b.py").write_text('import a\n\nB = "beta"\n\ndef h(name):\n    return "b " + name\n')
        _, names = python_plan.plan(["a.py", "src/a.py", "src/b.py"], None)
        self.assertEqual(set(names), {"a.py", "src/a.py"})
        users = edits.dependents(root, sorted(root.rglob("*.py")))
        self.assertEqual(users[root / "a.py"], {root / "a.py"})
        self.assertEqual(users[root / "src/a.py"], {root / "src/a.py"})
        self.assertEqual(users[root / "src/b.py"], {root / "src/b.py", root / "a.py"})
        steps = edits.generate(root, 6, 1508)
        self.assertTrue(steps)
        self.assertFalse([step for step in steps if "allowFull" in step])
        self.assertIsNotNone(harness.delta_probe_step(steps))

    def test_the_harness_accepts_full_only_for_the_reason_the_step_allows(self):
        step = {"expect": "delta", "allowFull": "everything affected"}
        self.assertTrue(harness.expected_mode(step, "delta", None))
        self.assertTrue(harness.expected_mode(step, "full", "everything affected"))
        self.assertFalse(harness.expected_mode(step, "full", "empty delta"))
        self.assertFalse(harness.expected_mode(step, "reload", "everything affected"))
        self.assertFalse(harness.expected_mode({"expect": "delta"}, "full", "everything affected"))
        self.assertFalse(harness.expected_mode({"expect": "delta"}, "full", None))


class DriverLogTests(unittest.TestCase):
    def test_a_failed_corpus_prints_the_end_of_the_driver_log(self):
        with tempfile.TemporaryDirectory() as temp:
            corpus = harness.Corpus.__new__(harness.Corpus)
            corpus.name, corpus.dir, corpus.starts, corpus.driver = "probe", Path(temp), 2, None
            corpus.record = {"failures": []}
            (Path(temp) / "driver-1.stderr").write_text("an earlier driver\n")
            (Path(temp) / "driver-2.stderr").write_text("".join(f"line {i}\n" for i in range(500)))
            corpus.run_checks = mock.Mock(side_effect=harness.HarnessError("driver ended"))
            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                corpus.run()
            self.assertEqual(printed.getvalue().splitlines(), [
                "== probe", "--- the end of driver-2.stderr:",
                *[f"line {i}" for i in range(440, 500)], "FAIL probe: error: driver ended"])
            self.assertEqual(corpus.record["failures"], ["error: driver ended"])


if __name__ == "__main__":
    unittest.main()
