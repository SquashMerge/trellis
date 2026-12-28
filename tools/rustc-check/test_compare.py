"""The checker must be able to fail. `WRONG` is every way the evidence for an answer can be wrong,
each applied to one world where nothing is; README.md lists the same ways."""

import collections
import copy
import hashlib
import json
from pathlib import Path
import re
import tomllib
import unittest

import compare
from compare import Broken, Place

SOURCE = b"""fn chosen() {}
fn other() {}
fn run() { chosen(); dup!(run); twice!(chosen()); inner(); a + b; x.slot() }
#[cfg(windows)] fn off() { gone!(chosen()) }
trait T { fn slot(); }
fn text() { say!("chosen") }
"""
MORE = b"fn main() { chosen() }\n"
GENERATED = b"chosen()\n"
MAIN = b'fn y() { include!(concat!(env!("OUT_DIR"), "/gen.rs")) }\n'


def at(text, word=None):
    return compare.find({"p/a.rs": SOURCE}, "p/a.rs", [text, word] if word else [text], "test")


CHOSEN, OTHER, SLOT = at("fn chosen", "chosen"), at("fn other", "other"), at("fn slot", "slot")
DIRECT, DUP, TWICE = at("{ chosen()", "chosen"), at("dup!(run)", "run"), at("twice!(chosen())", "chosen")
INNER, PLUS, DISPATCH = at("inner()", "inner"), at("a + b"), at("x.slot()", "slot")
OFF = at("gone!(chosen())", "chosen")
SAYS = at('"chosen"')
TOOLCHAIN = {"triple": "t", "rustc": "r", "cfg": {"unix", 'arch="a"'}, "unstable": {"ub_checks"}}
span = lambda place: [0, place.start, place.end]


def call(target, place, **more):
    return {"row": "call", "class": "function", "target": target, "to": None, "at": span(place), "source": span(place), **more}


def rows(test):
    """What the probe writes for SOURCE."""
    return [
        {"row": "context", "package": "p", "manifest": "p", "crate": "p", "root": "p/a.rs", "test": test, "triple": "t", "rustc": "r",
         "cfg": ["unix", 'arch="a"', "ub_checks", *(["test"] if test else [])], "types": ["executable" if test else "rlib"]},
        {"row": "file", "id": 0, "path": "p/a.rs", "hash": "md5=" + hashlib.md5(SOURCE).hexdigest()},
        {"row": "file", "id": 1, "path": "/sysroot/core.rs", "hash": "md5=0"},
        {"row": "def", "id": 1, "crate": "p", "path": "::chosen", "at": span(CHOSEN)},
        {"row": "def", "id": 2, "crate": "p", "path": "::other", "at": span(OTHER)},
        {"row": "def", "id": 3, "crate": "core", "path": "::Add::add", "at": [1, 5, 8]},
        {"row": "def", "id": 4, "crate": "p", "path": "::T::slot", "at": span(SLOT)},
        {"row": "impl", "slot": 3, "item": 1},
        call(1, DIRECT), call(1, DUP), call(2, DUP), call(1, TWICE), call(1, TWICE),
        call(3, PLUS, **{"class": "implicit", "to": 1, "at": None}),
        call(4, DISPATCH, **{"class": "slot"}),
        call(None, INNER, **{"class": "value"}),
        {"row": "trigger", "at": span(at("dup!(run)")), "macro": "dup!", "cfg": False},
        {"row": "unread", "file": 0, "name": "gone", "at": [OFF.start - 6]},
        {"row": "unread", "file": 0, "name": "chosen", "at": [OFF.start]},
        {"row": "sealed"},
    ]


BOUND = [DIRECT, DUP, TWICE, TWICE]


class World:
    """One case with all its evidence, right in every part. A test changes a part."""

    def __init__(self):
        self.ledgers = [rows(False), rows(True)]
        self.contexts = {"lib": {"root": "p/a.rs"}, "test": {"root": "p/a.rs", "test": True}}
        self.sources = {"p/a.rs": SOURCE, "p/b.rs": MORE, "OUT_DIR/gen.rs": GENERATED, "p/main.rs": MAIN}
        self.case = {
            "name": "chosen", "ask": "p/a.rs::chosen", "uncompiled": [["gone!(chosen())"]], "implicit": [["a + b"]],
            "calls": [["{ chosen()", "chosen"], ["dup!(run)", "run"], {"at": ["twice!(chosen())", "chosen"], "n": 2}]}
        self.answer = {"status": "gaps", "limits": ["implicitCalls"], "candidates": [], "gaps": [], "references": [], "uses": [],
                       "rows": [{"place": p, "binding": "boundHere"} for p in BOUND]}

    def first(self, kind, build=0, **match):
        return next(r for r in self.ledgers[build] if r["row"] == kind and all(r[k] == v for k, v in match.items()))

    def all(self, change):
        for build in self.ledgers:
            change(build)

    def rows(self, *rows):
        self.answer["rows"] += [{"place": p, "binding": b} for p, b in rows]

    def without(self, place, n=1):
        for _ in range(n):
            self.answer["rows"].remove({"place": place, "binding": "boundHere"})

    def truth(self):
        ledgers = [compare.ledger(map(json.dumps, r)) for r in self.ledgers]
        by_build = compare.builds(ledgers, self.contexts, str, TOOLCHAIN)
        compare.check_sources(by_build, self.sources, str)
        return by_build, compare.truth(self.case, compare.declared(self.case, self.sources), by_build, self.sources, str)

    def found(self):
        by_build, want = self.truth()
        return set(compare.judge(want, self.answer, by_build, self.sources, str))


def outcome(change=lambda w: None):
    """The findings of a changed world, or what makes it prove nothing."""
    world = World()
    change(world)
    try:
        return world.found()
    except Broken as problem:
        return f"broken: {problem}"


