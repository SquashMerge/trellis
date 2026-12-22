"""Reading an answer: every page, at one pin, from the bytes that were compiled and the run that was
checked. `WRONG` is every way a page can be wrong, each applied to pages where nothing is."""

import collections
import copy
import hashlib
from pathlib import Path
import sys
import tempfile
import time
import unittest

import check
from compare import Broken, Place

TEXT = b"fn a() { x::f(); f(); f() }\n"
BASIS = {"indexGeneration": "g", "indexRevision": 1}
PRODUCER = {"producerId": "ra", "revisionId": "r"}
DOCUMENT = {"document": {"path": "a.rs"}, "contentHash": hashlib.sha256(TEXT).hexdigest()}


BASE = {"ref": 0, **PRODUCER}


def proof(name, ref):
    return {"id": name, "basisRef": ref, **PRODUCER, "freshness": "fresh", "document": {"path": "a.rs"}, "contentHash": DOCUMENT["contentHash"]}


def row(call, start, end, tag="boundHere"):
    """A caller row. One without a target has no evidence here, as a syntax-only row has none."""
    here = tag != "noTarget"
    return {"callId": call, "doc": 0, "calleeRange": {"start": start, "end": end}, "calleeText": TEXT[start:end].decode(),
            "bindingMatch": tag, "freshness": "fresh", "projection": None, "semanticBasisRef": 0 if here else None, "targetId": "s" if here else None,
            "binding": {"callId": call, "provenanceId": f"of {call}", "declaredTarget": {"syntaxId": "s"}} if here else None}


ROWS = [row("one", 9, 13), row("two", 17, 18), row("three", 22, 23, "noTarget")]
REFERENCES = [{"document": {"path": "a.rs"}, "range": {"start": s, "end": s + 1}, "provenanceId": "p", "targetSyntaxId": "s"} for s in (9, 12)]


class Fake:
    """Serves ROWS and REFERENCES, `limit` at a time, as both tools; `change` edits an answer.

    It writes only what the reader reads, so `test_each_field_can_break_it` covers all of that.
    """

    def __init__(self, change=lambda offset, answer: None):
        self.change = change

    def call(self, tool, limit=0, offset=0, expectedBasis=None, **_):
        if tool == "trellis_find_symbols":
            answer = {"evidenceBasis": BASIS, "catchingUp": False, "data": {"documents": [DOCUMENT], "symbols": [
                {"symbolId": "s", "stableLookupKey": "a.rs::a", "doc": 0, "nameRange": {"start": 3, "end": 4}}]}}
            answer = copy.deepcopy(answer)
            self.change(0, answer)
            return answer
        stream = [("incoming_call", r) for r in ROWS] + [("references", r) for r in REFERENCES]
        page = stream[offset:offset + limit]
        after = offset + limit if offset + limit < len(stream) else None
        calls, items = ([r for t, r in page if t == kind] for kind in ("incoming_call", "references"))
        tags = collections.Counter(r["bindingMatch"] for r in calls)
        more = offset + limit < len(ROWS if tool == "trellis_explore" else stream)
        completeness = {
            "status": "partial", "truncated": more, "boundSites": 2, "unprovenSites": 1, "limits": ["aliases"],
            "gapDocuments": 2, "causes": [{"cause": "name", "count": 1}, {"cause": "unverifiedInclude", "count": 1}],
            "unverifiedIncludes": 1, "gaps": [{"path": "a.rs", "line": 1, "cause": "unverifiedInclude"}],
            "gapCandidates": [{"path": "a.rs", "line": 1, "cause": "name", "region": "macro"}]}
        counts = {"bindingMatches": {t: tags[t] for t in ("boundHere", "pointsHere", "noTarget")} | {"pointsElsewhere": 1},
                  "pointsElsewhereOmitted": 1, "completeness": completeness}
        bound = [r["callId"] for r in calls if r["binding"]]
        # A page holds the evidence of its own rows, and none when it has no such row.
        shared = {"documents": [DOCUMENT], "semanticBases": [BASE] if bound else [], "semanticDocuments": [],
                  "provenance": [proof(f"of {call}", 0) for call in bound]}
        cited = [{**proof("p", None), "basis": PRODUCER}] if items else []
        if tool == "trellis_explore":
            answer = {"basis": BASIS, "catchingUp": False, "data": {"sections": [{
                "rows": [{"type": t, "row": r} for t, r in page],
                "page": {"offset": offset, "nextOffset": after, "total": len(stream)},
                "meta": {"referenceProvenance": cited, "native": {**shared, "incoming": counts}}}]}}
        else:
            answer = {"evidenceBasis": BASIS, "catchingUp": False, "data": {
                "symbolId": "s", **shared, "callers": calls, "references": {"items": items, "total": len(REFERENCES), "provenance": cited},
                "page": {"offset": offset, "nextOffset": after}, **counts}}
        answer = copy.deepcopy(answer)
        self.change(offset, answer)
        return answer


