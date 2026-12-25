"""Reading an answer: every page, at one pin, from the bytes that were compiled and the run that was
checked. `WRONG` is every way a page can be wrong, each applied to pages where nothing is."""

import collections
import copy
import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile
import time
import types
import unittest
import unittest.mock

import check
import compare
from compare import Broken, Place

TEXT = b"fn a() { x::f(); f(); f(); m!(a) }\n" b'#[derive(D)]\n#[h("]", x = [1])] // c\npub struct T { }\n' b"fn b() { m!(); }\n"
END = TEXT.index(b"\n")
BASIS = {"indexGeneration": "g", "indexRevision": 1}
PRODUCER = {"producerId": "ra", "revisionId": "r"}
KEY = {"language": "rust", "path": "a.rs", "sourceSetId": "o"}
DOCUMENT = {"document": KEY, "contentHash": hashlib.sha256(TEXT).hexdigest()}
IMPORTED = {**PRODUCER, "artifactHash": "the driver's"}
BASE = {"ref": 0, **IMPORTED}


def proof(name, ref):
    return {"id": name, "basisRef": ref, **PRODUCER, "freshness": "fresh", "document": KEY, "contentHash": DOCUMENT["contentHash"],
            "evidenceKind": "semanticReference"}


def row(call, start, end, tag="boundHere"):
    """A caller row, whole. One without a target has no evidence here, as a syntax-only row has none."""
    here, callee, span = tag != "noTarget", {"start": start, "end": end}, {"start": start, "end": end + 2}
    says = ("resolved", "semantic", "fresh", 0, "s", "none") if here else ("unresolved", "syntax", None, None, None, "missingEvidence")
    return {"callId": call, "doc": 0, "calleeRange": callee, "calleeText": TEXT[start:end].decode(), "range": span, "lines": {"start": 1, "end": 1},
            "callerDisplayKey": "a.rs#a", "callerRole": "production", "ownerSyntaxId": "s", "matchedBy": "name", "list": {"status": "partial"},
            "bindingMatch": tag, "freshness": "fresh", "projection": None, "staleBecause": [],
            **dict(zip(("disposition", "evidenceTier", "historicalFreshness", "semanticBasisRef", "targetId", "boundaryReason"), says)),
            "binding": {
                "callId": call, "provenanceId": f"of {call}", "resolution": "resolved", "dispatch": "direct", "candidates": [],
                "possibleDispatch": [], "possibleDispatchComplete": False, "staleTarget": False,
                "declaredTarget": {"kind": "internal", "syntaxId": "s", "revisionId": "r", "document": KEY},
                "join": {"status": "exact", "candidateIds": [call], "diagnostic": None, "anchor": {
                    "kind": "callee", "range": callee, "document": KEY, "contentHash": DOCUMENT["contentHash"], "revisionId": "r"}}} if here else None}


ROWS = [row("one", 9, 13), row("two", 17, 18), row("three", 22, 23, "noTarget")]
REFERENCES = [{"document": KEY, "range": {"start": s, "end": s + 1}, "provenanceId": "p", "targetSyntaxId": "s"} for s in (9, 12)]


# A call that only rust-analyzer found, inside a macro (#1690).
MADE = {"document": KEY, "revisionId": "r", "range": {"start": 30, "end": 31}, "lines": {"start": 1, "end": 1}, "calleeText": "a", "use": "call", "inMacro": True,
        "ownerSyntaxId": "s", "targetSyntaxId": "s", "targetDocument": KEY, "callerLookupKey": "a.rs::a", "callerRole": "production",
        "evidenceTier": "producer", "freshness": "fresh", "origin": "trellisRun", "projection": None, "provenanceId": "p",
        "expansion": {"origin": "source", "trigger": {"kind": "macroInvocation", "range": {"start": 27, "end": 32}}}}
# One that the source doesn't write: it is in no macro call's arguments.
GENERATED = {field: value for field, value in MADE.items() if field != "inMacro"}


def expanded(text):
    """What the compiler says expanded in `text`. It never names a `cfg`."""
    ways = {rb"m!\(\w*\)": "m!", rb"#\[derive\(D\)\]": "derive", rb"(?<=derive\()D": "D", rb"#\[h\(.*\)\]": "h"}
    return {Place("a.rs", *m.span()): {macro} for way, macro in ways.items() for m in re.finditer(way, text)}



def scope(symbol, name, start, end, kind="function"):
    """A declaration, as a search gives it."""
    return {"symbolId": symbol, "displayKey": f"a.rs#{name}", "kind": kind, "role": "production", "doc": 0, "stableLookupKey": f"a.rs::{name}", "range": {"start": start, "end": end}}