def do(*steps):
    """A change that takes several steps, written as lambdas."""
    return lambda w: [step(w) for step in steps]


def differ(w):
    """One call fewer in the test build, at the place with two."""
    w.ledgers[1].remove(call(1, TWICE))
    w.case["calls"][2] = {"at": ["twice!(chosen())", "chosen"], "n": 1}
    w.case["calls"].append({"at": ["twice!(chosen())", "chosen"], "n": 1, "in": ["lib"]})


def shadow(w):
    """The test build calls a closure where the library calls the function."""
    w.ledgers[1].remove(call(1, DIRECT))
    w.case["calls"][0] = {"at": ["{ chosen()", "chosen"], "in": ["lib"]}


def slots(w):
    """The case asks about the trait's own declaration, which one call can't look past."""
    w.case = {"name": "slot", "ask": "p/a.rs::T::slot", "calls": [["x.slot()", "slot"]]}
    w.answer["rows"] = [{"place": DISPATCH, "binding": "boundHere"}]


def literal(w):
    """A macro calls the function that a string names."""
    w.all(lambda b: b.insert(-1, call(1, SAYS, at=None)))
    w.case["calls"].append(['"chosen"'])
    w.case["literals"] = [{"at": ['"chosen"'], "region": "macro"}]


def through(w):
    """Asks about an implementation of the trait method that the same call could run."""
    w.all(lambda b: b.insert(-1, {"row": "impl", "slot": 4, "item": 2}))
    w.case = {"name": "other", "ask": "p/a.rs::other", "calls": [["dup!(run)", "run"]], "dispatch": [["x.slot()", "slot"]]}
    w.answer["rows"] = [{"place": DUP, "binding": "boundHere"}]


def status(value):
    return lambda w: w.answer.update(status=value)


def generated(w):
    """A build compiles generated code that calls the function."""
    w.all(lambda b: (b.insert(3, {"row": "file", "id": 2, "path": "OUT_DIR/gen.rs", "hash": "md5=" + hashlib.md5(GENERATED).hexdigest()}),
                     b.insert(-1, call(1, OTHER, at=[2, 0, 6]))))
    w.case["calls"].append({"file": "OUT_DIR/gen.rs", "at": ["chosen()", "chosen"]})
    w.rows((OFF, "noTarget"))
    w.answer["status"] = "listed"


use = lambda place, kind: lambda w: w.answer["uses"].append({"place": place, "use": kind})
gap = lambda path, cause: lambda w: w.answer["gaps"].append((path, 1, cause, None))
candidate = lambda path, line, cause="literal", region="macro": lambda w: w.answer["candidates"].append((path, line, cause, region))
off, string = "p/a.rs:4 `gone!(chosen())`", 'p/a.rs:6 `"chosen"`'
direct, dup, twice, inner = "p/a.rs:3:12 `chosen`", "p/a.rs:3:27 `run`", "p/a.rs:3:40 `chosen`", "p/a.rs:3 `inner`"
context = lambda **change: lambda w: w.first("context").update(change)