def asker(change=lambda offset, answer: None):
    fake = Fake(change)
    return check.Asker(fake, fake, BASIS, {"a.rs": TEXT}, PRODUCER)


def on(offset, change):
    """Changes the `data` of the page that starts at `offset`."""
    return lambda here, answer: change(answer["data"]) if here == offset else None


def count(**change):
    return lambda here, answer: answer["data"]["completeness"].update(change)


# way: [(what is wrong, the change, the message it must give)]
WRONG = {
    "wrong page": [
        ("a caller cut", on(0, lambda d: d["callers"].pop()), "a page counts"),
        ("a caller that proves nothing cut", on(2, lambda d: d["callers"].pop()), "a page counts"),
        ("a caller and its count cut", on(2, lambda d: (d["callers"].pop(), d["bindingMatches"].update(noTarget=0))), "a page of 1 rows"),
        ("a reference cut", on(4, lambda d: d["references"].update(items=[])), "2 references"),
        ("a jump over a row", on(0, lambda d: d["page"].update(nextOffset=3)), "a page of 2 rows"),
        ("a step back", on(2, lambda d: d["page"].update(nextOffset=3)), "a page of 2 rows"),
        ("no progress", on(0, lambda d: d["page"].update(nextOffset=0)), "a page of 2 rows"),
        ("another page than was asked for", on(2, lambda d: d["page"].update(offset=0)), "asked for 2"),
        ("an early end", on(2, lambda d: d["page"].update(nextOffset=None)), "says there are more"),
        ("a page that hides the next one", on(0, lambda d: d["completeness"].update(truncated=False)), "says nothing follows"),
        ("an early end that says so", on(2, lambda d: (d["page"].update(nextOffset=None), d["completeness"].update(truncated=False))),
         "2 references"),
        ("a caller twice", on(2, lambda d: (d["callers"].append(ROWS[0]), d.update(semanticBases=[BASE], provenance=[proof("of one", 0)]))),
         "one row twice"),
        ("a reference twice", on(4, lambda d: d["references"]["items"].append(REFERENCES[0])), "one reference twice"),
        ("an unknown binding", on(2, lambda d: d["callers"][0].update(bindingMatch="settled")), "a page counts"),
        ("another symbol's", on(0, lambda d: d.update(symbolId="t")), "answered for t"),
        ("fewer bound calls counted", count(boundSites=1), "counts 1 bound"),
        ("fewer unproven calls counted", count(unprovenSites=0), "unproven"),
        ("more than it leaves out", count(unprovenSites=3), "unproven"),
        ("causes that don't add up", count(gapDocuments=3), "documents with gaps"),
        ("a better status than its counts", count(status="textual"), "make it partial"),
        ("`complete` against its counts", count(status="complete"), "make it partial"),
        ("a worse one", count(causes=[{"cause": "literal", "count": 2}]), "make it textual"),
        ("an include it doesn't count", count(unverifiedIncludes=0), "unverified includes"),
        ("an include it doesn't name", count(gaps=[]), "unverified includes"),
        ("a cause nobody knows", count(causes=[{"cause": "tired", "count": 2}]), "documents with gaps"),
    ],
    "wrong pin": [
        ("another index", lambda o, a: a.update(evidenceBasis={"indexRevision": 2}), "not from the checked"),
        ("one that is catching up", lambda o, a: a.update(catchingUp=True), "not from the checked"),
        ("other bytes", lambda o, a: a["data"]["documents"][0].update(contentHash="0"), "other bytes"),
        ("a file that isn't there", lambda o, a: a["data"]["documents"][0].update(document={"path": "b.rs"}), "doesn't have"),
        ("another run", lambda o, a: a["data"]["semanticBases"][0].update(revisionId="old"), "checked run"),
        ("another producer", lambda o, a: a["data"]["semanticBases"][0].update(producerId="x"), "checked run"),
        ("evidence carried over", lambda o, a: a["data"]["semanticDocuments"].append({"path": "a.rs"}), "older basis"),
        ("a range that isn't the callee's", on(0, lambda d: d["callers"][0]["calleeRange"].update(end=12)), "isn't at its range"),
    ],
}


