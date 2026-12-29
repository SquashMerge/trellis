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
            "callerDisplayKey": "a.rs#a", "callerRole": "production", "ownerSyntaxId": "s", "matchedBy": "name", "list": {"status": "gaps"},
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


def use(kind, start, end, **marks):
    """Another place that means the function (#1966)."""
    return {"document": KEY, "range": {"start": start, "end": end}, "lines": {"start": 1, "end": 1}, "ownerSyntaxId": "s", "callerLookupKey": "a.rs::a",
            "callerRole": "production", "use": kind, "bindingMatch": "boundHere", "evidenceTier": "semantic", "freshness": "fresh", **marks}


USES = [use("call", 3, 4), use("reference", 30, 31, maybeCall=True), use("import", 27, 28)]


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
    """A declaration of the file, named at the start of it, or after `fn `."""
    at = start + 3 if kind == "function" else start
    return {"displayKey": f"a.rs#{name}", "stableLookupKey": f"a.rs::{name}", "declaration": {
        "syntaxId": symbol, "kind": kind, "role": "production", "range": {"start": start, "end": end}, "nameRange": {"start": at, "end": at + 1}}}


class Fake:
    """Serves ROWS and REFERENCES, `limit` at a time, as Explore's callers section, and `scopes` as a file's declarations.
    `change` edits an answer of the section that `aspect` names.

    It writes only what the reader reads, so `test_each_field_can_break_it` covers all of that.
    """

    def __init__(self, change=lambda offset, answer: None, made=(), aspect="callers"):
        self.made, self.change, self.aspect, self.most = list(made), change, aspect, 50
        self.rows, self.items, self.uses = ROWS, REFERENCES, []
        self.scopes = [scope("s", "a", 0, END), scope("d", "x", 9, 20, "variable")]
        self.module = scope("m", "module@0", 0, END, "module")
        self.module["stableLookupKey"] = None
        self.module["declaration"].update(nameRange=None, name=None, ancestors=[])

    def call(self, tool, target, aspects, limit, offset, **_):
        assert tool == "trellis_explore"
        [aspect] = aspects
        if aspect == "declaration":
            limit = min(limit, self.most)
            stream = [("membership", {})] + [("declaration", {"document": KEY, "value": s}) for s in self.scopes]
            if target not in ("", "a.rs"):
                # The list of a file leaves out its module, which has a section of its own.
                if target != "m":
                    raise Broken("not_found")
                stream = [("declaration", {"document": KEY, "value": self.module})]
        else:
            bound = sum(r["bindingMatch"] == "boundHere" for r in self.rows)
            stream = [("incoming_call", r) for r in self.rows]
            stream[bound:bound] = [("producerCalls", r) for r in self.made]
            stream += [("references", r) for r in self.items]
            before_uses = len(stream)
            stream += [("use", r) for r in self.uses]
        page = stream[offset:offset + limit]
        after = offset + limit if offset + limit < len(stream) else None
        meta = {"referenceProvenance": None, "native": {"documents": [DOCUMENT]}}
        if aspect == "callers":
            calls, made, items = ([r for t, r in page if t == kind] for kind in ("incoming_call", "producerCalls", "references"))
            tags = collections.Counter(r["bindingMatch"] for r in calls)
            completeness = {
                "scope": "nativeCalls", "status": "gaps", "reasons": ["unprovenMentions", "unprovenSites", "unverifiedInclude"],
                "truncated": after is not None and after < before_uses, "boundSites": 2, "unprovenSites": 1, "limits": ["aliases"],
                "unprovenMentions": 1, "gapCandidateCount": 1, "unprovenBindings": {"noTarget": 1},
                "gapDocuments": 2, "causes": [{"cause": "name", "count": 1}, {"cause": "unverifiedInclude", "count": 1}],
                "unverifiedIncludes": 1, "gaps": [{"path": "a.rs", "line": 1, "cause": "unverifiedInclude"}],
                "gapCandidates": [{"path": "a.rs", "line": 1, "cause": "name", "region": "macro"}]}
            bound = [r["callId"] for r in calls if r["binding"]]
            # A page holds the evidence of its own rows, and none when it has no such row.
            meta["native"] |= {
                "root": {"symbolId": "s"}, "semanticBases": [BASE] if bound else [], "semanticDocuments": [],
                "provenance": [proof(f"of {call}", 0) for call in bound], "incoming": {
                    "bindingMatches": {t: tags[t] for t in ("boundHere", "pointsHere", "noTarget")} | {"pointsElsewhere": 1},
                    "pointsElsewhereOmitted": 1, "completeness": completeness,
                    "uses": {"total": len(self.uses), "limits": ["unresolvedUses"], "note": "", "filesNotChecked": 1}}}
            meta["referenceProvenance"] = [{**proof("p", None), "basis": IMPORTED}] if items or made else None
        answer = {"basis": BASIS, "catchingUp": False, "data": {"sections": [{
            "rows": [{"type": t, "row": r} for t, r in page], "page": {"offset": offset, "nextOffset": after, "total": len(stream)}, "meta": meta}]}}
        answer = json.loads(json.dumps(answer))  # no part is shared
        if aspect == self.aspect:
            self.change(offset, answer)
        return answer


def asker(change=lambda offset, answer: None, made=(), by_hand=("by hand",), aspect="callers"):
    reader = check.Asker(Fake(change, made, aspect), BASIS, {"a.rs": TEXT}, PRODUCER, set(by_hand), expanded(TEXT))
    reader.asked["s"] = "a.rs"
    return reader