# way: [(what is wrong, the change, the finding or the message it must give)]
WRONG = {
    "missing": [
        ("a row", lambda w: w.without(DUP), f"missing: {dup}"),
        ("one of two rows", lambda w: w.without(TWICE), f"1 of 2: {twice}"),
        ("a row, with only a reference there", do(lambda w: w.without(DUP), lambda w: w.answer["references"].append(DUP)),
         f"reference only: {dup}"),
        ("a row, with only another use there", do(lambda w: w.without(DUP), use(DUP, "reference")), f"use only (reference): {dup}"),
        ("the same as a call, under `complete`", do(lambda w: w.without(DUP), use(DUP, "call"), status("complete")), f"false complete: {dup}"),
        ("a row, under `complete`", do(lambda w: w.without(DUP), status("complete")), f"false complete: {dup}"),
        ("a compiled call the case has", lambda w: w.all(lambda b: b.remove(call(1, DUP))), "broken: .*by hand"),
        ("a call the compiler has", lambda w: w.case["calls"].pop(), "broken: .*by hand"),
        ("a declaration in every build", lambda w: (w.sources.update({"p/b.rs": b"fn lost() {}"}), w.case.clear(), w.case.update(
            name="lost", ask="p/b.rs::lost", nothing="never compiled")), "broken: .*no build has a function"),
        ("the seal", lambda w: w.ledgers[0].pop(), "broken: .*not sealed"),
        ("the context", lambda w: w.ledgers[0].pop(0), "broken: .*no context"),
        ("every row", lambda w: w.ledgers[0].clear(), "broken: .*no context"),
        ("a field", lambda w: w.first("call").pop("source"), "broken: .*without"),
        ("a definition a call names", lambda w: w.ledgers[0].remove(w.first("def", id=2)), "broken: .*no def 2"),
        ("a file a place names", lambda w: w.ledgers[0].remove(w.first("file", id=1)), "broken: .*no file 1"),
        ("a call's target", lambda w: w.first("call", target=2).update(target=None), "broken: .*didn't resolve"),
        ("a call's place", lambda w: w.first("call", target=1).update(at=None, source=None), "broken: .*without a place"),
        ("the expectation", lambda w: w.case.clear() or w.case.update(name="x", ask="p/a.rs::chosen"), "broken: .*must expect something"),
    ],
    "extra": [
        ("a row where nothing is called", lambda w: w.rows((OTHER, "boundHere")), "wrong in lib, test: p/a.rs:2 `other`"),
        ("a row in code no build compiled", lambda w: w.rows((OFF, "boundHere")), f"uncheckable: p/a.rs:4 `chosen`"),
        ("the same, under `complete`", do(lambda w: w.rows((OFF, "boundHere")), status("complete")), f"false complete: {off}"),
        ("a row in a file no build loaded", lambda w: w.rows((Place("p/b.rs", 12, 18), "boundHere")), "uncheckable: p/b.rs:1 `chosen`"),
        ("a hint in code no build compiled", lambda w: w.rows((OFF, "pointsHere")), "uncheckable hint: p/a.rs:4 `chosen`"),
        ("a producer call where no build calls it", lambda w: w.rows((INNER, "producerCall")), f"wrong producer call: {inner}"),
        ("a producer call in code no build compiled", lambda w: w.rows((OFF, "producerCall")), f"wrong producer call: {off}".replace("gone!(chosen())", "chosen")),
        ("another use as a call, where no build calls it", use(INNER, "call"), f"wrong use in lib, test: {inner}"),
        ("another use as a call, in code no build compiled", use(OFF, "call"), "uncheckable use: p/a.rs:4 `chosen`"),
        ("a candidate of another name", lambda w: w.rows((OTHER, "noTarget")), "another name: p/a.rs:2 `other`"),
        ("a compiled call", lambda w: w.all(lambda b: b.insert(-1, call(1, INNER))), "broken: .*by hand"),
        ("an expectation nothing meets", lambda w: w.case.update(nothing="no call"), "broken: .*must expect something"),
        ("a field in a case", lambda w: w.case.update(call=[]), "broken: .*unknown fields"),
        ("a field in a place", lambda w: w.case["calls"].append({"at": ["a + b"], "limits": "x"}), "broken: .*unknown fields"),
        ("a kind of row", lambda w: w.ledgers[0].insert(1, {"row": "calls"}), "broken: .*unknown row"),
    ],
    "duplicated": [
        ("a proven row", lambda w: w.rows((DUP, "boundHere")), f"extra: {dup}"),
        ("an unproven row", lambda w: w.rows((OFF, "noTarget"), (OFF, "noTarget")), "repeated: p/a.rs:4 `chosen`"),
        ("a call, as two kinds of row", lambda w: w.rows((DUP, "noTarget")), f"repeated: {dup}"),
        ("a file ID", lambda w: w.first("file", id=1).update(id=0), "broken: .*two file rows"),
        ("a definition ID", lambda w: w.first("def", id=2).update(id=1), "broken: .*two def rows"),
        ("a ledger", lambda w: w.ledgers.append(rows(False)), "broken: 2 ledgers for lib"),
        ("the context row", lambda w: w.ledgers[0].insert(1, w.ledgers[0][0]), "broken: .*unknown row"),
        ("the seal", lambda w: w.ledgers[0].insert(1, {"row": "sealed"}), "broken: .*not sealed"),
        ("a place in the case", lambda w: w.case["calls"].append(["{ chosen()", "chosen"]), "broken: .*by hand"),
        ("an identity", lambda w: w.contexts.update(again={"root": "p/a.rs"}), "broken: .*told apart"),
    ],
    "wrong target": [
        ("a row for another call", do(lambda w: w.without(DIRECT), lambda w: w.rows((INNER, "boundHere"))), f"wrong in lib, test: {inner}"),
        ("the same, unproven", lambda w: w.rows((INNER, "pointsHere")), f"wrong hint in lib, test: {inner}"),
        ("a compiled call's", lambda w: w.first("call", target=1).update(target=2), "broken: .*by hand"),
        ("another function at the same place", lambda w: w.ledgers[0].insert(4, {"row": "def", "id": 9, "crate": "p", "path": "::again::chosen", "at": span(CHOSEN)}), "broken: .*`shares`"),
        ("a pair the case doesn't have", lambda w: w.case.update(shares=["other"]), "broken: .*`shares`"),
    ],
    "wrong build": [
        ("a row right in one build only", shadow, f"wrong in test: {direct}"),
        ("another use as a call, right in one build only", do(shadow, lambda w: w.without(DIRECT), use(DIRECT, "call")), f"wrong use in test: {direct}"),
        ("one count for builds that differ", do(differ, status("complete")), f"builds differ (lib 2, test 1): {twice}"),
        ("the same, below `complete`", differ, f"builds differ (lib 2, test 1): {twice}"),
        ("a missing one", lambda w: w.ledgers.pop(), "broken: 0 ledgers for test"),
        ("no builds", lambda w: (w.ledgers.clear(), w.contexts.clear()), "broken: no expected build"),
        ("an unexpected feature", context(cfg=["unix", 'arch="a"', 'feature="x"']), "broken: .*isn't expected"),
        ("a feature that is off", lambda w: w.contexts["lib"].update(features=["x"]), "broken: .*isn't expected"),
        ("another package", context(package="q"), "broken: .*isn't expected"),
        ("another crate", context(crate="q"), "broken: .*isn't expected"),
        ("another root", context(root="p/b.rs"), "broken: .*isn't expected"),
        ("another directory", context(manifest="q"), "broken: .*built from"),
        ("another triple", context(triple="u"), "broken: .*compiled for u"),
        ("another compiler", context(rustc="s"), "broken: .*by s"),
        ("another cfg", context(cfg=["unix", 'arch="a"', "loom"]), "broken: .*other cfgs"),
        ("a second value for a cfg", context(cfg=["unix", 'arch="a"', 'arch="b"']), "broken: .*other cfgs"),
        ("a missing cfg", context(cfg=[]), "broken: .*other cfgs"),
        ("two sets of facts for one", do(lambda w: w.contexts["lib"].update(repeats=2), lambda w: w.ledgers.append(rows(False)),
                                         lambda w: w.ledgers[2].remove(call(2, DUP))), "broken: .*different facts"),
        ("a repeat that didn't come", lambda w: w.contexts["lib"].update(repeats=2), "broken: 1 ledgers for lib"),
        ("a field in an identity", lambda w: w.contexts["lib"].update(feature=[]), "broken: unknown fields"),
    ],
    "wrong role": [
        ("the test build as the library", context(test=True), "broken: .*isn't expected"),
        ("another crate type", context(types=["procmacro"]), "broken: .*isn't expected"),
        ("a library with `cfg(test)`", context(cfg=["unix", 'arch="a"', "test"]), "broken: .*other cfgs"),
    ],
    "wrong class": [
        ("a hint for a proven call", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "pointsHere"))), f"unproven: {dup}"),
        ("the same, under `complete`", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "pointsHere")), status("complete")),
         f"false complete: {dup}"),
        ("a call as a producer call", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "producerCall"))), f"producer call: {dup}"),
        ("the same, under `complete`", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "producerCall")), status("complete")), f"false complete: {dup}"),
        ("a call without a target", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "noTarget"))), f"unbound: {dup}"),
        ("a call of another function", do(lambda w: w.without(DUP), lambda w: w.rows((DUP, "pointsElsewhere"))), f"points elsewhere: {dup}"),
        ("an unknown binding", lambda w: w.rows((DUP, "settled")), "broken: .*binding 'settled'"),
        ("an operator as a call", lambda w: w.case["calls"].append(w.case.pop("implicit")[0]), "broken: .*by hand"),
        ("a call as an operator", lambda w: w.first("call", target=1).update({"class": "implicit"}), "broken: .*by hand"),
        ("a call as a value", lambda w: w.first("call", target=1).update({"class": "value"}), "broken: .*by hand"),
        ("a call as a constructor", lambda w: w.first("call", target=1).update({"class": "constructor"}), "broken: .*by hand"),
        ("an unknown class", lambda w: w.first("call").update({"class": "macro"}), "broken: .*unknown class"),
        ("a call of the trait's method, left out", do(slots, lambda w: w.case.update(calls=[], nothing="none")), "broken: .*by hand"),
        ("one resolved to an implementation", do(slots, lambda w: w.first("call", target=4).update(to=2)), "broken: .*by hand"),
        ("a call it could run, as a call of it", do(through, lambda w: w.case["calls"].append(w.case.pop("dispatch")[0])), "broken: .*by hand"),
        ("an implementation of another slot", do(through, lambda w: w.first("impl", slot=4).update(slot=3)), "broken: .*by hand"),
    ],
    "wrong file": [
        ("other bytes than were compiled", lambda w: w.sources.update({"p/a.rs": SOURCE + b"\n"}), "broken: .*changed after"),
        ("no bytes to compare", lambda w: w.first("file", id=1).update(path="p/lost.rs"), "broken: .*no bytes"),
        ("no hash", lambda w: w.first("file", id=0).update(hash="0"), "broken: .*changed after"),
        ("a build that read nothing", lambda w: w.ledgers.__setitem__(0, [rows(False)[0], {"row": "sealed"}]), "broken: .*empty ledger"),
        ("a call in one no build compiles", lambda w: w.case["calls"].append({"file": "p/b.rs", "at": ["chosen()", "chosen"]}),
         "broken: .*no build compiles p/b.rs"),
        ("one that isn't there", lambda w: w.case["calls"].append({"file": "p/c.rs", "at": ["x"]}), "broken: .*no file"),
        ("a place that isn't one place", lambda w: w.case["calls"].append(["chosen()", "chosen"]), "broken: .*occurs"),
        ("a name that isn't at its place", lambda w: w.case["calls"].append(["a + b", "c"]), "broken: .*isn't in"),
        ("a backward range", lambda w: w.first("call").update(at=[0, 9, 3]), "broken: .*ends before"),
        ("a declaration that isn't one place", lambda w: w.case.update(ask="p/a.rs::chose"), "broken: .*0 functions"),
    ],
    "wrong or absent disclosure": [
        ("`complete` over code no build compiled", status("complete"), f"false complete: {off}"),
        ("`complete` under a stated limit", status("complete"), "complete but for implicitCalls: p/a.rs:3 `a + b`"),
        ("`complete` without the limit", do(status("complete"), lambda w: w.answer.update(limits=[])), "false complete: p/a.rs:3 `a + b`"),
        ("`complete` over a call that could run it", do(through, status("complete")), "false complete: p/a.rs:3 `slot`"),
        ("`listed` that doesn't name the place", status("listed"), f"false listed: {off}"),
        ("`listed` that names an include elsewhere", do(status("listed"), gap("p/main.rs", "unverifiedInclude")), f"false listed: {off}"),
        ("`listed` that names another file", do(status("listed"), candidate("p/b.rs", 1)),
         f"false listed: {off}"),
        ("`listed` that names a line without the name",
         do(status("listed"), candidate("p/a.rs", 2)), f"false listed: {off}"),
        ("`listed` that gives another cause",
         do(status("listed"), candidate("p/a.rs", 4, "alias")), f"false listed: {off}"),
        ("`listed` that calls code a literal", do(status("listed"), candidate("p/a.rs", 4)), f"false listed: {off}"),
        ("`listed` that names a literal's line for code", do(literal, status("listed"), candidate("p/a.rs", 6)), f"false listed: {off}"),
        ("`listed` that gives a literal another region", do(literal, status("listed"), candidate("p/a.rs", 6, region="attribute")), f"false listed: {string}"),
        ("`listed` that gives it another line", do(literal, status("listed"), candidate("p/a.rs", 4)), f"false listed: {string}"),
        ("code as a literal", lambda w: w.case.update(literals=[{"at": ["gone!(chosen())"], "region": "macro"}]), "broken: .*no string literal"),
        ("a literal without the name", lambda w: (w.sources.update({"p/b.rs": b'"chosen2"'}), w.case.update(
            literals=[{"file": "p/b.rs", "at": ['"chosen2"'], "region": "macro"}])), "broken: .*no string literal"),
        ("`listed` with a proof of what no build compiled", do(status("listed"), lambda w: w.rows((OFF, "boundHere"))), f"false listed: {off}"),
        ("`listed` without a call that spells the name", do(lambda w: w.without(DIRECT), status("listed")), f"false listed: {direct}"),
        ("`listed` over generated code", generated, "false listed: OUT_DIR/gen.rs:1 `chosen`"),
        ("`listed` that names another include", do(generated, gap("p/a.rs", "unverifiedInclude")), "false listed: OUT_DIR/gen.rs:1 `chosen`"),
        ("a status that was right", lambda w: w.case.update(complete=True), "gaps, where it was complete"),
        ("an unknown status", status("settled"), "broken: .*status 'settled'"),
        ("uncompiled code the case leaves out", lambda w: w.case.pop("uncompiled"), "broken: .*no build compiles chosen"),
        ("compiled code as uncompiled", lambda w: w.case["uncompiled"].append(["dup!(run)"]), "broken: .*some build compiles"),
        ("a compiled call beside uncompiled names", lambda w: w.case.update(uncompiled=[["gone!(chosen())"], ["dup!(run); twice!(chosen())"]]),
         "broken: .*some build compiles"),
        ("a token kept by no macro", lambda w: w.case["uncompiled"].append({"at": ["dup!(run)"], "kept": True}), "broken: .*keeps chosen"),
        ("a loaded file as unloaded", lambda w: w.case.update(unloaded=[["dup!(run)", "run"]]), "broken: .*a build loads"),
        ("a dropped name that isn't", lambda w: w.case.update(dropped=[["dup!(run)"]]), "broken: .*doesn't drop"),
    ],
}