def unproven(field, value):
    """The first page's first row, which claims a proof, with one part of it changed."""
    return on(0, lambda d: d["callers"][0].update({field: value}))


WRONG["missing evidence"] = [
    ("no basis", on(0, lambda d: d.update(semanticBases=[])), "without its evidence"),
    ("no proof", on(0, lambda d: d.update(provenance=[])), "without its evidence"),
    ("no binding", unproven("binding", None), "without a binding"),
    ("a basis that isn't there", unproven("semanticBasisRef", 1), "without its evidence"),
    ("no reference to a basis", unproven("semanticBasisRef", None), "without its evidence"),
    ("a proof of another basis", on(0, lambda d: d["provenance"][0].update(basisRef=1)), "without its evidence"),
    ("another producer's proof", on(0, lambda d: d["provenance"][0].update(producerId="trellis.native.syntax")), "isn't the checked run's"),
    ("an older proof", on(0, lambda d: d["provenance"][0].update(freshness="stale")), "isn't the checked run's"),
    ("a proof of other bytes", on(0, lambda d: d["provenance"][0].update(contentHash="0")), "isn't the checked run's"),
    ("a stale row", unproven("freshness", "possiblyStale"), "older evidence"),
    ("a row of an older index", unproven("projection", {}), "older evidence"),
    ("another call's binding", on(0, lambda d: d["callers"][0]["binding"].update(callId="two")), "other or older"),
    ("another target", unproven("targetId", "t"), "for another function"),
    ("another target in the binding", on(0, lambda d: d["callers"][0]["binding"]["declaredTarget"].update(syntaxId="t")), "for another function"),
    ("a reference without its proof", on(2, lambda d: d["references"].update(provenance=[])), "without its evidence"),
    ("a reference from an older run", on(4, lambda d: d["references"]["provenance"][0].update(basis={**PRODUCER, "revisionId": "old"})), "isn't the checked run's"),
    ("a reference to another function", on(4, lambda d: d["references"]["items"][0].update(targetSyntaxId="t")), "another function"),
]

# As in test_compare.py: each step that folds several values into one.
FOLDS = {
    "pages, as the last one's summary": [
        ("a gap that only the first page has", on(0, lambda d: d["completeness"].update(gapDocuments=3)), "two pages of one answer"),
        ("a cause", on(0, lambda d: d["completeness"].update(causes=[{"cause": "literal", "count": 2}])), "two pages of one answer"),
        ("a candidate", on(2, lambda d: d["completeness"].update(gapCandidates=[])), "two pages of one answer"),
        ("a limit", on(2, lambda d: d["completeness"].update(limits=[])), "two pages of one answer"),
        ("the references' total", on(0, lambda d: d["references"].update(total=3)), "two pages of one answer")],
    "causes, as a count for each": [
        ("one cause twice", count(causes=[{"cause": "name", "count": 1}, {"cause": "unverifiedInclude", "count": 1}, {"cause": "name", "count": 1}]),
         "documents with gaps")],
    "bases of one page": [
        ("a checked one and an older one", on(0, lambda d: d["semanticBases"].append({**BASE, "ref": 1, "revisionId": "old"})), "checked run"),
        ("two with one number", on(0, lambda d: d["semanticBases"].append(BASE)), "without its evidence"),
        ("two proofs with one ID", on(0, lambda d: d["provenance"].append(d["provenance"][0])), "without its evidence"),
        ("one row with its evidence and one without", on(0, lambda d: d["provenance"].pop()), "without its evidence")],
}


