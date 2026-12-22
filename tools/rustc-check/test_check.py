"""Reading an answer: every page, at one pin, from the bytes that were compiled."""

import hashlib
import unittest

import check
from compare import Broken, Place

TEXT = b"fn a() { x::f(); f() }\n"
BASIS = {"indexGeneration": "g", "indexRevision": 1}
DOCUMENT = {"document": {"path": "a.rs"}, "contentHash": hashlib.sha256(TEXT).hexdigest()}


def row(call, start, end):
    return {"callId": call, "doc": 0, "calleeRange": {"start": start, "end": end},
            "calleeText": TEXT[start:end].decode(), "bindingMatch": "boundHere"}


ROWS = [row("one", 9, 13), row("two", 17, 18)]


class Fake:
    """Serves ROWS and one reference, `limit` at a time, as both tools; `change` edits an answer."""

    def __init__(self, change=lambda offset, answer: None):
        self.change = change

    def call(self, tool, limit, offset, expectedBasis, **_):
        stream = [("incoming_call", r) for r in ROWS]
        stream += [("references", {"document": {"path": "a.rs"}, "range": {"start": 9, "end": 10}, "provenanceId": "p"})]
        page = stream[offset:offset + limit]
        after = offset + limit if offset + limit < len(stream) else None
        completeness = {"status": "partial", "truncated": after is not None, "boundSites": 2, "limits": [],
                        "unverifiedIncludes": 0, "gapCandidates": []}
        if tool == "trellis_explore":
            answer = {"basis": BASIS, "catchingUp": False, "data": {"sections": [{
                "rows": [{"type": t, "row": r} for t, r in page], "page": {"nextOffset": after, "total": len(stream)},
                "meta": {"native": {"documents": [DOCUMENT], "incoming": {"completeness": completeness}}}}]}}
        else:
            items = [r for t, r in page if t == "references"]
            answer = {"evidenceBasis": BASIS, "catchingUp": False, "data": {
                "documents": [DOCUMENT], "callers": [r for t, r in page if t == "incoming_call"],
                "references": {"items": items, "total": 1}, "completeness": completeness, "page": {"nextOffset": after}}}
        self.change(offset, answer)
        return answer


def asker(change=lambda offset, answer: None):
    fake = Fake(change)
    return check.Asker(fake, fake, BASIS, {"a.rs": TEXT})


class Pages(unittest.TestCase):
    def test_both_forms_agree(self):
        answer = asker().standalone("s")
        self.assertEqual([r["place"] for r in answer["rows"]], [Place("a.rs", 12, 13), Place("a.rs", 17, 18)])
        self.assertEqual(answer["references"], [Place("a.rs", 9, 10)])
        self.assertEqual(asker().explore("s"), answer)

    def broken(self, message, change):
        with self.assertRaisesRegex(Broken, message):
            asker(change).standalone("s")

    def test_a_cut_page(self):
        self.broken("counts 2 bound", lambda offset, a: offset or a["data"]["callers"].pop())

    def test_a_cut_reference(self):
        self.broken("counts 2 bound", lambda offset, a: a["data"]["references"].update(items=[]))

    def test_an_answer_that_stops_early(self):
        self.broken("counts 2 bound", lambda offset, a: a["data"]["page"].update(nextOffset=None))

    def test_a_repeated_row(self):
        self.broken("two pages", lambda offset, a: offset and a["data"]["callers"].append(ROWS[0]))

    def test_a_page_without_progress(self):
        self.broken("no progress", lambda offset, a: a["data"]["page"].update(nextOffset=offset))

    def test_another_pin(self):
        self.broken("not from the checked", lambda offset, a: offset and a.update(evidenceBasis={"indexRevision": 2}))

    def test_other_bytes(self):
        self.broken("other bytes", lambda offset, a: a["data"].update(documents=[{**DOCUMENT, "contentHash": "0"}]))

    def test_a_row_type_nobody_knows(self):
        def change(offset, answer):
            answer["data"]["sections"][0]["rows"][0]["type"] = "producer_call"
        with self.assertRaisesRegex(Broken, "unknown type"):
            asker(change).explore("s")


if __name__ == "__main__":
    unittest.main()