def by_build(w):
    """The library resolves `x.slot()` to this trait's method; the test build, to another trait's."""
    w.first("call", 0, target=4).update(to=2)
    w.first("call", 1, target=4).update(target=3, to=2)
    w.case = {"name": "slot", "ask": "p/a.rs::T::slot", "resolved": [{"at": ["x.slot()", "slot"], "in": ["lib"]}]}
    w.answer["rows"] = [{"place": DISPATCH, "binding": "boundHere"}]


def resolved_twice(w):
    """Both builds resolve it, and the library has two such calls at the place."""
    for b in (0, 1):
        w.first("call", b, target=4).update(to=2)
    w.ledgers[0].insert(-1, call(4, DISPATCH, **{"class": "slot", "to": 2}))
    w.case = {"name": "slot", "ask": "p/a.rs::T::slot", "resolved": [
        ["x.slot()", "slot"], {"at": ["x.slot()", "slot"], "in": ["lib"]}]}
    w.answer["rows"] = [{"place": DISPATCH, "binding": "boundHere"}] * 2


def half_dispatch(w):
    """One token calls the function in the library, and in the test build only could."""
    through(w)
    w.first("call", 0, target=4).update(to=2)
    w.case["calls"].append({"at": ["x.slot()", "slot"], "in": ["lib"]})
    w.case["dispatch"] = [{"at": ["x.slot()", "slot"], "in": ["test"]}]
    w.rows((DISPATCH, "boundHere"))