class Pages(unittest.TestCase):
    def test_both_forms_agree(self):
        answer = asker().standalone("s")
        self.assertEqual([r["place"] for r in answer["rows"]], [Place("a.rs", 12, 13), Place("a.rs", 17, 18), Place("a.rs", 22, 23)])
        self.assertEqual(answer["references"], [Place("a.rs", 9, 10), Place("a.rs", 12, 13)])
        self.assertEqual(answer["candidates"], [("a.rs", 1, "name", "macro")])
        self.assertEqual(asker().explore("s"), answer)

    def test_each_way_shows(self):
        for way, cases in {**WRONG, **FOLDS}.items():
            for what, change, message in cases:
                with self.subTest(way=way, what=what), self.assertRaisesRegex(Broken, message):
                    asker(change).standalone("s")

    def test_a_status_must_follow_from_the_counts(self):
        none = dict(gapDocuments=0, causes=[], unverifiedIncludes=0, gaps=[])
        for status, change in (("partial", {}), ("textual", dict(causes=[{"cause": "literal", "count": 2}])), ("textual", none)):
            self.assertEqual(asker(count(status=status, **change)).standalone("s")["status"], status)
        with self.assertRaisesRegex(Broken, "make it textual"):
            asker(count(status="complete", **none)).standalone("s")

    def test_two_forms_that_differ(self):
        change = lambda _, answer: [s["meta"]["native"]["incoming"]["completeness"].update(limits=[]) for s in answer["data"]["sections"]]
        self.assertNotEqual(asker(change).explore("s"), asker().standalone("s"))

    def test_a_section_that_hides_the_calls_that_follow(self):
        change = on(0, lambda d: d["sections"][0]["meta"]["native"]["incoming"]["completeness"].update(truncated=False))
        with self.assertRaisesRegex(Broken, "calls after"):
            asker(change).explore("s")

    def test_a_row_type_nobody_knows(self):
        with self.assertRaisesRegex(Broken, "unknown type"):
            asker(on(0, lambda d: d["sections"][0]["rows"][0].update(type="producer_call"))).explore("s")

    def test_each_field_can_break_it(self):
        """Every field the reader reads, on every page: a wrong value fails it or changes the answer."""
        def leaves(value, path=()):
            if isinstance(value, (dict, list)) and value:
                for key in value if isinstance(value, dict) else range(len(value)):
                    yield from leaves(value[key], (*path, key))
            else:
                yield path

        def put(value, path):
            for key in path[:-1]:
                value = value[key]
            old = value[path[-1]]
            value[path[-1]] = {bool: lambda: not old, int: lambda: old + 1, str: lambda: old + "x", list: lambda: [{"path": "x"}],
                               type(None): lambda: 1}[type(old)]()

        reads = {"standalone": ("trellis_incoming_calls", [0, 2, 4]), "explore": ("trellis_explore", [0, 2, 4]),
                 "declaration": ("trellis_find_symbols", [0])}
        case = {"name": "a", "ask": "a.rs::a"}
        ignored = set()
        for method, (tool, offsets) in reads.items():
            argument = case if method == "declaration" else "s"
            good = getattr(asker(), method)(argument)
            for offset in offsets:
                for path in leaves(Fake().call(tool, limit=2, offset=offset)):
                    def change(here, answer):
                        if here == offset:
                            put(answer, path)
                    try:
                        same = getattr(asker(change), method)(argument) == good
                    except (Broken, LookupError, TypeError, ValueError):
                        same = False
                    if same:
                        ignored.add((offset, "completeness" in path, path[-1] if isinstance(path[-1], str) else path[-2]))
        # An earlier page counts the whole relation or itself; the last page's counts are the ones checked.
        # Evidence that no row names proves nothing.
        self.assertEqual({field for offset, _, field in ignored if offset == 4}, {"provenance", "basisRef"})
        self.assertEqual({field for _, summary, field in ignored if not summary}, {"provenance", "referenceProvenance", "basisRef"})


class Declarations(unittest.TestCase):
    case = {"name": "a", "ask": "a.rs::a"}

    def test_it_is_the_one_in_the_sources(self):
        self.assertEqual(asker().declaration(self.case), ("s", Place("a.rs", 3, 4)))

    def test_another_one(self):
        for change in (dict(nameRange={"start": 9, "end": 10}), dict(stableLookupKey="a.rs::b")):
            with self.subTest(change), self.assertRaisesRegex(Broken, "0 functions"):
                asker(on(0, lambda d: d["symbols"][0].update(change))).declaration(self.case)

    def test_two(self):
        with self.assertRaisesRegex(Broken, "2 functions"):
            asker(on(0, lambda d: d["symbols"].append(d["symbols"][0]))).declaration(self.case)

    def test_the_answer_s_own_document(self):
        def change(offset, answer):
            answer["data"]["documents"].append({"document": {"path": "b.rs"}, "contentHash": hashlib.sha256(b"").hexdigest()})
            answer["data"]["symbols"][0]["doc"] = 1
        reader = asker(change)
        reader.sources["b.rs"] = b""
        with self.assertRaisesRegex(Broken, "0 functions"):
            reader.declaration(self.case)