class Page:
    """The parts of a page, by name, for a change."""

    def __init__(self, answer):
        [section] = answer["data"]["sections"]
        self.rows, self.page, self.meta, self.native = section["rows"], section["page"], section["meta"], section["meta"]["native"]
        self.counts = self.native.get("incoming")
        self.completeness = self.counts and self.counts["completeness"]
        self.cited = section["meta"]["referenceProvenance"]


def on(offset, change):
    """Changes the page that starts at `offset`."""
    return lambda here, answer: change(Page(answer)) if here == offset else None


def count(**change):
    return lambda here, answer: Page(answer).completeness.update(change)


def stands(status, *reasons, numbers=(), **change):
    """Every page says that the list stands so, for these reasons and with these numbers."""
    def say(here, answer):
        summary = Page(answer).completeness
        for field in (*check.NUMBERED, "gapCandidateCount"):
            summary.pop(field, None)
        summary.update(status=status, reasons=list(reasons), **dict(numbers), **change)
    return say


def header(**change):
    return lambda here, answer: Page(answer).counts["uses"].update(change)


# way: [(what is wrong, the change, the message it must give)]
WRONG = {
    "wrong page": [
        ("a caller cut", on(0, lambda d: d.rows.pop()), "a page counts"),
        ("a caller that proves nothing cut", on(2, lambda d: d.rows.pop(0)), "a page counts"),
        ("a caller and its count cut", on(2, lambda d: (d.rows.pop(0), d.counts["bindingMatches"].update(noTarget=0))), "a page of 1 rows"),
        ("a reference cut", on(4, lambda d: d.rows.clear()), "there are more calls"),
        ("a jump over a row", on(0, lambda d: d.page.update(nextOffset=3)), "a page of 2 rows"),
        ("a step back", on(2, lambda d: d.page.update(nextOffset=3)), "a page of 2 rows"),
        ("no progress", on(0, lambda d: d.page.update(nextOffset=0)), "a page of 2 rows"),
        ("another page than was asked for", on(2, lambda d: d.page.update(offset=0)), "asked for 2"),
        ("an early end", on(2, lambda d: d.page.update(nextOffset=None)), "says there are more"),
        ("a page that hides the next one", on(0, lambda d: d.completeness.update(truncated=False)), "says nothing follows"),
        ("an early end that says so", on(2, lambda d: (d.page.update(nextOffset=None), d.completeness.update(truncated=False))),
         "counts 5 rows"),
        ("a caller twice", on(2, lambda d: (d.rows.insert(1, {"type": "incoming_call", "row": ROWS[0]}), d.native.update(semanticBases=[BASE], provenance=[proof("of one", 0)]))),
         "one row twice"),
        ("a reference twice", on(4, lambda d: d.rows.append({"type": "references", "row": REFERENCES[0]})), "one reference twice"),
        ("an unknown binding", on(2, lambda d: d.rows[0]["row"].update(bindingMatch="settled")), "doesn't agree"),
        ("another symbol's", on(0, lambda d: d.native["root"].update(symbolId="t")), "answered for t"),
        ("fewer bound calls counted", count(boundSites=1), "counts 1 bound"),
        ("fewer unproven calls counted", count(unprovenSites=0), "unproven"),
        ("more than it leaves out", count(unprovenSites=3), "unproven"),
        ("causes that don't add up", count(gapDocuments=3), "documents with gaps"),
        ("a better status than its counts", count(status="listed"), "make it gaps"),
        ("`complete` against its counts", count(status="complete"), "make it gaps"),
        ("a worse one", count(causes=[{"cause": "literal", "count": 2}]), "make it listed"),
        ("a word of before", count(status="partial"), "make it gaps"),
        ("a reason left out", count(reasons=["unprovenMentions", "unprovenSites"]), "make it gaps for"),
        ("a reason too many", count(reasons=["unprovenMentions", "unreadSource", "unprovenSites", "unverifiedInclude"]), "make it gaps for"),
        ("reasons in another order", count(reasons=["unprovenSites", "unprovenMentions", "unverifiedInclude"]), "make it gaps for"),
        ("a status of something else", count(scope="calls"), "of calls"),
        ("a reason's number", count(unprovenMentions=2), "give the numbers"),
        ("no number for a reason", lambda o, a: Page(a).completeness.pop("unprovenMentions"), "give the numbers"),
        ("a number without its reason", count(macroText=1), "give the numbers"),
        ("files with a candidate that it doesn't count", count(gapCandidateCount=2), "give the numbers"),
        ("a cursor to an empty page", on(4, lambda d: d.page.update(nextOffset=5)), "after the last of 5 rows"),
        ("two proven calls in another order", on(0, lambda d: d.rows.reverse()), "out of order"),
        ("two references in another order", lambda o, a: Page(a).rows.__setitem__(*{2: (1, {"type": "references", "row": REFERENCES[1]}),
                                                                                  4: (0, {"type": "references", "row": REFERENCES[0]})}.get(o, (0, Page(a).rows[0]))), "out of order"),
        ("no word of what the unproven calls say", lambda o, a: Page(a).completeness.pop("unprovenBindings"), "it says nothing"),
        ("another word of it", count(unprovenBindings={"pointsHere": 42}), "its unproven calls are"),
        ("a count of zero", count(unprovenBindings={"noTarget": 1, "stale": 0}), "its unproven calls are"),
        ("a call before one that is proven", lambda o, a: o == 0 and Page(a).rows.reverse() or o == 2 and Page(a).rows.reverse(), "out of order"),
        ("other uses that aren't there", header(total=1), "0 other uses"),
        ("uses too many to list", header(notListed="tooMany"), "0 other uses"),
        ("uses with older evidence", header(notFresh=1), "0 other uses"),
        ("uses that it says are all there are", header(limits=[]), "0 other uses"),
        ("an include it doesn't count", count(unverifiedIncludes=0), "unverified includes"),
        ("an include it doesn't name", count(gaps=[]), "unverified includes"),
        ("a cause nobody knows", count(causes=[{"cause": "tired", "count": 2}]), "documents with gaps"),
    ],
    "wrong pin": [
        ("another index", lambda o, a: a.update(basis={"indexRevision": 2}), "not from the checked"),
        ("one that is catching up", lambda o, a: a.update(catchingUp=True), "not from the checked"),
        ("other bytes", lambda o, a: Page(a).native["documents"][0].update(contentHash="0"), "other bytes"),
        ("a file that isn't there", lambda o, a: Page(a).native["documents"][0].update(document={"path": "b.rs"}), "doesn't have"),
        ("another run", lambda o, a: Page(a).native["semanticBases"][0].update(revisionId="old"), "checked run"),
        ("another producer", lambda o, a: Page(a).native["semanticBases"][0].update(producerId="x"), "checked run"),
        ("the batch of the run by hand", lambda o, a: Page(a).native["semanticBases"][0].update(artifactHash="by hand"), "run by hand"),
        ("a reference from that batch", on(4, lambda d: d.cited[0]["basis"].update(artifactHash="by hand")), "run by hand"),
        ("two batches", on(4, lambda d: d.cited[0]["basis"].update(artifactHash="x")), "two artifacts"),
        ("evidence carried over", lambda o, a: Page(a).native["semanticDocuments"].append({"path": "a.rs"}), "older basis"),
        ("a range that isn't the callee's", on(0, lambda d: d.rows[0]["row"]["calleeRange"].update(end=12)), "doesn't agree"),
    ],
}