class Fake:
    """Serves ROWS and REFERENCES, `limit` at a time, as both tools; `change` edits an answer.

    It writes only what the reader reads, so `test_each_field_can_break_it` covers all of that.
    """

    def __init__(self, change=lambda offset, answer: None, made=()):
        self.made = list(made)
        self.change, self.scopes, self.most = change, [scope("s", "a", 0, END), {**scope("d", "x", 9, 20), "kind": "variable"}], 50

    def call(self, tool, limit=0, offset=0, query="", **_):
        if tool == "trellis_find_symbols" and query.startswith("sid:v1:"):
            hits = [s for s in self.scopes if ("sid:v1:" + s["symbolId"]).startswith(query)]
            return {"evidenceBasis": BASIS, "catchingUp": False, "truncated": len(hits) > self.most,
                    "data": {"documents": [DOCUMENT], "symbols": hits[:self.most]}}
        if tool == "trellis_find_symbols":
            answer = {"evidenceBasis": BASIS, "catchingUp": False, "data": {"documents": [DOCUMENT], "symbols": [
                {"symbolId": "s", "stableLookupKey": "a.rs::a", "doc": 0, "nameRange": {"start": 3, "end": 4}}]}}
            answer = json.loads(json.dumps(answer))  # no part is shared
            self.change(0, answer)
            return answer
        stream = [("incoming_call", r) for r in ROWS] + [("producerCalls", r) for r in self.made] + [("references", r) for r in REFERENCES]
        page = stream[offset:offset + limit]
        after = offset + limit if offset + limit < len(stream) else None
        calls, made, items = ([r for t, r in page if t == kind] for kind in ("incoming_call", "producerCalls", "references"))
        tags = collections.Counter(r["bindingMatch"] for r in calls)
        more = after is not None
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
        cited = [{**proof("p", None), "basis": IMPORTED}] if items or made else []
        if tool == "trellis_explore":
            answer = {"basis": BASIS, "catchingUp": False, "data": {"sections": [{
                "rows": [{"type": t, "row": r} for t, r in page],
                "page": {"offset": offset, "nextOffset": after, "total": len(stream)},
                "meta": {"referenceProvenance": cited, "native": {**shared, "root": {"symbolId": "s"}, "incoming": counts}}}]}}
        else:
            answer = {"evidenceBasis": BASIS, "catchingUp": False, "data": {
                "symbolId": "s", **shared, "callers": calls + made,
                "producerCalls": {"total": len(self.made), "omitted": len(self.made) - len(made), "provenance": cited if made else []}, "references": {"items": items, "total": len(REFERENCES), "provenance": cited},
                "page": {"offset": offset, "nextOffset": after}, **counts}}
        answer = json.loads(json.dumps(answer))  # no part is shared
        self.change(offset, answer)
        return answer


def asker(change=lambda offset, answer: None, made=(), by_hand=("by hand",)):
    fake = Fake(change, made)
    reader = check.Asker(fake, fake, BASIS, {"a.rs": TEXT}, PRODUCER, set(by_hand), expanded(TEXT))
    reader.asked["s"] = "a.rs"
    return reader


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
        ("a reference cut", on(4, lambda d: d["references"].update(items=[])), "its pages hold 0 and 1"),
        ("a jump over a row", on(0, lambda d: d["page"].update(nextOffset=3)), "a page of 2 rows"),
        ("a step back", on(2, lambda d: d["page"].update(nextOffset=3)), "a page of 2 rows"),
        ("no progress", on(0, lambda d: d["page"].update(nextOffset=0)), "a page of 2 rows"),
        ("another page than was asked for", on(2, lambda d: d["page"].update(offset=0)), "asked for 2"),
        ("an early end", on(2, lambda d: d["page"].update(nextOffset=None)), "says there are more"),
        ("a page that hides the next one", on(0, lambda d: d["completeness"].update(truncated=False)), "says nothing follows"),
        ("an early end that says so", on(2, lambda d: (d["page"].update(nextOffset=None), d["completeness"].update(truncated=False))),
         "its pages hold 0 and 1"),
        ("a caller twice", on(2, lambda d: (d["callers"].append(ROWS[0]), d.update(semanticBases=[BASE], provenance=[proof("of one", 0)]))),
         "one row twice"),
        ("a reference twice", on(4, lambda d: d["references"]["items"].append(REFERENCES[0])), "one reference twice"),
        ("an unknown binding", on(2, lambda d: d["callers"][0].update(bindingMatch="settled")), "doesn't agree"),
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
        ("the batch of the run by hand", lambda o, a: a["data"]["semanticBases"][0].update(artifactHash="by hand"), "run by hand"),
        ("a reference from that batch", on(4, lambda d: d["references"]["provenance"][0]["basis"].update(artifactHash="by hand")), "run by hand"),
        ("two batches", on(4, lambda d: d["references"]["provenance"][0]["basis"].update(artifactHash="x")), "two artifacts"),
        ("evidence carried over", lambda o, a: a["data"]["semanticDocuments"].append({"path": "a.rs"}), "older basis"),
        ("a range that isn't the callee's", on(0, lambda d: d["callers"][0]["calleeRange"].update(end=12)), "doesn't agree"),
    ],
}


def first(change):
    """Changes the first row, which claims a proof, in either form of the answer."""
    def both(offset, answer):
        if offset == 0 and "callers" in answer["data"]:
            change(answer["data"]["callers"][0])
        elif offset == 0 and "sections" in answer["data"]:
            change(answer["data"]["sections"][0]["rows"][0]["row"])
    return both


def put(path, value):
    """One field of that row."""
    def change(row):
        *way, last = path.split(".")
        for key in way:
            row = row[key]
        row[last] = value
    return first(change)