class Sessions(unittest.TestCase):
    """A session ends its process however it goes, and never waits without a bound."""

    def session(self, script, patience=20):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        return check.Mcp([sys.executable, "-I", "-c", script], {}, folder.name, Path(folder.name) / "log", patience)

    SERVE = ("import json,sys\nfor line in sys.stdin:\n m=json.loads(line)\n"
             " if 'id' in m: print(json.dumps({'id':m['id'],'result':{'structuredContent':REPLY}}),flush=True)")

    def test_an_answer_and_a_failure(self):
        session = self.session(self.SERVE.replace("REPLY", "{'data':1}"))
        with self.assertRaisesRegex(ValueError, "inside"), session:
            self.assertEqual(session.call("t"), {"data": 1})
            raise ValueError("inside")
        self.assertIsNotNone(session.process.returncode)

    def test_a_process_that_ends(self):
        session = self.session("")
        with self.assertRaisesRegex(Broken, "session ended"), session:
            pass
        self.assertIsNotNone(session.process.returncode)

    def test_half_a_line(self):
        session = self.session("import sys,time\nprint('{', end='', flush=True)\nsys.stdin.read()", patience=1)
        with self.assertRaisesRegex(Broken, "no answer"), session:
            pass
        self.assertIsNotNone(session.process.returncode)

    def test_an_error_that_stays(self):
        session = self.session(self.SERVE.replace("REPLY", "{'error':{'code':'busy','retryable':True}}"), patience=1)
        with self.assertRaisesRegex(Broken, "busy|no answer"), session:
            session.call("t")

    def test_a_command_that_hangs(self):
        with tempfile.TemporaryDirectory() as folder, self.assertRaisesRegex(Broken, "more than"):
            check.run([sys.executable, "-c", "import time; time.sleep(60)"], {}, folder, Path(folder) / "log", timeout=0.2)


class Runs(unittest.TestCase):
    """The answers must come from the driver's run on the sources that were compiled."""

    def run_with(self, last=(), record=(), head="r"):
        last = {"origin": "auto", "finishedAt": 1, "runId": "7", **dict(last)}
        record = {"outcome": "imported", "resident": "resident: full (x)", "sourceRevision": "r", **dict(record)}
        status = {"head": {"sourceRevision": head}, "producers": [{"name": "other"}, {"name": "rust-analyzer", "lastRun": last}]}
        whole, check.run = check.run, lambda argv, *_: check.json.dumps({"run": record} if "--run" in argv else status)
        try:
            return check.resident_run({"trellis": "t"}, {}, Path("w"), Path("w"))
        finally:
            check.run = whole

    def test_the_run(self):
        self.assertEqual(self.run_with(), {"runId": "7", "sourceRevision": "r"})
        for other in (dict(last={"origin": "manual"}), dict(last={"finishedAt": None}), dict(head="s")):
            self.assertIsNone(self.run_with(**other))
        for wrong in ({"outcome": "failed"}, {"resident": None}, {"resident": "fallback"}):
            with self.assertRaisesRegex(Broken, "the driver's run"):
                self.run_with(record=wrong)


class Workspaces(unittest.TestCase):
    def test_two_files_with_one_name(self):
        with tempfile.TemporaryDirectory() as folder:
            files = [Path(folder) / part / "gen.rs" for part in ("one", "two")]
            for file in files:
                file.parent.mkdir()
                file.write_text("same")
            check.subprocess.run(["git", "init", "-q", folder], check=True)
            ledgers = [{"file": {0: {"path": str(file)}}} for file in files]
            self.assertEqual(len(check.read_sources(ledgers, Path(folder), lambda p: p[-10:])), 2)
            with self.assertRaisesRegex(Broken, "two files are named"):
                check.read_sources(ledgers, Path(folder), lambda path: "OUT_DIR/gen.rs")

    def test_a_change_under_the_answers(self):
        before = {"index": BASIS, "producer run": {"runId": "7"}, "sources": {"a.rs": TEXT, "b.rs": b""}}
        check.unchanged(before, copy.deepcopy(before))
        for what, now in (("index", {}), ("producer run", None), ("sources", {"a.rs": TEXT}), ("sources", {"a.rs": b"", "b.rs": b""})):
            with self.subTest(what), self.assertRaisesRegex(Broken, what):
                check.unchanged(before, {**before, what: now})

    def test_a_workspace_that_fails_for_another_reason(self):
        tools = {"env": {}}
        real, done = check.subprocess.run, check.subprocess.CompletedProcess
        for code, said in ((0, ""), (101, "error: no `Cargo.toml`"), (101, "for dependency `other`")):
            check.subprocess.run = lambda *_, **__: done([], code, "", said)
            try:
                with self.subTest(said), self.assertRaisesRegex(Broken, "for want of absent"):
                    check.repair({"workspace": "outer", "lacks": "absent"}, tools, Path("w"), Path("w"))
            finally:
                check.subprocess.run = real


if __name__ == "__main__":
    unittest.main()