def two_loads(w):
    """The library loads the file twice, and only one load leaves `inner` out."""
    again = {**w.first("file", id=0), "id": 7}
    w.ledgers[0].insert(1, again)
    for name, at in (("inner", INNER.start), ("gone", OFF.start - 6), ("chosen", OFF.start)):
        w.ledgers[0].insert(-1, {"row": "unread", "file": 7, "name": name, "at": [at]})
    w.ledgers[1].insert(-1, {"row": "unread", "file": 0, "name": "inner", "at": [INNER.start]})
    w.rows((INNER, "boundHere"))


def both_unproven(w):
    """The two calls at one place are listed, without proof and in different ways."""
    w.without(TWICE, 2)
    w.rows((TWICE, "pointsHere"), (TWICE, "noTarget"))


# Each step that folds several values into one: [(what is folded, a case where the values differ, what shows it)]
FOLDS = {
    "counts of several builds, at one place": [
        ("two calls and one", do(differ, status("complete")), f"builds differ (lib 2, test 1): {twice}"),
        ("a call and none", shadow, f"wrong in test: {direct}")],
    "resolved trait calls of several builds": [
        ("this trait's and another's", by_build, "wrong in test: p/a.rs:3 `slot`"),
        ("two and one", resolved_twice, "builds differ (lib 2, test 1): p/a.rs:3 `slot`"),
        ("two and one, by one row too many", do(resolved_twice, lambda w: w.rows((DISPATCH, "boundHere"))), "extra: p/a.rs:3 `slot`")],
    "relations of one place": [
        ("a call in one build and a dispatch in the other", half_dispatch, "wrong in test: p/a.rs:3 `slot`"),
        ("the same, under `complete`", do(half_dispatch, status("complete")), "false complete: p/a.rs:3 `slot`")],
    "names that no build holds": [
        ("one that only the library leaves out", lambda w: (w.ledgers[0].insert(-1, {"row": "unread", "file": 0, "name": "inner", "at": [INNER.start]}),
         w.case.update(uncompiled=[["gone!(chosen())"], ["inner"]])), "broken: .*some build compiles"),
        ("a macro that a `cfg` can cut in the library only", lambda w: (w.first("trigger").update(at=span(at("gone!(chosen())")), cfg=True),
         w.first("trigger", 1).update(at=span(at("gone!(chosen())"))), w.all(lambda b: b.remove(next(r for r in b if r.get("name") == "chosen"))),
         w.case.update(uncompiled=[{"at": ["gone!(chosen())"], "kept": True}])), "broken: .*keeps chosen")],
    "loads of one file in a build": [
        ("one that leaves the name out and one that doesn't", two_loads, f"wrong in lib: {inner}")],
    "uses of the name in one range": [
        ("a compiled one and a dropped one", lambda w: w.case.update(uncompiled=[["{ chosen(); dup!(run); twice!(chosen()); inner(); a + b; x.slot() }\n#[cfg(windows)] fn off() { gone!(chosen()) }"]]),
         "broken: .*some build compiles"),
        ("the same, as dropped", lambda w: (w.case.pop("uncompiled"), w.case.update(
            dropped=[["twice!(chosen()); inner(); a + b; x.slot() }\n#[cfg(windows)] fn off() { gone!(chosen())"]])), "broken: .*doesn't drop"),
        ("one that is listed and one that isn't", do(
            lambda w: w.sources.update({"p/b.rs": b"off!(chosen(), chosen())"}), lambda w: w.case["uncompiled"].append({"file": "p/b.rs", "at": ["off!(chosen(), chosen())"]}),
            lambda w: w.rows((OFF, "noTarget"), (Place("p/b.rs", 5, 11), "noTarget")), status("listed")), "false listed: p/b.rs:1 `off!(chosen(), chosen())`")],
    "functions at one declaration": [
        ("two in one build", lambda w: w.ledgers[0].insert(4, {"row": "def", "id": 9, "crate": "p", "path": "::chosen", "at": span(CHOSEN)}), "broken: .*`shares`"),
        ("one in each build", lambda w: w.first("def", 1, id=1).update(path="::again::chosen"), "broken: .*`shares`")],
    "limits of one place": [
        ("one for each build", lambda w: w.case.update(calls=[
            {"at": ["{ chosen()", "chosen"], "in": ["lib"], "limit": "aliases"}, {"at": ["{ chosen()", "chosen"], "in": ["test"]}, *w.case["calls"][1:]]),
         "broken: .*two limits")],
    "ledgers of one build": [
        ("two that differ in a call", do(lambda w: w.contexts["lib"].update(repeats=2), lambda w: w.ledgers.append(rows(False)),
                                         lambda w: w.ledgers[2].remove(call(2, DUP))), "broken: .*different facts")],
    "a build's `cfg`s, as a set": [
        ("two values for one name", context(cfg=["unix", 'arch="a"', 'arch="b"']), "broken: .*other cfgs")],
    "rows at one place, as counts": [
        ("one for two calls", lambda w: w.without(TWICE), f"1 of 2: {twice}"),
        ("two bindings", both_unproven, f"unproven, unbound: {twice}"),
        ("a proven one and another", do(lambda w: w.without(TWICE), lambda w: w.rows((TWICE, "pointsElsewhere"))), f"1 of 2, points elsewhere: {twice}")],
    "literals of one document, as one candidate": [
        ("a literal and code", do(literal, status("listed"), candidate("p/a.rs", 6)), f"false listed: {off}")],
    "places on one line, as one finding": [
        ("the first lost", lambda w: w.without(DIRECT), f"missing: {direct}"),
        ("the second lost", lambda w: w.without(TWICE, 2), f"missing: {twice}")],
}