NEXT = ROWS[1]
ANCHOR = NEXT["binding"]["join"]["anchor"]
# Every field of a proven row and of its binding: [(what is wrong, the change, the message)].
# Each control runs on both forms. The README has the same fields, with what each is held to.
FIELDS = {
    "bindingMatch": [("proof called a hint", put("bindingMatch", "pointsHere"), "doesn't agree"), ("a name nobody knows", put("bindingMatch", "settled"), "doesn't agree")],
    "boundaryReason": [(r, put("boundaryReason", r), "doesn't agree") for r in ("dispatch", "external", "stale", "missingEvidence")],
    "disposition": [("another than the binding's", put("disposition", "ambiguous"), "doesn't agree")],
    "evidenceTier": [("syntax", put("evidenceTier", "syntax"), "doesn't agree")],
    "freshness": [("a stale row", put("freshness", "possiblyStale"), "doesn't agree")],
    "historicalFreshness": [("stale when it was read", put("historicalFreshness", "stale"), "doesn't agree")],
    "staleBecause": [("a reason", put("staleBecause", ["edited"]), "doesn't agree")],
    "projection": [("an older index", put("projection", {}), "doesn't agree")],
    "matchedBy": [("another way", put("matchedBy", "binding"), "doesn't agree")],
    "targetId": [("another function", put("targetId", "t"), "doesn't agree"), ("none", put("targetId", None), "doesn't agree")],
    "semanticBasisRef": [("one that isn't there", put("semanticBasisRef", 1), "without its evidence"), ("none", put("semanticBasisRef", None), "without its evidence")],
    "doc": [("a document that isn't there", put("doc", 1), "IndexError")],
    "callId": [("the next call's", put("callId", "two"), "doesn't agree")],
    "calleeRange": [("the next call's", first(lambda r: r.update(calleeRange=NEXT["calleeRange"], calleeText="f")), "isn't the extent"),
                    ("the next call's, with its extent", first(lambda r: r.update({k: NEXT[k] for k in ("calleeRange", "calleeText", "range")})), "doesn't agree"),
                    ("a shorter one", put("calleeRange", {"start": 9, "end": 12}), "doesn't agree")],
    "calleeText": [("another name", put("calleeText", "x::g"), "isn't at its range")],
    "inMacro": [("a call outside any macro", put("inMacro", True), "doesn't agree"), *(("not a mark", put("inMacro", odd), "doesn't agree") for odd in (False, "absent"))],
    "inClosure": [("a call of a named function", put("inClosure", True), "doesn't agree"), *(("not a mark", put("inClosure", odd), "doesn't agree") for odd in (False, "absent"))],
    "range": [("the next call's", put("range", NEXT["range"]), "isn't the extent"), ("both calls", put("range", {"start": 9, "end": 20}), "isn't the extent")],
    "lines": [("another line", put("lines", {"start": 1, "end": 2}), "doesn't agree"), ("a line before it", put("lines", {"start": 0, "end": 1}), "doesn't agree")],
    "callerDisplayKey": [("another caller", put("callerDisplayKey", "a.rs#b"), "the caller")],
    "ownerSyntaxId": [("another caller", put("ownerSyntaxId", "t"), "the caller"), ("one that can't run code", put("ownerSyntaxId", "d"), "the caller")],
    "callerRole": [("a test", put("callerRole", "test"), "the caller")],
    "binding": [("none", put("binding", None), "doesn't agree"), ("the next call's", put("binding", NEXT["binding"]), "doesn't agree"),
                ("a field nobody knows", put("binding.build", "test"), "other fields")],
    "binding.callId": [("the next call's", put("binding.callId", "two"), "doesn't agree"), ("none", put("binding.callId", None), "doesn't agree")],
    "binding.provenanceId": [("one that isn't there", put("binding.provenanceId", "x"), "without its evidence")],
    "binding.resolution": [(r, put("binding.resolution", r), "doesn't agree") for r in ("external", "ambiguous", "unresolved")],
    "binding.dispatch": [(d, put("binding.dispatch", d), "doesn't agree") for d in ("dynamic", "unknown")] + [
        ("a dispatch that the reason admits", first(lambda r: (r.update(boundaryReason="dispatch"), r["binding"].update(dispatch="dynamic"))), "doesn't agree")],
    "binding.declaredTarget": [("none", put("binding.declaredTarget", None), "doesn't agree")],
    "binding.declaredTarget.kind": [("external", put("binding.declaredTarget.kind", "external"), "doesn't agree")],
    "binding.declaredTarget.syntaxId": [("another function", put("binding.declaredTarget.syntaxId", "t"), "doesn't agree")],
    "binding.declaredTarget.document": [("another file", put("binding.declaredTarget.document", {**KEY, "path": "b.rs"}), "doesn't agree"),
        ("another source set", put("binding.declaredTarget.document", {**KEY, "sourceSetId": "p"}), "doesn't agree"),
        ("another language", put("binding.declaredTarget.document", {**KEY, "language": "c"}), "doesn't agree")],
    "binding.declaredTarget.revisionId": [("an older run", put("binding.declaredTarget.revisionId", "old"), "doesn't agree")],
    "binding.candidates": [("a second target", put("binding.candidates", [{"kind": "internal", "syntaxId": "t"}]), "doesn't agree")],
    "binding.possibleDispatch": [("another function it could run", put("binding.possibleDispatch", [{"kind": "internal", "syntaxId": "t"}]), "doesn't agree")],
    "binding.possibleDispatchComplete": [("a claim no producer makes", put("binding.possibleDispatchComplete", True), "doesn't agree")],
    "binding.staleTarget": [("a stale one", put("binding.staleTarget", True), "doesn't agree"), ("not known", put("binding.staleTarget", None), "doesn't agree")],
    "binding.join.status": [(s, put("binding.join.status", s), "doesn't agree") for s in ("ambiguous", "unmatched")],
    "binding.join.candidateIds": [("the next call", put("binding.join.candidateIds", ["two"]), "doesn't agree"), ("two calls", put("binding.join.candidateIds", ["one", "two"]), "doesn't agree"),
                                  ("none", put("binding.join.candidateIds", []), "doesn't agree")],
    "binding.join.diagnostic": [("a failure", put("binding.join.diagnostic", "unmatched"), "doesn't agree")],
    "binding.join.anchor.range": [("the next call's", put("binding.join.anchor.range", ANCHOR["range"]), "doesn't agree"),
                                  ("one that starts later", put("binding.join.anchor.range.start", 10), "doesn't agree"),
                                  ("the whole call's, as its name", put("binding.join.anchor.range", {"start": 9, "end": 15}), "doesn't agree"),
                                  ("the next call's whole extent", put("binding.join.anchor", {**ANCHOR, "kind": "invocation", "range": NEXT["range"]}), "doesn't agree")],
    "binding.join.anchor.kind": [("the other kind", put("binding.join.anchor.kind", "invocation"), "doesn't agree"), ("no call's", put("binding.join.anchor.kind", "reference"), "doesn't agree")],
    "binding.join.anchor.document": [("another file", put("binding.join.anchor.document", {**KEY, "path": "b.rs"}), "doesn't agree"),
        ("another source set", put("binding.join.anchor.document", {**KEY, "sourceSetId": "p"}), "doesn't agree"),
        ("another language", put("binding.join.anchor.document", {**KEY, "language": "c"}), "doesn't agree")],
    "binding.join.anchor.contentHash": [("other bytes", put("binding.join.anchor.contentHash", "0"), "doesn't agree")],
    "binding.join.anchor.revisionId": [("an older run", put("binding.join.anchor.revisionId", "old"), "doesn't agree")],
}