def first(change):
    """Changes the first row, which claims a proof."""
    return on(0, lambda d: change(d.rows[0]["row"]))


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
# The README has the same fields, with what each is held to.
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
    ("no basis", on(0, lambda d: d.native.update(semanticBases=[])), "without its evidence"),
    ("no proof", on(0, lambda d: d.native.update(provenance=[])), "without its evidence"),
    ("a proof of another basis", on(0, lambda d: d.native["provenance"][0].update(basisRef=1)), "without its evidence"),
    ("another producer's proof", on(0, lambda d: d.native["provenance"][0].update(producerId="trellis.native.syntax")), "isn't the checked run's"),
    ("an older proof", on(0, lambda d: d.native["provenance"][0].update(freshness="stale")), "isn't the checked run's"),
    ("a proof of other bytes", on(0, lambda d: d.native["provenance"][0].update(contentHash="0")), "isn't the checked run's"),
    ("a proof of another kind", on(0, lambda d: d.native["provenance"][0].update(evidenceKind="measuredSyntax")), "doesn't agree"),
    ("a row without a binding that names a basis", on(2, lambda d: d.rows[0]["row"].update(semanticBasisRef=0)), "doesn't agree"),
    ("a proof in another language", on(0, lambda d: d.native["provenance"][0].update(document={**KEY, "language": "c"})), "doesn't agree"),
    ("a proof in another source set", on(0, lambda d: d.native["provenance"][0].update(document={**KEY, "sourceSetId": "p"})), "doesn't agree"),
    ("a reference without its proof", on(2, lambda d: d.meta.update(referenceProvenance=[])), "without its evidence"),
    ("a reference from an older run", on(4, lambda d: d.cited[0].update(basis={**IMPORTED, "revisionId": "old"})), "isn't the checked run's"),
    ("a reference to another function", on(4, lambda d: d.rows[0]["row"].update(targetSyntaxId="t")), "another function"),
]

# As in test_compare.py: each step that folds several values into one.
FOLDS = {
    "pages, as the last one's summary": [
        ("the calls that are proven", on(0, lambda d: d.completeness.update(boundSites=1)), "two pages of one answer"),
        ("the status", on(0, lambda d: d.completeness.update(status="listed")), "two pages of one answer"),
        ("the reasons", on(0, lambda d: d.completeness.update(reasons=[])), "two pages of one answer"),
        ("a reason's number", on(2, lambda d: d.completeness.update(unprovenMentions=2)), "two pages of one answer"),
        ("the calls that are left out", on(0, lambda d: (d.counts.update(pointsElsewhereOmitted=2), d.counts["bindingMatches"].update(pointsElsewhere=2))),
         "two pages of one answer"),
        ("the other uses", on(0, lambda d: d.counts["uses"].update(total=1)), "two pages of one answer"),
        ("a gap that only the first page has", on(0, lambda d: d.completeness.update(gapDocuments=3)), "two pages of one answer"),
        ("a cause", on(0, lambda d: d.completeness.update(causes=[{"cause": "literal", "count": 2}])), "two pages of one answer"),
        ("a candidate", on(2, lambda d: d.completeness.update(gapCandidates=[])), "two pages of one answer"),
        ("a limit", on(2, lambda d: d.completeness.update(limits=[])), "two pages of one answer"),
        ("the references' total", on(0, lambda d: d.page.update(total=6)), "two pages of one answer")],
    "causes, as a count for each": [
        ("one cause twice", count(causes=[{"cause": "name", "count": 1}, {"cause": "unverifiedInclude", "count": 1}, {"cause": "name", "count": 1}]),
         "documents with gaps")],
    "bases of one page": [
        ("a checked one and an older one", on(0, lambda d: d.native["semanticBases"].append({**BASE, "ref": 1, "revisionId": "old"})), "checked run"),
        ("two with one number", on(0, lambda d: d.native["semanticBases"].append(BASE)), "without its evidence"),
        ("two proofs with one ID", on(0, lambda d: d.native["provenance"].append(d.native["provenance"][0])), "without its evidence"),
        ("one row with its evidence and one without", on(0, lambda d: d.native["provenance"].pop()), "without its evidence")],
}