class MadeCalls(unittest.TestCase):
    """A producer call that no source text names (#1690) is at what expanded, and rustc's call can be at another place."""

    def found(self, made, inside=None):
        def change(world):
            world.without(DIRECT)
            world.answer["rows"].append({"place": SAYS, "binding": "producerCall", "made": {"at": made, "for": inside}})
        return outcome(change)

    def test_it_stands_for_the_calls_that_the_macro_makes(self):
        body = Place("p/a.rs", DIRECT.start - 2, DIRECT.end + 2)
        listed = {f"producer call: p/a.rs:3:12 `chosen`"}
        wrong = {"missing: p/a.rs:3:12 `chosen`", 'wrong producer call: p/a.rs:6 `"chosen"`'}
        self.assertEqual(self.found(DIRECT), listed)
        # A derive also takes names from its item's attributes. A macro only makes a call at itself.
        self.assertEqual(self.found(OTHER, body), listed)
        self.assertEqual(self.found(body), wrong)
        # A call that no build makes, or that is implicit, bears nothing out.
        for nothing in (INNER, OFF, PLUS):
            self.assertEqual(self.found(nothing), wrong)

    def test_an_include_is_of_one_file(self):
        """Not of another with the same name, or whose name ends the same."""
        names = ("p/left/gen.rs", "p/right/gen.rs", "p/gen.rs", "OUT_DIR/gen.rs")
        spots = [compare.Spot(Place(file, 0, 6), {"lib": 1}, None) for file in names]
        for text, file in (('"left/gen.rs"', "p/left/gen.rs"), ('"../p/right/gen.rs"', "p/right/gen.rs"), ('"gen.rs"', "p/gen.rs"), ('"not_gen.rs"', None),
                           ('concat!(env!("OUT_DIR"), "/gen.rs")', "OUT_DIR/gen.rs"), ('concat!(env!("OUT_DIR"), "/x/gen.rs")', None)):
            source = f"include!({text})".encode()
            row = {"made": {"at": Place("p/a.rs", 0, len(source)), "for": None}}
            found = compare.made_calls(row, {"spots": spots, "resolved": {}}, {"p/a.rs": source, **dict.fromkeys(names, GENERATED)})
            with self.subTest(text):
                self.assertEqual([p.file for p in found], [file] if file else [])

    def test_an_expansion_is_the_compiler_s(self):
        led = compare.ledger(map(json.dumps, rows(False)))
        self.assertEqual(compare.expansions([led], str), {at("dup!(run)"): {"dup!"}})

    def test_an_include_stands_for_the_calls_of_its_file(self):
        sources = {"p/main.rs": MAIN, "OUT_DIR/gen.rs": GENERATED, "OUT_DIR/other.rs": GENERATED}
        spots = [compare.Spot(Place(file, 0, 6), {"lib": 1}, None) for file in ("OUT_DIR/gen.rs", "OUT_DIR/other.rs", "p/main.rs")]
        start = MAIN.index(b"include!")
        row = {"made": {"at": Place("p/main.rs", start, MAIN.index(b" }")), "for": None}}
        self.assertEqual(compare.made_calls(row, {"spots": spots, "resolved": {}}, sources), [spots[0].place])