WRONG["missing evidence"] = [
    ("no basis", on(0, lambda d: d.update(semanticBases=[])), "without its evidence"),
    ("no proof", on(0, lambda d: d.update(provenance=[])), "without its evidence"),
    ("a proof of another basis", on(0, lambda d: d["provenance"][0].update(basisRef=1)), "without its evidence"),
    ("another producer's proof", on(0, lambda d: d["provenance"][0].update(producerId="trellis.native.syntax")), "isn't the checked run's"),
    ("an older proof", on(0, lambda d: d["provenance"][0].update(freshness="stale")), "isn't the checked run's"),
    ("a proof of other bytes", on(0, lambda d: d["provenance"][0].update(contentHash="0")), "isn't the checked run's"),
    ("a proof of another kind", on(0, lambda d: d["provenance"][0].update(evidenceKind="measuredSyntax")), "doesn't agree"),
    ("a row without a binding that names a basis", on(2, lambda d: d["callers"][0].update(semanticBasisRef=0)), "doesn't agree"),
    ("a proof in another language", on(0, lambda d: d["provenance"][0].update(document={**KEY, "language": "c"})), "doesn't agree"),
    ("a proof in another source set", on(0, lambda d: d["provenance"][0].update(document={**KEY, "sourceSetId": "p"})), "doesn't agree"),
    ("a reference without its proof", on(2, lambda d: d["references"].update(provenance=[])), "without its evidence"),
    ("a reference from an older run", on(4, lambda d: d["references"]["provenance"][0].update(basis={**IMPORTED, "revisionId": "old"})), "isn't the checked run's"),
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


def made(change):
    """Changes the producer call, in either form of the answer."""
    def both(offset, answer):
        rows = answer["data"].get("callers") or [r["row"] for s in answer["data"].get("sections", []) for r in s["rows"]]
        for row in rows:
            if row.get("use") == "call":
                change(row)
    return both


class Batches(unittest.TestCase):
    """The run by hand has the driver's producer and revision, so only the artifact tells their batches apart."""

    def test_answers_that_stay_on_the_batch_of_the_run_by_hand(self):
        for method in ("standalone", "explore"):
            for made in ((), [MADE]):
                with self.subTest(method, made=len(made)), self.assertRaisesRegex(Broken, "run by hand"):
                    getattr(asker(made=made, by_hand=[IMPORTED["artifactHash"]]), method)("s")
        # A page with only references, or only a producer call, has its evidence elsewhere.
        reader = asker(by_hand=[IMPORTED["artifactHash"]])
        for read in (lambda: reader.references("s", REFERENCES, [{**proof("p", None), "basis": IMPORTED}], {}),
                     lambda: reader.produced_calls("s", [MADE], [{**proof("p", None), "basis": IMPORTED}], {})):
            with self.assertRaisesRegex(Broken, "run by hand"):
                read()

    def test_the_artifact_is_known_once_an_answer_has_evidence(self):
        reader = asker()
        self.assertIsNone(reader.artifact)
        reader.standalone("s")
        self.assertEqual(reader.artifact, IMPORTED["artifactHash"])


class ProducerCalls(unittest.TestCase):
    """#1690: a call that only rust-analyzer found is listed, and proves nothing."""

    def test_it_is_a_row_of_its_own_kind(self):
        good, plain = asker(made=[MADE]).standalone("s"), asker().standalone("s")
        self.assertEqual(asker(made=[MADE]).explore("s"), good)
        [row] = [r for r in good["rows"] if r["binding"] == "producerCall"]
        self.assertEqual((row["place"], row["caller"]["kind"]), (Place("a.rs", 30, 31), "function"))
        self.assertEqual({**good, "rows": [r for r in good["rows"] if r != row]}, plain)

    def test_each_field(self):
        ways = {
            "document": {**KEY, "path": "b.rs"}, "revisionId": "old", "range": {"start": 4, "end": 5}, "lines": {"start": 1, "end": 2},
            "calleeText": "b", "use": "reference", "ownerSyntaxId": "t", "targetSyntaxId": "t", "targetDocument": {**KEY, "path": "b.rs"},
            "callerLookupKey": "a.rs::b", "callerRole": "test", "evidenceTier": "semantic", "freshness": "stale", "origin": "external",
            "projection": {}, "provenanceId": "x", "inMacro": False, "inClosure": True, "expansion": {"trigger": {"range": {"start": 5, "end": 9}}}, "callId": "one"}
        self.assertEqual(ways.keys() - {"callId"}, check.CALL | check.MARKS)
        for field, value in ways.items():
            for form in ("standalone", "explore"):
                with self.subTest(field=field, form=form), self.assertRaises((Broken, LookupError)):
                    getattr(asker(made(lambda row: row.update({field: value})), [MADE]), form)("s")

    def test_a_nearer_caller(self):
        for form in ("standalone", "explore"):
            reader = asker(made=[MADE])
            reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 29, 33, "anonymousFunction")]
            with self.subTest(form), self.assertRaisesRegex(Broken, "nearer to the call"):
                getattr(reader, form)("s")

    def test_a_caller_that_is_a_closure(self):
        """The call has the mark, and the key of the named function around the closure."""
        for scopes, key in (([scope("s", "a", 0, END)], "a.rs::a"), ([], None)):
            closure = {**scope("c", "a.inner", 29, 33, "anonymousFunction"), "stableLookupKey": None}
            row = {**MADE, "ownerSyntaxId": "c", "callerLookupKey": key, "inClosure": True}
            for change, message in ({}, None), ({"callerLookupKey": "a.rs::b"}, "isn't"), ({"inClosure": False}, "doesn't agree"):
                reader, calls = asker(), {}
                reader.mcp.scopes = [*scopes, closure]
                read = lambda: reader.produced_calls("s", [{**row, **change}], [{**proof("p", None), "basis": IMPORTED}], calls)
                with self.subTest(key=key, change=change):
                    if message:
                        self.assertRaisesRegex(Broken, message, read)
                        continue
                    read()
                    self.assertEqual([c["caller"]["kind"] for c in calls.values()], ["anonymousFunction"])

    def test_the_page_around_it(self):
        for what, change, message in (
                ("one missing", on(2, lambda d: d["callers"].pop()), "miscounted"),
                ("before a call of its own", on(2, lambda d: d["callers"].reverse()), "producer calls before"),
                ("without its proof", on(2, lambda d: d["producerCalls"].update(provenance=[])), "without its evidence"),
                ("an older run's", on(2, lambda d: d["producerCalls"]["provenance"][0].update(revisionId="old")), "isn't the checked run's"),
                ("another total", on(0, lambda d: d["producerCalls"].update(total=2, omitted=2)), "two pages of one answer")):
            with self.subTest(what), self.assertRaisesRegex(Broken, message):
                asker(change, [MADE]).standalone("s")
        with self.assertRaisesRegex(Broken, "twice"):
            asker(made=[MADE, MADE]).standalone("s")

    def test_a_call_the_source_does_not_write(self):
        """It is at the whole macro, attribute or derive. An attribute's caller is the item it stands on."""
        def place(text, part=None):
            at = TEXT.index(text)
            return Place("a.rs", at, at + len(text)) if part is None else place(part)

        def row(kind, at, trigger, owner, **change):
            line = TEXT.count(b"\n", 0, at.start) + 1
            return {**GENERATED, "range": {"start": at.start, "end": at.end}, "calleeText": None, "lines": {"start": line, "end": line},
                    "ownerSyntaxId": owner, "callerLookupKey": f"a.rs::{owner}", **change,
                    "expansion": {"origin": "generated", "trigger": {"kind": kind, "range": {"start": trigger.start, "end": trigger.end}}}}

        attribute, name, item, macro, function = (place(t) for t in (b"#[derive(D)]", b"D", b"pub struct T { }", b"m!()", b"fn b() { m!(); }"))
        scopes = [scope("T", "T", item.start, item.end, "type"), scope("b", "b", function.start, function.end)]

        def read(made, form):
            reader = asker(made=[made])
            reader.mcp.scopes = [*reader.mcp.scopes, *scopes]
            [found] = [r for r in getattr(reader, form)("s")["rows"] if r["binding"] == "producerCall"]
            return found

        for form in ("standalone", "explore"):
            derived, called = read(row("derive", attribute, name, "T"), form), read(row("macroInvocation", macro, macro, "b"), form)
            self.assertEqual((derived["place"], derived["made"], derived["caller"]["plain"]), (attribute, {"at": name, "for": item}, True))
            self.assertEqual((called["place"], called["made"], called["caller"]["plain"]), (macro, {"at": macro, "for": None}, True))
            other = place(b'#[h("]", x = [1])]')
            self.assertEqual(read(row("attribute", other, other, "T"), form)["made"], {"at": other, "for": None})
            plain = Place("a.rs", 12, 13)
            wide = Place("a.rs", macro.start - 1, macro.end)
            for what, wrong in {
                    "a text": row("derive", attribute, name, "T", calleeText="#[derive(D)]"),
                    "another item's": row("derive", attribute, name, "b"),
                    "the file's": row("derive", attribute, name, "s"),
                    "at the name in the derive": row("derive", name, name, "T"),
                    "not around what expanded": row("derive", attribute, macro, "T"),
                    "at another attribute of the item": row("derive", other, name, "T"),
                    "a derive as an attribute": row("attribute", attribute, attribute, "T"),
                    "an attribute as a derive": row("derive", other, other, "T"),
                    "a plain call": row("macroInvocation", plain, plain, "s"),
                    "a plain call, as a name in the macro": {**row("macroInvocation", plain, plain, "s", calleeText="f"), "expansion": {
                        "origin": "source", "trigger": {"kind": "macroInvocation", "range": {"start": 9, "end": 15}}}},
                    "wider than the macro": row("macroInvocation", wide, macro, "b"),
                    "a kind": row("include", macro, macro, "b"),
                    "an origin": {**(r := row("macroInvocation", macro, macro, "b")), "expansion": {**r["expansion"], "origin": "x"}},
                    "a name the source writes, without a text": {**r, "inMacro": True, "expansion": {**r["expansion"], "origin": "source"}}}.items():
                with self.subTest(what, form=form), self.assertRaises((Broken, LookupError, TypeError)):
                    read(wrong, form)

    def test_a_cfg_is_no_derive(self):
        """The compiler has no expansion for it, though it is an attribute of the same item."""
        at = TEXT.index(b"#[h(")
        text = TEXT.replace(b'#[h("]", x = [1])]', b"#[cfg(all())]     ")
        row = {**GENERATED, "range": {"start": at, "end": at + 13}, "calleeText": None, "lines": {"start": 3, "end": 3},
               "expansion": {"origin": "generated", "trigger": {"kind": "derive", "range": {"start": at + 2, "end": at + 5}}}}
        for kind in ("derive", "attribute"):
            row["expansion"]["trigger"]["kind"] = kind
            for trigger in ({"start": at + 2, "end": at + 5}, row["range"]):
                row["expansion"]["trigger"]["range"] = trigger
                reader = asker()
                reader.sources, reader.expansions = {"a.rs": text}, expanded(text)
                own = {**proof("p", None), "basis": IMPORTED, "contentHash": hashlib.sha256(text).hexdigest()}
                with self.subTest(kind=kind, trigger=trigger), self.assertRaisesRegex(Broken, "not where the compiler expanded"):
                    reader.produced_calls("s", [row], [own], {})

    def test_each_total_is_of_its_own_rows(self):
        def shift(offset, answer):
            answer["data"]["producerCalls"]["total"] += 1
            answer["data"]["producerCalls"]["omitted"] += 1
            answer["data"]["references"]["total"] -= 1
        with self.assertRaisesRegex(Broken, "its pages hold 1 and 2"):
            asker(lambda offset, answer: "producerCalls" in answer["data"] and shift(offset, answer), [MADE]).standalone("s")

    def test_a_marked_candidate_has_its_call(self):
        mark = lambda line: lambda _, answer: [g.update(producerCall=True, line=line) for g in answer["data"]["completeness"]["gapCandidates"]]
        asker(mark(1), [MADE]).standalone("s")
        for line, rows in ((2, [MADE]), (1, [])):
            with self.assertRaisesRegex(Broken, "marked as a producer call"):
                asker(mark(line), rows).standalone("s")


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

    def test_each_field_of_a_proven_row(self):
        for field, cases in FIELDS.items():
            for what, change, message in cases:
                for form in ("standalone", "explore"):
                    with self.subTest(field=field, what=what, form=form):
                        if message == "IndexError":
                            self.assertRaises(IndexError, getattr(asker(change), form), "s")
                            continue
                        with self.assertRaisesRegex(Broken, message):
                            getattr(asker(change), form)("s")

    def test_a_mark_that_is_missing(self):
        reader = asker()
        for macro, kind, marks in ((False, "function", {}), (True, "function", {"inMacro": True}), (False, "anonymousFunction", {"inClosure": True}),
                                   (True, "anonymousFunction", {"inMacro": True, "inClosure": True})):
            with self.subTest(macro=macro, kind=kind):
                reader.marked("one", marks, macro, {"kind": kind})
                for mark in marks:
                    with self.assertRaisesRegex(Broken, "doesn't agree"):
                        reader.marked("one", {k: v for k, v in marks.items() if k != mark}, macro, {"kind": kind})

    def test_what_is_in_a_macro_call(self):
        """Only its arguments are, to the bracket that closes them; a macro's definition is no call of it."""
        source = b"f(); m!(f(), [f()]); f(); n! { f() } f(); macro_rules! d { () => { f() }; } if a != (f()) { }"
        here = [check.in_macro(source, {"start": m.start(), "end": m.end()}) for m in re.finditer(rb"f\(\)", source)]
        self.assertEqual(here, [False, True, True, False, True, False, False, False])
        for negated in (b"if!(f()) {}", b"return!(f())", b"while!(f()) {}"):
            start = negated.index(b"f()")
            self.assertFalse(check.in_macro(negated, {"start": start, "end": start + 3}), negated)
        self.assertTrue(check.in_macro(b"r#match!(f())", {"start": 9, "end": 12}))
        # One that never closes is in a comment or a string: the check can't tell what is in it.
        for unclosed in (b"// m!(\nfn a() { f(); }", b'let _ = "m!("; f();'):
            start = unclosed.index(b"f()")
            with self.assertRaisesRegex(Broken, "no end of the macro call"):
                check.in_macro(unclosed, {"start": start, "end": start + 3})
        self.assertFalse(check.in_macro(source, {"start": source.index(b"m!"), "end": source.index(b";", 5)}))

    def test_every_field_has_a_control(self):
        """The fields of the wire, of the check, of the controls and of the README are the same."""
        def fields(value, path=""):
            for key, inner in value.items():
                yield path + key
                if isinstance(inner, dict) and key in ("binding", "declaredTarget", "join", "anchor"):
                    yield from fields(inner, f"{path}{key}.")
        wire = set(fields(ROWS[0])) | check.MARKS
        self.assertEqual(check.ROW | check.MARKS | check.DISPLAY, {f for f in wire if "." not in f})
        self.assertEqual({f"binding.{f}" for f in check.BINDING}, {f for f in wire if f.count(".") == 1})
        # An object whose parts are all listed is changed as a whole by those.
        self.assertEqual(wire - check.DISPLAY - {"binding.join", "binding.join.anchor"}, set(FIELDS))
        text = Path(check.__file__).with_name("README.md").read_text()
        self.assertEqual(sorted(re.findall(r"^\| `(\S+)` \| ", text.split("## Every field of a caller row")[1].split("\n## ")[0], re.M)), sorted({*FIELDS, *check.DISPLAY}))

    def test_a_caller_that_is_elsewhere(self):
        for scopes in ([scope("s", "a", 0, 12)], [scope("s", "a", 10, END)], [{**scope("s", "a", 0, END), "role": "test"}], [scope("t", "a", 0, END)], []):
            reader = asker()
            reader.mcp.scopes = scopes
            with self.subTest(scopes), self.assertRaisesRegex(Broken, "the caller"):
                reader.standalone("s")

    def test_a_caller_with_a_nearer_one(self):
        """The function around a closure is not the caller of what the closure calls, also when both forms say so."""
        for kind in sorted(compare.CONTAINERS):
            for form in ("standalone", "explore"):
                reader = asker()
                reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 8, 16, kind)]
                with self.subTest(kind=kind, form=form), self.assertRaisesRegex(Broken, "nearer to the call"):
                    getattr(reader, form)("s")
        named = lambda offset, answer: first(lambda r: r.update(ownerSyntaxId="c", callerDisplayKey="a.rs#a.inner", inClosure=True))(offset, answer)
        for form in ("standalone", "explore"):
            reader = asker(named)
            reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 8, 16, "anonymousFunction")]
            rows = {r["call"]: r["caller"] for r in getattr(reader, form)("s")["rows"]}
            self.assertEqual(rows["one"], {"kind": "anonymousFunction", "start": 8, "end": 16, "plain": False})
            self.assertEqual(rows["two"], {"kind": "function", "start": 0, "end": END, "plain": True})

    def test_every_declaration_is_found_when_answers_are_cut(self):
        reader = asker()
        reader.mcp.scopes, reader.mcp.most = [scope(f"{i:032x}"[::-1], f"f{i}", 0, END) for i in range(40)], 3
        self.assertEqual(len(reader.scopes()), 40)

    def test_a_call_that_takes_in_the_one_before_it(self):
        """The whole call as the anchor, widened together with the row: `x::f(); f()` for the second `f()`."""
        def widen(offset, answer):
            data = answer["data"]
            if offset == 0 and ("callers" in data or "sections" in data):
                r = data["callers"][1] if "callers" in data else data["sections"][0]["rows"][1]["row"]
                r["range"]["start"] = 9
                r["binding"]["join"]["anchor"].update(kind="invocation", range=dict(r["range"]))
        for form in ("standalone", "explore"):
            with self.subTest(form), self.assertRaisesRegex(Broken, "isn't the extent"):
                getattr(asker(widen), form)("s")

    def test_a_whole_call_that_starts_before_its_callee(self):
        """`x .f()`, joined by the whole call: its receiver is part of it, and no less and no more. A keyword isn't."""
        def world(text, start):
            old, new = DOCUMENT["contentHash"], hashlib.sha256(text).hexdigest()
            def change(offset, answer):
                def method(r):
                    r.update(calleeRange={"start": 12, "end": 13}, calleeText="f", range={"start": start, "end": 15})
                    r["binding"]["join"]["anchor"].update(kind="invocation", range=dict(r["range"]))
                first(method)(offset, answer)
                fixed = json.loads(json.dumps(answer).replace(old, new))
                answer.clear()
                answer.update(fixed)
            reader = asker(change)
            reader.sources = {"a.rs": text}
            search = reader.mcp.call
            reader.mcp.call = lambda tool, **how: json.loads(json.dumps(search(tool, **how)).replace(old, new))
            return reader
        for text in (TEXT.replace(b"x::f()", b"x .f()"), TEXT.replace(b"fn a() { x::f()", b"fn a(){if[].f()")):
            for form in ("standalone", "explore"):
                self.assertEqual(getattr(world(text, 9), form)("s"), asker().standalone("s"))
                for start in (7, 8, 10, 11, 12):
                    with self.subTest(text=text[:15], form=form, start=start), self.assertRaisesRegex(Broken, "isn't the extent"):
                        getattr(world(text, start), form)("s")

    def test_where_a_call_starts(self):
        """`^` is where the call of `f` starts, in the ways that the fixtures write one."""
        for text in ("a(); ^f(", "{ ^x.f(", "1 + ^x.f(", "&^x.y.f(", "return ^self.x.f(", "g(^x.f(", "(^(a + b).f(", "= ^g(1, (2)).f(", "b; ^g(1)?.f(",
                     "^a::B::f(", "^<T as U>::f(", "^V::<u8>::new().f(", "^a.g::<u8>(1).f(", "^v[0].f(", "^m!(x).f(", "^a::m!(x).f(", '= ^"a b".f(', "^x\n    .g()\n    .f(",
                     "0..^f(", "|| ^f(", "if !^x.f(", "^g()().f(", "^x.0.f(",
                     "return^(x).f(", "return ^(x).f(", "return^[x].f(", "if !^(x).f(", "return !^(x).f(", "in^(x).f(", "&mut^(x).f(", "^r#return(x).f("):
            source = text.replace("^", "").encode()
            with self.subTest(text):
                self.assertEqual(check.call_start(source, source.rindex(b"f(")), text.index("^"))
        with self.assertRaisesRegex(Broken, "isn't an operand"):
            check.call_start(b"X { a: 1 }.f(", 11)
        # `g (x)` is a call too, and this check doesn't read it as one.
        with self.assertRaisesRegex(Broken, "isn't an operand"):
            check.call_start(b"g (x).f(", 6)

    def test_a_row_that_is_right_in_another_way(self):
        def whole(r):
            r["binding"]["join"]["anchor"].update(kind="invocation", range=r["range"])
        def hint(r):
            r.update(bindingMatch="pointsHere", boundaryReason="dispatch")
            r["binding"].update(dispatch="dynamic", possibleDispatch=[{"kind": "internal", "syntaxId": "t"}])
        good = asker().standalone("s")
        for change in (whole, lambda r: r["binding"].update(dispatch="constructor"), lambda r: r.pop("list")):
            for form in ("standalone", "explore"):
                self.assertEqual(getattr(asker(first(change)), form)("s"), good)
        # A dispatch is a hint, and the page's counts must say so too.
        with self.assertRaisesRegex(Broken, "a page counts"):
            asker(first(hint)).standalone("s")

    def test_a_status_must_follow_from_the_counts(self):
        none = dict(gapDocuments=0, causes=[], unverifiedIncludes=0, gaps=[])
        for status, change in (("partial", {}), ("textual", dict(causes=[{"cause": "literal", "count": 2}])), ("textual", none)):
            self.assertEqual(asker(count(status=status, **change)).standalone("s")["status"], status)
        with self.assertRaisesRegex(Broken, "make it textual"):
            asker(count(status="complete", **none)).standalone("s")

    def test_two_forms_that_differ(self):
        change = lambda _, answer: [s["meta"]["native"]["incoming"]["completeness"].update(limits=[]) for s in answer["data"]["sections"]]
        good = asker().standalone("s")
        self.assertTrue(check.same_relation(good, asker().explore("s")))
        self.assertFalse(check.same_relation(good, asker(change).explore("s")))

    def test_the_callers_that_only_explore_lists(self):
        """#1783: exactly the unproven ones that point elsewhere, which the other form counts and leaves out."""
        full = asker().standalone("s")
        other = {**full["rows"][0], "call": "four", "binding": "pointsElsewhere", "reason": "dispatch"}
        classic, listed = {**full, "left out": 1}, lambda *rows, **more: {**full, "rows": [*full["rows"], *rows], **more}
        self.assertTrue(check.same_relation(classic, listed(other)))
        for what, explored in {
                "left out by both": {**full, "left out": 1}, "lost by Explore": full, "one more": listed(other, {**other, "call": "five"}),
                "listed and still left out": listed(other, **{"left out": 1}),
                "proven, direct": listed({**other, "reason": "none"}), "proven, external": listed({**other, "reason": "external"}),
                "without a target": listed({**other, "binding": "noTarget"}), "a proven caller": listed({**other, "binding": "boundHere"}),
                "instead of another row": {**full, "rows": [*full["rows"][1:], other]}, "another status": listed(other, status="complete")}.items():
            with self.subTest(what):
                self.assertFalse(check.same_relation(classic, explored))
        with self.subTest("a caller the other form doesn't count"):
            self.assertFalse(check.same_relation(full, listed(other)))

    def test_a_section_that_hides_the_rows_that_follow(self):
        """After the first page a call follows; after the second, only references do."""
        for offset in (0, 2):
            change = on(offset, lambda d: d["sections"][0]["meta"]["native"]["incoming"]["completeness"].update(truncated=False))
            with self.subTest(offset), self.assertRaisesRegex(Broken, "says nothing follows"):
                asker(change).explore("s")

    def test_a_row_type_nobody_knows(self):
        with self.assertRaisesRegex(Broken, "unknown type"):
            asker(on(0, lambda d: d["sections"][0]["rows"][0].update(type="producer_call"))).explore("s")

    def test_every_page_of_explore_is_of_the_function_asked_about(self):
        for offset in (0, 2, 4):
            with self.subTest(offset), self.assertRaisesRegex(Broken, "Explore answered for t"):
                asker(on(offset, lambda d: d["sections"][0]["meta"]["native"]["root"].update(symbolId="t"))).explore("s")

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
                    except (Broken, AttributeError, LookupError, TypeError, ValueError):
                        same = False
                    if same:
                        ignored.add((offset, "completeness" in path, path[-1] if isinstance(path[-1], str) else path[-2]))
        # An earlier page counts the whole relation or itself; the last page's counts are the ones checked.
        # Evidence that no row names proves nothing, a reference's proof has its basis in it, `list` is display only, and
        # where no row has a binding, a document is only a path and its bytes.
        unused = {"provenance", "referenceProvenance", "basisRef", "status", "language", "sourceSetId"}
        self.assertEqual({field for offset, _, field in ignored if offset == 4}, unused - {"referenceProvenance", "status"})
        self.assertEqual({field for _, summary, field in ignored if not summary}, unused)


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

    def index(self, polls, automatic=(), artifacts=("h",)):
        """`check.index` on a clock of its own: what it returns, what it ran and how long it took."""
        ran, now, automatic = [], [0], list(automatic)
        reply = {"planSha256": "p", "import": {"report": {"artifacts": [{"artifactHash": a} for a in artifacts]}}}
        fakes = {"run": lambda argv, *_: ran.append(argv[1:3]) or check.json.dumps(reply), "resident_run": lambda *_: polls.pop(0) if polls else None,
                 "status": lambda *_: ({}, {"autoRun": dict(zip(("state", "reason"), automatic.pop(0) if len(automatic) > 1 else automatic[0]))}),
                 "time": types.SimpleNamespace(monotonic=lambda: now[0], sleep=lambda s: now.__setitem__(0, now[0] + s))}
        with unittest.mock.patch.multiple(check, **fakes):
            try:
                # The workspace doesn't exist, so a read or an edit of a source would fail.
                return check.index({"trellis": "t"}, {}, Path("absent"), Path("w")), ran, now[0]
            except Broken as problem:
                return str(problem), ran, now[0]

    def test_one_run_by_hand_and_then_the_drivers(self):
        latest = {"runId": "7"}
        found, ran, _ = self.index([None, None, latest], [("idle", None), ("running", None)])
        self.assertEqual(found, (latest, {"h"}))
        self.assertEqual(ran, [["index", "--workspace"], ["producer", "plan"], ["producer", "run"]])
        self.assertIn("names no artifact", self.index([latest], artifacts=())[0])

    def test_a_run_that_never_comes(self):
        for last, least, most in (("idle", None), 90, 100), (("needsApproval", "no approval record"), 90, 100), (("deferred", "on battery"), 600, 610):
            problem, _, took = self.index([], [last])
            self.assertIn(f"automatic runs are {last[0]}, reason: {last[1]}", problem)
            self.assertTrue(least <= took <= most, took)
        # A state counts from when it began.
        self.assertGreater(self.index([], [("scheduled", None)] * 50 + [("failed", "why")])[2], 180)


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