def made(change):
    """Changes the producer call."""
    return lambda offset, answer: [change(r["row"]) for r in Page(answer).rows if r["row"].get("use") == "call"]


class Batches(unittest.TestCase):
    """The run by hand has the driver's producer and revision, so only the artifact tells their batches apart."""

    def test_answers_that_stay_on_the_batch_of_the_run_by_hand(self):
        for made in ((), [MADE]):
            with self.subTest(made=len(made)), self.assertRaisesRegex(Broken, "run by hand"):
                asker(made=made, by_hand=[IMPORTED["artifactHash"]]).callers("s")
        # A page with only references, or only a producer call, has its evidence elsewhere.
        reader = asker(by_hand=[IMPORTED["artifactHash"]])
        for read in (lambda: reader.references("s", REFERENCES, [{**proof("p", None), "basis": IMPORTED}], {}),
                     lambda: reader.produced_calls("s", [MADE], [{**proof("p", None), "basis": IMPORTED}], {})):
            with self.assertRaisesRegex(Broken, "run by hand"):
                read()

    def test_the_artifact_is_known_once_an_answer_has_evidence(self):
        reader = asker()
        self.assertIsNone(reader.artifact)
        reader.callers("s")
        self.assertEqual(reader.artifact, IMPORTED["artifactHash"])


class ProducerCalls(unittest.TestCase):
    """#1690: a call that only rust-analyzer found is listed, and proves nothing."""

    def test_it_is_a_row_of_its_own_kind(self):
        good, plain = asker(made=[MADE]).callers("s"), asker().callers("s")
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
            with self.subTest(field=field), self.assertRaises((Broken, LookupError)):
                asker(made(lambda row: row.update({field: value})), [MADE]).callers("s")

    def test_a_nearer_caller(self):
        reader = asker(made=[MADE])
        reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 29, 33, "anonymousFunction")]
        with self.assertRaisesRegex(Broken, "nearer to the call"):
            reader.callers("s")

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
                ("one missing", on(2, lambda d: d.rows.pop(0)), "a page of 1 rows"),
                ("after a call that isn't proven", on(2, lambda d: d.rows.reverse()), "out of order"),
                ("without its proof", on(2, lambda d: d.meta.update(referenceProvenance=[])), "without its evidence"),
                ("an older run's", on(2, lambda d: d.cited[0].update(revisionId="old")), "isn't the checked run's"),
                ("another total", on(0, lambda d: d.page.update(total=7)), "two pages of one answer")):
            with self.subTest(what), self.assertRaisesRegex(Broken, message):
                asker(change, [MADE]).callers("s")
        with self.assertRaisesRegex(Broken, "twice"):
            asker(made=[MADE, MADE]).callers("s")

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

        def read(made):
            reader = asker(made=[made])
            reader.mcp.scopes = [*reader.mcp.scopes, *scopes]
            [found] = [r for r in reader.callers("s")["rows"] if r["binding"] == "producerCall"]
            return found

        derived, called = read(row("derive", attribute, name, "T")), read(row("macroInvocation", macro, macro, "b"))
        self.assertEqual((derived["place"], derived["made"], derived["caller"]["plain"]), (attribute, {"at": name, "for": item}, True))
        self.assertEqual((called["place"], called["made"], called["caller"]["plain"]), (macro, {"at": macro, "for": None}, True))
        other = place(b'#[h("]", x = [1])]')
        self.assertEqual(read(row("attribute", other, other, "T"))["made"], {"at": other, "for": None})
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
            with self.subTest(what), self.assertRaises((Broken, LookupError, TypeError)):
                read(wrong)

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

    def test_the_total_is_of_the_rows(self):
        with self.assertRaisesRegex(Broken, "counts 5 rows, but its pages hold 6"):
            asker(lambda offset, answer: Page(answer).page.update(total=5), [MADE]).callers("s")

    def test_a_marked_candidate_has_its_call(self):
        mark = lambda line: lambda _, answer: [g.update(producerCall=True, line=line) for g in Page(answer).completeness["gapCandidates"]]
        asker(mark(1), [MADE]).callers("s")
        for line, rows in ((2, [MADE]), (1, [])):
            with self.assertRaisesRegex(Broken, "marked as a producer call"):
                asker(mark(line), rows).callers("s")