class Callers(unittest.TestCase):
    """Who makes a call: the fixtures' own cases, and their own bytes."""

    def by_hand(self):
        for path in sorted((Path(__file__).parent / "fixtures").glob("*/cases.toml")):
            sources = {str(p.relative_to(path.parent))[:-3]: p.read_bytes() for p in path.parent.rglob("*.in")}
            for case in tomllib.loads(path.read_text())["case"]:
                if want := compare.callers(case, case["ask"].split("::")[0], sources):
                    yield case, sources, want

    def test_an_outer_one_is_wrong(self):
        kinds = set()
        for case, sources, want in self.by_hand():
            row = lambda place, kind, around: {"rows": [{"place": place, "caller": {
                "kind": kind, "start": around.start, "end": around.end, "plain": kind == "function"}}]}
            for place, (kind, around) in want.items():
                kinds.add(kind)
                self.assertFalse(compare.judge_callers(want, row(place, kind, around), sources))
                whole = Place(place.file, 0, len(sources[place.file]))
                for other in (("function", Place(place.file, around.start - 1, around.end)), ("function", around), ("module", whole), ("method", around)):
                    if other != (kind, around):
                        with self.subTest(case=case["name"], place=place, other=other):
                            self.assertRegex("".join(compare.judge_callers(want, row(place, *other), sources)), "^wrong caller")
        self.assertEqual(kinds, {"anonymousFunction", "function", "implementation", "method", "module", "namespace"})

    def test_the_closure_s_function_is_not_the_caller(self):
        [(case, sources, want)] = [x for x in self.by_hand() if x[0]["name"] == "relations/function"]
        file = "relations/src/lib.rs"
        place = compare.find(sources, file, ["settled() + 1", "settled"], "")
        outer = compare.find(sources, file, ["pub fn in_closure() -> i32 {\n    let run = || settled() + 1;\n    run()\n}"], "")
        answer = {"rows": [{"place": place, "binding": "boundHere", "caller": {"kind": "function", "start": outer.start, "end": outer.end, "plain": True}}]}
        self.assertEqual(len(compare.judge_callers(want, answer, sources)), 1)

    def test_an_entry_must_be_around_its_call(self):
        sources = {"p/a.rs": SOURCE}
        for entry in ({"kind": "function"}, {"kind": "variable", "text": SOURCE.decode()}, {"kind": "function", "text": "fn text()"}, {"kind": "module", "txt": ""}):
            with self.subTest(entry), self.assertRaisesRegex(Broken, "no caller of"):
                compare.callers({"name": "c", "callers": [{"at": ["{ chosen()", "chosen"], **entry}]}, "p/a.rs", sources)

    def test_an_unusual_caller_must_be_written_down(self):
        row = {"place": DIRECT, "caller": {"kind": "anonymousFunction", "start": 0, "end": 200, "plain": False}}
        with self.assertRaisesRegex(Broken, "`callers` must say"):
            compare.judge_callers({}, {"rows": [row]}, {})


class EveryWay(unittest.TestCase):
    def test_nothing_is_wrong(self):
        self.assertEqual(outcome(), set())
        self.assertEqual(outcome(slots), set())
        self.assertEqual(outcome(through), set())

    def test_each_way_shows(self):
        for way, cases in {**WRONG, **FOLDS}.items():
            for what, change, expected in cases:
                with self.subTest(way=way, what=what):
                    result = outcome(change)
                    if expected.startswith("broken: "):
                        self.assertIsInstance(result, str, "the run goes on")
                        self.assertRegex(result, expected)
                    else:
                        self.assertNotIsInstance(result, str, result)
                        self.assertIn(expected, result)

    def test_each_field_the_comparison_reads_can_break_it(self):
        """A field that no wrong value of changes the outcome isn't checked."""
        good = {"trigger": lambda w: (w.first("trigger").update(at=span(at("gone!(chosen())")), cfg=True),
                                      w.first("trigger", 1).update(at=span(at("gone!(chosen())")), cfg=True),
                                      w.all(lambda b: b.remove(next(r for r in b if r.get("name") == "chosen"))),
                                      w.case.update(uncompiled=[{"at": ["gone!(chosen())"], "kept": True}]))}
        for kind, fields in compare.FIELDS.items():
            start = good.get(kind, lambda w: None)
            self.assertEqual(outcome(start), set())
            # The page reader reads a trigger's macro, and test_check.py has the controls for it.
            for field in fields - ({"macro"} if kind == "trigger" else set()):
                changed = 0
                for i in range(sum(r["row"] == kind for r in rows(False))):
                    for value in (None, 0, 2, False, "x", ["x"], span(OTHER)):
                        def change(w):
                            start(w)
                            row = [r for r in w.ledgers[0] if r["row"] == kind][i]
                            row[field] = value
                        try:
                            changed += outcome(change) != set()
                        except (TypeError, AttributeError, KeyError):
                            pass  # a value of the wrong type stops the run too, and is no evidence here
                with self.subTest(kind=kind, field=field):
                    self.assertGreater(changed, 0)

    def test_the_readme_lists_the_same_ways(self):
        import test_check
        text = (Path(__file__).parent / "README.md").read_text()
        listed = re.findall(r"^\| \*\*(.+?)\*\* \|", text, re.M)
        self.assertEqual(sorted(listed), sorted([*{*WRONG, *test_check.WRONG}, *FOLDS, *test_check.FOLDS]))


