"""The checker must be able to fail: each way an answer or its evidence can be wrong is caught."""

import copy
import hashlib
import json
import unittest

import compare
from compare import Broken, Place

SOURCE = b"""fn chosen() {}
fn other() {}
fn run() { chosen(); dup!(run); twice!(chosen()); inner() }
#[cfg(windows)] fn off() { chosen!() }
fn dead() { gone!(chosen()) }
"""
SOURCES = {"a.rs": SOURCE}


def at(text, word=None):
    return compare.find(SOURCES, "a.rs", [text, word] if word else [text], "test")


CHOSEN, OTHER = at("fn chosen", "chosen"), at("fn other", "other")
DIRECT, DUP, TWICE = at("{ chosen()", "chosen"), at("dup!(run)", "run"), at("twice!(chosen())", "chosen")
OFF = at("gone!(chosen())", "chosen")


def rows(test):
    """What the probe writes for SOURCE."""
    span = lambda place: [0, place.start, place.end]
    call = lambda target, place, **more: {"row": "call", "class": "function", "target": target, "dispatch": "", "to": None,
                                          "at": span(place), "body": None, "source": span(place), "via": [],
                                          "caller": "run", **more}
    out = [
        {"row": "context", "root": "a.rs", "test": test, "cfg": [], "types": ["rlib"]},
        {"row": "file", "id": 0, "path": "a.rs", "hash": "md5=" + hashlib.md5(SOURCE).hexdigest()},
        {"row": "def", "id": 1, "crate": "a", "path": "::chosen", "at": span(CHOSEN)},
        {"row": "def", "id": 2, "crate": "a", "path": "::other", "at": span(OTHER)},
        call(1, DUP), call(2, DUP), call(1, TWICE), call(1, TWICE),
        call(None if test else 1, DIRECT, **({"class": "value"} if test else {})),
        {"row": "unread", "why": "cfg", "file": 0, "name": "chosen", "at": [OFF.start]},
        {"row": "sealed"},
    ]
    return [json.dumps(row) for row in out]


EXPECTED = {"lib": {"root": "a.rs"}, "test": {"root": "a.rs", "test": True}}
CASE = {
    "name": "chosen", "ask": "a.rs::chosen", "uncompiled": [["gone!(chosen())"]],
    "calls": [{"at": ["{ chosen()", "chosen"], "in": ["lib"]}, ["dup!(run)", "run"],
              {"at": ["twice!(chosen())", "chosen"], "n": 2}],
}


def world(case=CASE, sides=(False, True)):
    led = compare.builds([compare.ledger(rows(t)) for t in sides], EXPECTED, str)
    return led, compare.truth(case, CHOSEN, led, SOURCES, str)


def judge(rows_, status="partial", candidates=(), unverified=0, references=(), limits=(), case=CASE):
    led, want = world(case)
    # The test build calls a local value at the first place, which a row can't say yet.
    answer = {"status": status, "limits": list(limits), "candidates": set(candidates), "unverified": unverified, "references": list(references),
              "rows": [{"place": p, "binding": b} for p, b in rows_]}
    return set(compare.judge(want, answer, led, SOURCES, str))


GOOD = [(DUP, "boundHere"), (TWICE, "boundHere"), (TWICE, "boundHere")]


class Answers(unittest.TestCase):
    def test_the_whole_answer_passes_but_for_the_build_a_row_cannot_name(self):
        self.assertEqual(judge(GOOD + [(DIRECT, "boundHere")]), {"wrong in test: a.rs:3 `chosen`"})

    def test_a_dropped_row(self):
        self.assertIn("missing: a.rs:3 `run`", judge(GOOD[1:]))

    def test_a_lost_duplicate_fails_whatever_the_status(self):
        # `dup!(run)` calls both functions, and the answer for one of them has no call.
        for status in ("partial", "textual", "complete"):
            self.assertIn("missing: a.rs:3 `run`", judge(GOOD[1:], status))
        self.assertIn("reference only: a.rs:3 `run`", judge(GOOD[1:], references=[DUP]))

    def test_a_row_cut_from_a_repeated_call(self):
        self.assertIn("1 of 2: a.rs:3 `chosen`", judge(GOOD[:2]))

    def test_a_duplicated_row(self):
        self.assertIn("extra: a.rs:3 `run`", judge(GOOD + GOOD[:1]))

    def test_a_mistargeted_row(self):
        inner = at("inner()", "inner")
        self.assertIn("wrong in lib, test: a.rs:3 `inner`", judge(GOOD + [(inner, "pointsHere")]))

    def test_a_row_of_the_wrong_class(self):
        self.assertIn("unbound: a.rs:3 `run`", judge([(DUP, "noTarget")] + GOOD[1:]))

    def test_complete_hides_a_missing_call(self):
        self.assertIn("false complete: a.rs:3 `run`", judge(GOOD[1:], "complete"))

    def test_complete_hides_code_no_build_compiled(self):
        off = "false complete: a.rs:5 `gone!(chosen())`"
        self.assertIn(off, judge(GOOD, "complete"))
        self.assertNotIn(off, judge(GOOD, "partial"))

    def test_textual_must_name_a_place_that_spells_the_name(self):
        off = "false textual: a.rs:5 `gone!(chosen())`"
        self.assertIn(off, judge(GOOD, "textual"))
        self.assertNotIn(off, judge(GOOD, "textual", candidates=["a.rs"]))
        self.assertNotIn(off, judge(GOOD, "textual", unverified=1))

    def test_a_stated_limit_excuses_the_status_and_not_the_missing_call(self):
        case = copy.deepcopy(CASE)
        case["calls"][1] = {"at": ["dup!(run)", "run"], "limit": "procMacros"}
        lost, false = "missing: a.rs:3 `run`", "false complete: a.rs:3 `run`"
        self.assertLessEqual({lost, false}, judge(GOOD[1:], "complete", case=case))
        found = judge(GOOD[1:], "complete", case=case, limits=["procMacros"])
        self.assertIn(lost, found)
        self.assertNotIn(false, found)
        self.assertIn("complete but for procMacros: a.rs:3 `run`", found)

    def test_a_dispatch_that_could_run_it(self):
        led, want = world()
        want["spots"] = [compare.Spot(DUP, {}, "dynamicDispatch")]
        answer = {"status": "complete", "limits": [], "candidates": set(), "unverified": 0, "references": [], "rows": []}
        self.assertEqual(list(compare.judge(want, answer, led, SOURCES, str)), ["false complete: a.rs:3 `run`"])
        answer["limits"] = ["dynamicDispatch"]
        self.assertEqual(list(compare.judge(want, answer, led, SOURCES, str)),
                         ["complete but for dynamicDispatch: a.rs:3 `run`"])

    def test_an_answer_that_is_no_longer_complete(self):
        self.assertIn("textual, where it was complete", judge(GOOD, "textual", case={**CASE, "complete": True}))

    def test_an_unknown_status(self):
        with self.assertRaises(Broken):
            judge(GOOD, "settled")

    def test_a_known_failure_must_flip(self):
        found = compare.collections.Counter(["a", "b"])
        self.assertEqual(compare.settle(found, compare.collections.Counter(["b", "c"])), (["a"], ["c"]))