class OtherUses(unittest.TestCase):
    """#1966: a place that means the function and isn't one of the calls. It counts for nothing."""

    def reader(self, change=lambda offset, answer: None, uses=USES):
        reader = asker(change)
        reader.mcp.uses = uses
        return reader

    def test_they_are_listed_apart(self):
        good = self.reader().callers("s")
        self.assertEqual(good["uses"], [{"place": Place("a.rs", *at), "use": kind, "binding": "boundHere"}
                                        for at, kind in (((3, 4), "call"), ((27, 28), "import"), ((30, 31), "reference"))])
        self.assertEqual({**good, "uses": []}, asker().callers("s"))

    def test_each_field(self):
        ways = {"document": {**KEY, "path": "b.rs"}, "range": {"start": 99, "end": 100}, "lines": {"start": 1, "end": 2}, "ownerSyntaxId": "t",
                "callerLookupKey": "a.rs::b", "callerRole": "test", "use": "read", "bindingMatch": "noTarget", "evidenceTier": "producer", "freshness": "stale"}
        self.assertEqual(ways.keys(), check.USE)
        for field, value in {**ways, "inClosure": True, "maybeCall": False, "inMacro": True, "callId": "one"}.items():
            with self.subTest(field=field), self.assertRaises((Broken, LookupError)):
                self.reader(uses=[{**USES[1], field: value}]).callers("s")
        for kind in ("call", "import"):
            with self.subTest(kind), self.assertRaisesRegex(Broken, "not as such a row is"):
                self.reader(uses=[use(kind, 30, 31, maybeCall=True)]).callers("s")

    def test_the_list_around_it(self):
        """Pages of two: the calls and references are five rows, so the fifth has one use beside it, and only uses follow."""
        call, other, imported = USES
        for what, change, uses, message in (
                ("one twice", None, [call, call], "one use twice"),
                ("an import that isn't last", None, [imported, call], "out of order"),
                ("one before a reference", on(4, lambda d: d.rows.reverse()), USES, "out of order"),
                ("two in another order", None, [other, call], "out of order"),
                ("a cursor after the last one", on(6, lambda d: d.page.update(nextOffset=8)), USES, "after the last of 8 rows"),
                ("a call that is listed", None, [use("call", 17, 18)], "listed above"),
                ("a reference that is listed", None, [use("reference", 9, 10)], "listed above"),
                ("one body and many", None, [call, {**other, "bindingMatch": "pointsHere"}], "one body"),
                ("one that the header leaves out", header(total=2), USES, "3 other uses"),
                ("one that isn't there", on(6, lambda d: d.rows.pop()), USES, "counts 8 rows"),
                ("a page that says calls follow", on(4, lambda d: d.completeness.update(truncated=True)), USES, "there are more calls"),
                ("the last one", on(6, lambda d: d.completeness.update(truncated=True)), USES, "there are more calls"),
                ("a page that says none do", on(2, lambda d: d.completeness.update(truncated=False)), USES, "says nothing follows")):
            with self.subTest(what), self.assertRaisesRegex(Broken, message):
                self.reader(*filter(None, [change]), uses=uses).callers("s")

    def test_at_the_top_level_of_a_file(self):
        """Its caller is the file's own module, which has no key."""
        row = {**use("import", 10, 11), "ownerSyntaxId": "m", "callerLookupKey": None}
        for key, message in ((None, None), ("a.rs", "isn't None")):
            reader, uses = asker(), {}
            reader.mcp.scopes = [scope("s", "a", 14, END)]
            read = lambda: reader.used([{**row, "callerLookupKey": key}], uses)
            with self.subTest(key):
                if message:
                    self.assertRaisesRegex(Broken, message, read)
                    continue
                read()
                self.assertEqual(list(uses), [Place("a.rs", 10, 11)])