class Disclosed(unittest.TestCase):
    """What does count as telling of a place, so that the controls above fail for their own reason."""

    def test_listed_names_the_place(self):
        shown = lambda *steps: {f for f in outcome(do(status("listed"), *steps)) if f.startswith("false")}
        self.assertEqual(shown(), {f"false listed: {off}"})
        self.assertEqual(shown(literal, candidate("p/a.rs", 6)), {f"false listed: {off}"})
        self.assertEqual(shown(literal), {f"false listed: {off}", f"false listed: {string}"})
        self.assertEqual(shown(lambda w: w.rows((OFF, "noTarget"))), set())
        # Another use closes no gap.
        self.assertEqual(shown(use(OFF, "reference")), {f"false listed: {off}"})

    def test_another_use_that_claims_no_call(self):
        """The compiler's record has calls only, so it says nothing against one."""
        for place in (INNER, OFF):
            for kind in ("reference", "import"):
                self.assertEqual(outcome(use(place, kind)), set())
        self.assertEqual(outcome(use(DUP, "call")), set())

    def test_an_include_of_generated_code(self):
        self.assertFalse([f for f in outcome(do(generated, gap("p/main.rs", "unverifiedInclude"))) if f.startswith("false")])

    def test_a_status_only_fix_flips_the_status_line_alone(self):
        """#1817: `false complete` and the missing call are two lines, and each goes on its own."""
        lost = do(lambda w: w.without(DUP), lambda w: w.case.pop("implicit"), lambda w: w.all(lambda b: b.remove(next(r for r in b if r.get("target") == 3))))
        self.assertLessEqual({f"false complete: {dup}", f"missing: {dup}"}, outcome(do(lost, status("complete"))))
        self.assertEqual(outcome(lost), {f"missing: {dup}"})
        self.assertEqual(outcome(do(lost, lambda w: w.rows((DUP, "noTarget")))), {f"unbound: {dup}"})

    def test_a_row_for_a_resolved_trait_call_is_not_wrong(self):
        def change(w):
            slots(w)
            w.all(lambda b: next(r for r in b if r.get("target") == 4).update(to=2))
            w.case.update(calls=[], resolved=[["x.slot()", "slot"]])
        self.assertEqual(outcome(change), set())


class Unloaded(unittest.TestCase):
    """A workspace that doesn't load is known only from a copy that does."""

    def setUp(self):
        world = World()
        self.led, _ = world.truth()
        self.sources = {"o/b.rs": b"fn chosen() {}", **world.sources}
        self.case = {"name": "outer", "ask": "o/b.rs::chosen", "unloaded": [{"file": "p/a.rs", "at": ["dup!(run)", "run"]}],
                     "dropped": [{"file": "p/a.rs", "at": ["gone!(chosen())"]}]}
        other = rows(False)
        other[1:3] += [{"row": "file", "id": 2, "path": "o/b.rs", "hash": "md5=" + hashlib.md5(b"fn chosen() {}").hexdigest()},
                       {"row": "def", "id": 9, "crate": "o", "path": "::chosen", "at": [2, 3, 9]}, call(9, DUP)]
        self.repaired = {"outer": compare.ledger(map(json.dumps, other))}

    def truth(self, repaired):
        return compare.truth(self.case, compare.declared(self.case, self.sources), self.led, self.sources, str, repaired)

    def test_the_answer_cannot_be_complete(self):
        answer = {"status": "complete", "limits": [], "candidates": [], "gaps": [], "references": [], "uses": [], "rows": []}
        found = compare.judge(self.truth(self.repaired), answer, self.led, self.sources, str)
        self.assertEqual(list(found), [f"false complete: {dup}"])

    def test_a_copy_that_does_not_call_it(self):
        self.repaired["outer"]["call"].pop(0)
        with self.assertRaisesRegex(Broken, "unloaded by hand"):
            self.truth(self.repaired)
        with self.assertRaisesRegex(Broken, "no build compiles"):
            self.truth({})


class Lists(unittest.TestCase):
    def test_a_known_failure_must_flip(self):
        found = collections.Counter(["a", "b"])
        self.assertEqual(compare.settle(found, collections.Counter(["b", "c"])), (["a"], ["c"]))
        self.assertEqual(compare.settle(collections.Counter(a=1), collections.Counter(a=2)), ([], ["a"]))

    def test_the_inventory(self):
        cases = {"case": [{"name": "a"}, {"name": "b"}], "contexts": {"lib": {}}}
        known = collections.Counter(["x", "x"])
        compare.inventory(cases, known, (2, 1, 2))
        for wrong in ((1, 1, 2), (2, 2, 2), (2, 1, 1)):
            with self.assertRaisesRegex(Broken, "not"):
                compare.inventory(cases, known, wrong)
        with self.assertRaisesRegex(Broken, "named"):
            compare.inventory({**cases, "case": [{"name": "a"}] * 2}, known, (2, 1, 2))

    def test_the_fixtures_match_it(self):
        import check
        folder = Path(__file__).parent / "fixtures"
        self.assertEqual({p.name for p in folder.iterdir()}, set(check.INVENTORY))
        for fixture, expected in check.INVENTORY.items():
            compare.inventory(tomllib.loads((folder / fixture / "cases.toml").read_text()), check.known(fixture), expected)


if __name__ == "__main__":
    unittest.main()