class Evidence(unittest.TestCase):
    def test_an_unfinished_build(self):
        with self.assertRaisesRegex(Broken, "not sealed"):
            compare.ledger(rows(False)[:-1])

    def test_a_missing_build(self):
        with self.assertRaisesRegex(Broken, "no build for"):
            world(sides=(False,))

    def test_a_build_nobody_expected(self):
        led = compare.ledger([r.replace('"cfg": []', '"cfg": ["feature=\\"x\\""]') for r in rows(False)])
        with self.assertRaisesRegex(Broken, "isn't expected"):
            compare.builds([led], EXPECTED, str)

    def test_one_description_for_two_builds(self):
        first, second = compare.ledger(rows(False)), compare.ledger(rows(False))
        self.assertEqual(list(compare.builds([first, second], {"lib": EXPECTED["lib"]}, str)), ["lib"])
        second["call"].pop()
        with self.assertRaisesRegex(Broken, "different facts"):
            compare.builds([first, second], {"lib": EXPECTED["lib"]}, str)
        with self.assertRaisesRegex(Broken, "told apart"):
            compare.builds([first], {"a": EXPECTED["lib"], "b": EXPECTED["lib"]}, str)

    def test_a_file_no_build_loaded(self):
        led, _ = world()
        for build in led.values():
            build["file"][0]["path"] = "b.rs"
        with self.assertRaisesRegex(Broken, "no build compiles a.rs"):
            compare.truth(CASE, CHOSEN, led, SOURCES, str)

    def test_stale_evidence(self):
        led, _ = world()
        with self.assertRaisesRegex(Broken, "changed after"):
            compare.check_sources(led, {"a.rs": SOURCE + b"\n"}, str)

    def test_a_call_the_hand_written_answer_lacks(self):
        case = copy.deepcopy(CASE)
        case["calls"].pop()
        with self.assertRaisesRegex(Broken, "by hand"):
            world(case)

    def test_a_call_the_compiler_lacks(self):
        case = copy.deepcopy(CASE)
        case["calls"][0].pop("in")
        with self.assertRaisesRegex(Broken, "by hand"):
            world(case)

    def test_uncompiled_code_the_case_does_not_mention(self):
        case = {k: v for k, v in CASE.items() if k != "uncompiled"}
        with self.assertRaisesRegex(Broken, "no build compiles chosen"):
            world(case)

    def test_uncompiled_code_that_a_build_compiles(self):
        with self.assertRaisesRegex(Broken, "some build compiles"):
            world({**CASE, "uncompiled": [["gone!(chosen())"], ["dup!(run)"]]})

    def test_a_load_that_failed_is_not_one_load(self):
        led, _ = world()
        outer = {"b.rs": b"fn chosen() {}", **SOURCES}
        case = {"name": "outer", "ask": "b.rs::chosen", "unloaded": [{"file": "a.rs", "at": ["dup!(run)"]}],
                "dropped": [{"file": "a.rs", "at": ["gone!(chosen())"]}]}
        want = compare.truth(case, Place("b.rs", 3, 9), led, outer, str)
        answer = {"status": "complete", "limits": [], "candidates": set(), "unverified": 0, "references": [], "rows": []}
        self.assertEqual(list(compare.judge(want, answer, led, outer, str)), ["false complete: a.rs:3 `dup!(run)`"])
        with self.assertRaisesRegex(Broken, "a build loads a.rs"):
            compare.truth({**case, "ask": "a.rs::gone"}, OFF, led, outer, str)

    def test_two_functions_at_one_place(self):
        led = [compare.ledger(rows(t)) for t in (False, True)]
        led[0]["def"][3] = {**led[0]["def"][1], "id": 3, "path": "::again::chosen"}
        with self.assertRaisesRegex(Broken, "shares"):
            compare.truth(CASE, CHOSEN, compare.builds(led, EXPECTED, str), SOURCES, str)

    def test_an_empty_case(self):
        with self.assertRaisesRegex(Broken, "must expect something"):
            world({"name": "empty", "ask": "a.rs::chosen"})

    def test_an_ambiguous_place(self):
        with self.assertRaisesRegex(Broken, "occurs"):
            at("chosen()")


if __name__ == "__main__":
    unittest.main()