class Pages(unittest.TestCase):
    def test_an_answer(self):
        answer = asker().callers("s")
        self.assertEqual([r["place"] for r in answer["rows"]], [Place("a.rs", 12, 13), Place("a.rs", 17, 18), Place("a.rs", 22, 23)])
        self.assertEqual(answer["references"], [Place("a.rs", 9, 10), Place("a.rs", 12, 13)])
        self.assertEqual(answer["candidates"], [("a.rs", 1, "name", "macro")])

    def test_each_way_shows(self):
        for way, cases in {**WRONG, **FOLDS}.items():
            for what, change, message in cases:
                with self.subTest(way=way, what=what), self.assertRaisesRegex(Broken, message):
                    asker(change).callers("s")

    def test_each_field_of_a_proven_row(self):
        for field, cases in FIELDS.items():
            for what, change, message in cases:
                with self.subTest(field=field, what=what):
                    if message == "IndexError":
                        self.assertRaises(IndexError, asker(change).callers, "s")
                        continue
                    with self.assertRaisesRegex(Broken, message):
                        asker(change).callers("s")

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
        test = scope("s", "a", 0, END)
        test["declaration"]["role"] = "test"
        for scopes in ([scope("s", "a", 0, 12)], [scope("s", "a", 10, END)], [test], [scope("t", "a", 0, END)], []):
            reader = asker()
            reader.mcp.scopes = scopes
            with self.subTest(scopes), self.assertRaisesRegex(Broken, "the caller"):
                reader.callers("s")

    def test_the_files_own_module(self):
        """It calls what a `static` runs. The list of the file leaves it out, so Explore is asked for it by its ID."""
        def caller(change=lambda module: None, scopes=(), symbol="m"):
            reader = asker()
            reader.mcp.scopes = list(scopes)
            change(reader.mcp.module)
            return reader.owner({**ROWS[0], "ownerSyntaxId": symbol, "callerDisplayKey": "a.rs#module@0"}, "a.rs")
        after = scope("s", "a", 14, END)
        self.assertEqual(caller(scopes=[after]), {"kind": "module", "start": 0, "end": END, "plain": False})
        for what, change, message in (
                ("another kind", lambda m: m["declaration"].update(kind="function"), "nor its own module"),
                ("a named one", lambda m: m["declaration"].update(name="x"), "nor its own module"),
                ("one in another", lambda m: m["declaration"].update(ancestors=["x"]), "nor its own module"),
                ("another ID", lambda m: m["declaration"].update(syntaxId="n"), "nor its own module"),
                ("one that isn't around it", lambda m: m["declaration"].update(range={"start": 14, "end": END}), "isn't one around the call"),
                ("another key", lambda m: m.update(displayKey="a.rs#b"), "isn't one around the call")):
            with self.subTest(what), self.assertRaisesRegex(Broken, message):
                caller(change, [after])
        with self.assertRaisesRegex(Broken, "doesn't know it"):
            caller(symbol="unknown")
        # A call in a function isn't the module's.
        with self.assertRaisesRegex(Broken, "nearer to the call"):
            caller(scopes=[scope("s", "a", 0, END - 1)])

    def test_a_caller_with_a_nearer_one(self):
        """The function around a closure is not the caller of what the closure calls."""
        for kind in sorted(compare.CONTAINERS):
            reader = asker()
            reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 8, 16, kind)]
            with self.subTest(kind=kind), self.assertRaisesRegex(Broken, "nearer to the call"):
                reader.callers("s")
        named = lambda offset, answer: first(lambda r: r.update(ownerSyntaxId="c", callerDisplayKey="a.rs#a.inner", inClosure=True))(offset, answer)
        reader = asker(named)
        reader.mcp.scopes = [*reader.mcp.scopes, scope("c", "a.inner", 8, 16, "anonymousFunction")]
        rows = {r["call"]: r["caller"] for r in reader.callers("s")["rows"]}
        self.assertEqual(rows["one"], {"kind": "anonymousFunction", "start": 8, "end": 16, "plain": False})
        self.assertEqual(rows["two"], {"kind": "function", "start": 0, "end": END, "plain": True})

    def test_a_call_that_takes_in_the_one_before_it(self):
        """The whole call as the anchor, widened together with the row: `x::f(); f()` for the second `f()`."""
        def widen(page):
            r = page.rows[1]["row"]
            r["range"]["start"] = 9
            r["binding"]["join"]["anchor"].update(kind="invocation", range=dict(r["range"]))
        with self.assertRaisesRegex(Broken, "isn't the extent"):
            asker(on(0, widen)).callers("s")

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
            self.assertEqual(world(text, 9).callers("s"), asker().callers("s"))
            for start in (7, 8, 10, 11, 12):
                with self.subTest(text=text[:15], start=start), self.assertRaisesRegex(Broken, "isn't the extent"):
                    world(text, start).callers("s")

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
        good = asker().callers("s")
        for change in (whole, lambda r: r["binding"].update(dispatch="constructor"), lambda r: r.pop("list")):
            self.assertEqual(asker(first(change)).callers("s"), good)
        # A dispatch is a hint, and the page's counts must say so too.
        with self.assertRaisesRegex(Broken, "a page counts"):
            asker(first(hint)).callers("s")

    def test_a_status_must_follow_from_the_counts(self):
        def causes(includes=0, **of):
            shown = [{"path": "a.rs", "line": 1, "cause": "unverifiedInclude"}] * includes
            return dict(causes=[{"cause": c, "count": n} for c, n in of.items()], gapDocuments=sum(of.values()), unverifiedIncludes=includes, gaps=shown)
        # Each cause of a file, and the reason and the number that #1972 gives it.
        ways = [("gaps", ("unprovenMentions", "unprovenSites"), dict(unprovenMentions=6, gapCandidateCount=6), causes(name=1, alias=2, bounds=3)),
                ("gaps", ("unreadSource", "unprovenSites"), dict(unreadSource=3), causes(unread=1, include=2)),
                ("listed", ("unprovenSites", "gapCandidates"), dict(gapCandidateCount=2), causes(literal=2)),
                ("listed", ("unprovenSites", "included", "macroText"), dict(included=1, macroText=2), causes(included=1, macroText=2)),
                ("listed", ("unprovenSites", "unverifiedInclude"), {}, causes(1, unverifiedInclude=1)),
                # An include that Trellis couldn't check is told of beside another cause of its file, and lifts no gap.
                ("gaps", ("unreadSource", "unprovenSites", "unverifiedInclude"), dict(unreadSource=1), causes(1, include=1)),
                ("listed", ("unprovenSites",), {}, causes())]
        self.assertEqual({r for _, reasons, _, _ in ways for r in reasons}, set(check.REASONS))
        for status, reasons, numbers, change in ways:
            with self.subTest(reasons):
                self.assertEqual(asker(stands(status, *reasons, numbers=numbers, **change)).callers("s")["status"], status)
                for other in {"complete", "listed", "gaps"} - {status}:
                    with self.assertRaisesRegex(Broken, f"make it {status}"):
                        asker(stands(other, *reasons, numbers=numbers, **change)).callers("s")
        def complete(changed=lambda offset, answer: None):
            reader = asker(lambda *page: (stands("complete", **causes(), unprovenSites=0)(*page), Page(page[1]).completeness.pop("unprovenBindings"), changed(*page)))
            reader.mcp.rows, reader.mcp.items, reader.mcp.uses = ROWS[:2], [], USES
            return reader.callers("s")
        # Uses follow the first page and no call does, so it isn't truncated.
        self.assertEqual((complete()["status"], len(complete()["uses"])), ("complete", 3))
        with self.assertRaisesRegex(Broken, "says there are more calls"):
            complete(on(0, lambda d: d.completeness.update(truncated=True)))
        # Without an unproven call, nothing is said of them, not even as an empty count.
        for empty in ({}, None):
            with self.subTest(empty=empty), self.assertRaisesRegex(Broken, "its unproven calls are {}"):
                complete(count(unprovenBindings=empty))

    def test_a_caller_of_another_function(self):
        """#1783: it is listed while its binding proves nothing, and left out once that is proven."""
        def elsewhere(reason, dispatch, order=(1, 2, 0)):
            r = copy.deepcopy(ROWS[0])
            r.update(bindingMatch="pointsElsewhere", boundaryReason=reason, targetId="t")
            r["binding"].update(dispatch=dispatch)
            r["binding"]["declaredTarget"].update(syntaxId="t")
            def omitted(offset, answer):
                page = Page(answer)
                page.counts["bindingMatches"]["pointsElsewhere"] += any(t["row"].get("bindingMatch") == "pointsElsewhere" for t in page.rows)
                page.completeness.update(boundSites=1, unprovenSites=2, unprovenBindings={"noTarget": 1, "pointsElsewhere": 1})
            reader = asker(omitted)
            reader.mcp.rows = [(r, *ROWS[1:])[i] for i in order]
            return reader
        rows = elsewhere("dispatch", "dynamic").callers("s")["rows"]
        self.assertEqual(sorted(r["binding"] for r in rows), ["boundHere", "noTarget", "pointsElsewhere"])
        with self.assertRaisesRegex(Broken, "should be left out"):
            elsewhere("none", "direct").callers("s")
        with self.assertRaisesRegex(Broken, "out of order"):
            elsewhere("dispatch", "dynamic", (1, 0, 2)).callers("s")

    def test_the_group_of_a_call_that_proves_nothing(self):
        """#1972: only a dispatch has a group of its own. Any other call keeps its label, among those without a target."""
        for tag, reason, group in (("boundHere", "none", "boundHere"), ("pointsHere", "dispatch", "pointsHere"), ("pointsElsewhere", "dispatch", "pointsElsewhere"),
                                   ("noTarget", "missingEvidence", "noTarget"), ("pointsHere", "ambiguous", "noTarget"), ("pointsElsewhere", "ambiguous", "noTarget")):
            self.assertEqual(check.Asker.group("incoming_call", {"bindingMatch": tag, "boundaryReason": reason}), group)

    def test_a_count_is_a_number(self):
        """Every count of a page, with the value it has here: `true` is no 1, and a count that isn't there has no key."""
        causes = [{"cause": "name", "count": True}, {"cause": "unverifiedInclude", "count": 1}]
        ways = {
            "unprovenSites": count(unprovenSites=True), "unverifiedIncludes": count(unverifiedIncludes=True), "a cause": count(causes=causes),
            "unprovenMentions": count(unprovenMentions=True), "gapCandidateCount": count(gapCandidateCount=True), "noTarget": count(unprovenBindings={"noTarget": True}),
            "a float": count(boundSites=2.0), "gapDocuments": count(gapDocuments=2.0), "macroText": count(macroText=None), "unreadSource": count(unreadSource=None),
            "included": count(included=None), "a row's label": on(2, lambda d: d.counts["bindingMatches"].update(noTarget=True)),
            "pointsElsewhereOmitted": lambda o, a: Page(a).counts.update(pointsElsewhereOmitted=True), "boundElsewhereOmitted": lambda o, a: Page(a).counts.update(boundElsewhereOmitted=None),
            "the other uses": header(total=False), "filesNotChecked": header(filesNotChecked=True), "offset": on(0, lambda d: d.page.update(offset=False)),
            "total": lambda o, a: Page(a).page.update(total=5.0), "nextOffset": on(0, lambda d: d.page.update(nextOffset=2.0))}
        for what, change in ways.items():
            with self.subTest(what), self.assertRaisesRegex(Broken, "not a count"):
                asker(change).callers("s")

    def test_the_order_in_a_group(self):
        """#1972 for the calls, #1690 for the producer's rows and #1966 for the other uses: each list here is in order, and no two of its rows can change places."""
        reader = asker()
        reader.asked["s"] = "src/m/own.rs"
        paths = ["src/m/own.rs", "src/m/a.rs", "src/a.rs", "src/m/n/a.rs", "z.rs"]
        documents = [{"document": {"path": path}} for path in paths]
        def call(doc, start=5, end=9, name="b", role="production"):
            return {"doc": doc, "range": {"start": start, "end": end}, "callId": name, "callerRole": role, "bindingMatch": "boundHere", "boundaryReason": "none"}
        def other(path, start=5, end=9, role="production", use="call"):
            return {"document": {"path": path}, "range": {"start": start, "end": end}, "callerRole": role, "use": use}
        spans = ((5, 8), (5, 9), (6, 7))
        for kind, rows in {
                "incoming_call": [call(0, *spans[0]), call(0, *spans[1], "a"), call(0, *spans[1], "b"), call(0, *spans[2]), *map(call, (1, 2, 3, 4)),
                                  call(0, role="test"), call(4, role="test")],
                "producerCalls": [other("a.rs", *span, role=role) for span, role in zip(spans, ("test", "production", "test"))] + [other("b.rs", 1, 2)],
                "references": [other("a.rs", *span) for span in spans] + [other("b.rs", 1, 2)],
                "use": [other("a.rs", *spans[0], use="reference"), *(other("a.rs", *span) for span in spans[1:]), other("b.rs", 1, 2), other("a.rs", role="test"),
                        other("a.rs", use="import"), other("a.rs", role="test", use="import")]}.items():
            places = [reader.position("s", kind, row, documents) for row in rows]
            for i, (before, after) in enumerate(zip(places, places[1:])):
                with self.subTest(kind=kind, row=i):
                    self.assertLess(before, after)

    def test_the_kinds_of_unproven_calls(self):
        """#1946: they are counted by why they prove nothing, and only a dispatch counts under the label of its row."""
        reader = asker()
        page = Page(reader.mcp.call("trellis_explore", "", ["callers"], 50, 0))
        said = [("boundHere", "boundHere"), ("noTarget", "noTarget"), ("pointsHere", "pointsHere"), ("pointsHere", "noTarget"),
                ("pointsElsewhere", "pointsElsewhere"), ("pointsElsewhere", "noTarget")]
        rows = {i: {"binding": tag, "group": group, "place": Place("a.rs", i, i + 1)} for i, (tag, group) in enumerate(said)}
        right = {"noTarget": 1, "pointsHere": 1, "pointsElsewhere": 1, "stale": 2}
        page.completeness.update(boundSites=1, unprovenSites=5, unprovenBindings=right)
        reader.answer("s", rows, {}, {}, {}, page.counts, 6)
        for wrong in ({**right, "stale": 1}, {**right, "noTarget": 3, "stale": 0}, {"noTarget": 5}):
            page.completeness.update(unprovenBindings=wrong)
            with self.subTest(wrong), self.assertRaisesRegex(Broken, "its unproven calls are"):
                reader.answer("s", rows, {}, {}, {}, page.counts, 6)

    def test_a_section_that_hides_the_rows_that_follow(self):
        """After the first page a call follows; after the second, only the producer's references do."""
        for offset in (0, 2):
            change = on(offset, lambda d: d.completeness.update(truncated=False))
            with self.subTest(offset), self.assertRaisesRegex(Broken, "says nothing follows"):
                asker(change).callers("s")

    def test_a_row_type_nobody_knows(self):
        with self.assertRaisesRegex(Broken, "unknown type"):
            asker(on(0, lambda d: d.rows[0].update(type="producer_call"))).callers("s")

    def test_every_page_is_of_the_function_asked_about(self):
        for offset in (0, 2, 4):
            with self.subTest(offset), self.assertRaisesRegex(Broken, "Explore answered for t"):
                asker(on(offset, lambda d: d.native["root"].update(symbolId="t"))).callers("s")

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

        reads = {"callers": [0, 2, 4], "declarations": [0]}
        ignored = set()
        for method, offsets in reads.items():
            aspect, limit, argument = ("declaration", 50, "a.rs") if method == "declarations" else ("callers", 2, "s")
            good = getattr(asker(), method)(argument)
            for offset in offsets:
                for path in leaves(Fake().call("trellis_explore", "", [aspect], limit, offset)):
                    def change(here, answer):
                        if here == offset:
                            put(answer, path)
                    try:
                        same = getattr(asker(change, aspect=aspect), method)(argument) == good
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
        self.assertEqual({field for _, summary, field in ignored if summary}, set())


class Declarations(unittest.TestCase):
    case = {"name": "a", "ask": "a.rs::a"}

    def test_it_is_the_one_in_the_sources(self):
        self.assertEqual(asker().declaration(self.case), ("s", Place("a.rs", 3, 4)))

    def test_another_one(self):
        for change in (lambda s: s["declaration"].update(nameRange={"start": 9, "end": 10}), lambda s: s["declaration"].update(nameRange=None),
                       lambda s: s.update(stableLookupKey="a.rs::b")):
            with self.subTest(change), self.assertRaisesRegex(Broken, "0 functions"):
                asker(on(0, lambda d: change(d.rows[1]["row"]["value"])), aspect="declaration").declaration(self.case)

    def test_two(self):
        reader = asker()
        reader.mcp.scopes = [*reader.mcp.scopes, scope("t", "a", 0, END)]
        with self.assertRaisesRegex(Broken, "2 functions"):
            reader.declaration(self.case)

    def test_every_page_of_a_file(self):
        reader = asker()
        reader.mcp.scopes, reader.mcp.most = [scope(f"{i:032x}", f"f{i}", 0, END) for i in range(40)], 3
        self.assertEqual(len(reader.scopes("a.rs")), 40)
        for what, change, message in (
                ("one cut", lambda d: d.rows.pop(), "a page of"), ("another total", lambda d: d.page.update(total=9), "its pages hold others"),
                ("one twice", lambda d: d.rows.__setitem__(1, d.rows[2]), "its pages hold others"),
                ("another file's", lambda d: d.rows[1]["row"]["document"].update(path="b.rs"), "not a declaration of it"),
                ("another kind of row", lambda d: d.rows[1].update(type="reference"), "not a declaration of it")):
            reader = asker(on(0, change), aspect="declaration")
            reader.mcp.most = 3 if what == "one cut" else 50
            reader.mcp.scopes = [*reader.mcp.scopes, scope("e", "e", 20, 30)]
            with self.subTest(what), self.assertRaisesRegex(Broken, message):
                reader.declarations("a.rs")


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
