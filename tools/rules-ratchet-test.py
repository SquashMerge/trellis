#!/usr/bin/env python3
"""Offline checks of tools/rules-ratchet.py's comparison and record (#1008)."""
import contextlib
import importlib.util
import re
import io
import json
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

SPEC = importlib.util.spec_from_file_location(
    "rules_ratchet", Path(__file__).with_name("rules-ratchet.py"))
RR = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RR)

# A record of three deviating pairs from two source files and two excepted pairs, one
# from a source file with deviating pairs and one from a file with none (#1211). Its
# unknown references are 20 from src/store.rs, 5 from src/http.rs, 8 from src/testing.rs
# and 17 from files with no deviating or excepted pair. Every source file has a layer.
RECORD = {"deviatingPairs": 3, "deviatingReferences": 10, "unknownReferences": 50,
          "partialFiles": 1, "unlayeredFiles": 0, "comparablePairs": 40, "conformingPairs": 30, "unknownPairs": 7,
          "deviatingReferencesByPair": {"src/http.rs": {"src/storage.rs": 1},
                                        "src/store.rs": {"src/capture.rs": 6, "src/indexer.rs": 3}},
          "exceptedReferencesByPair": {"src/store.rs": {"src/classes.rs": 4},
                                       "src/testing.rs": {"src/store.rs": 2}},
          "unknownReferencesBySource": {"src/http.rs": 5, "src/store.rs": 20, "src/testing.rs": 8},
          "unjudgedCallsBySource": {}}
UNRELATED = {"src/cli.rs": 15, "src/daemon.rs": 2}


def by_source_map(flat):
    """{(source, destination): references} as the record's nested map, without the
    pairs that are gone."""
    nested = {}
    for (source, destination), references in flat.items():
        if references:
            nested.setdefault(source, {})[destination] = references
    return nested


def figures(pairs=None, unknown=None, excepted=None, **totals):
    """A measurement of RECORD's tree after changes: `pairs` and `excepted` give
    (source, destination) deviating and excepted pairs new reference counts, 0 for a
    pair that is gone, and `unknown` gives source files new unknown-reference counts.
    The deviation and unknown totals follow."""
    by_pair = by_source_map({**RR.pairs(RECORD), **(pairs or {})})
    by_excepted = by_source_map({**RR.pairs(RECORD, RR.EXCEPTED), **(excepted or {})})
    by_source = {**RECORD["unknownReferencesBySource"], **UNRELATED, **(unknown or {})}
    return {**RECORD, "deviatingPairs": sum(map(len, by_pair.values())),
            "deviatingReferences": sum(sum(each.values()) for each in by_pair.values()),
            "unknownReferences": sum(by_source.values()),
            "deviatingReferencesByPair": by_pair, "exceptedReferencesByPair": by_excepted,
            "unknownReferencesBySource": by_source, **totals}


CAPTURE = ("src/store.rs", "src/capture.rs")
INDEXER = ("src/store.rs", "src/indexer.rs")
STORAGE = ("src/http.rs", "src/storage.rs")
CLASSES = ("src/store.rs", "src/classes.rs")  # excepted
RETRY = ("src/testing.rs", "src/store.rs")  # excepted

NATIVE = {"sourceSetId": "source-set:v1:0", "language": "rust", "path": "src/storage.rs",
          "sid": "sid:v1:0"}
# NATIVE as a rule other than `$layers` keys it (#1266).
STORAGE_JSON = '{"language":"rust","path":"src/storage.rs"}'


def stdlib(package, language="python"):
    """A standard-library destination, as `rules check` emits it."""
    return {"kind": "externalPackage", "sourceSetId": "source-set:v1:0",
            "language": language, "package": package, "standardLibrary": True}


def row(status, references, excepted=False, destination=NATIVE, source="src/http.rs",
        layer="query", rule="$layers", destination_layer=None):
    """An instance of `rule` from `source`, whose layer is `layer`; None when no layer
    covers it."""
    return {"rule": rule, "status": status, "referenceCount": references,
            "excepted": excepted, "target": {**NATIVE, "path": source},
            "destination": destination, "sourceLayer": layer,
            "destinationLayer": destination_layer}


def npm(package, language="typescript"):
    """An npm package destination, as `rules check` emits it."""
    return {"kind": "externalPackage", "sourceSetId": "source-set:v1:0",
            "language": language, "package": package, "standardLibrary": False}


def payload(*instances, unassigned=(), unjudged=()):
    """A `rules check` payload whose counts agree with its instances. `unassigned` names the
    modules no layer covers; the list also has an external package, as the tool's does.
    `unjudged` gives (source path, calls) a `within` rule did not judge (#1475)."""
    def count(status):
        return sum(1 for each in instances if each["status"] == status and not each["excepted"])
    return {
        "counts": {"comparable": len(instances), "conforms": count("conforms"),
                   "deviates": count("deviates"), "unknown": count("unknown"),
                   "excepted": sum(1 for each in instances if each["excepted"])},
        "instances": list(instances),
        "partialFiles": [],
        "unassigned": [{**NATIVE, "path": path} for path in unassigned] + [stdlib("os")],
        "unjudgedCalls": [{"target": {**NATIVE, "path": path}, "calls": calls}
                          for path, calls in unjudged],
    }


# A small measured tree: one deviation, two conforming pairs, one unresolved reference
# and one standard-library import of a tool.
TREE = (row("deviates", 4), row("conforms", 9), row("conforms", 1),
        row("unknown", 2, destination=None),
        row("unknown", 1, destination=stdlib("os"), source="tools/rules-ratchet.py"))


class Ratchet(unittest.TestCase):
    def verdict(self, pairs=None, unknown=None, excepted=None, **totals):
        return RR.compare(RECORD, figures(pairs, unknown, excepted, **totals))

    def test_the_same_figures_pass(self):
        verdict, lines = self.verdict()
        self.assertEqual(verdict, "equal")
        self.assertIn("deviatingPairs 3", lines[0])

    def test_a_total_above_the_record_fails(self):
        # The totals alone decide this, whatever the pairs say.
        for key in ("deviatingPairs", "deviatingReferences"):
            verdict, lines = self.verdict(**{key: RECORD[key] + 1})
            self.assertEqual(verdict, "fail", key)
            self.assertIn("deviations rose", lines[0])
            self.assertIn(f"{key}: recorded {RECORD[key]}, measured {RECORD[key] + 1}", lines[1])
        verdict, lines = self.verdict(pairs={CAPTURE: 8})
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[:2], ["rules ratchet FAILED: deviations rose",
                                     "  deviatingReferences: recorded 10, measured 12"])

    def test_a_new_deviating_pair_fails_though_the_totals_do_not_rise(self):
        # One pair gone, another new: the same totals. A renamed source file looks the
        # same, and fails the same way until the record is updated.
        verdict, lines = self.verdict(pairs={STORAGE: 0, ("src/web.rs", "src/storage.rs"): 1})
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[:2], [
            "rules ratchet FAILED: deviations rose",
            "  new deviating pair: src/web.rs -> src/storage.rs (1 references)"])
        self.assertFalse(any("lost coverage" in line for line in lines))

    def test_more_partial_files_fail(self):
        verdict, lines = self.verdict(pairs={CAPTURE: 1}, partialFiles=2)
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[:2], ["rules ratchet FAILED: more files are partial",
                                     "  partialFiles: recorded 1, measured 2"])

    def test_a_source_file_with_no_layer_fails_and_is_named(self):
        # #1393: whatever else moved, one more file without a layer fails, and each
        # measured file without one is named.
        verdict, lines = self.verdict(unlayeredFiles=2,
                                      unlayeredPaths=["src/core/deps.rs", "src/old.rs"])
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[:4], ["rules ratchet FAILED: source files have no layer",
                                     "  unlayeredFiles: recorded 0, measured 2",
                                     "  no layer of .trellis/rules.toml covers src/core/deps.rs",
                                     "  no layer of .trellis/rules.toml covers src/old.rs"])
        self.assertIn("map the file to a layer", lines[-1])

    def test_unlayered_files_at_or_below_the_record_pass(self):
        record = {**RECORD, "unlayeredFiles": 1}
        same = figures(unlayeredFiles=1, unlayeredPaths=["src/old.rs"])
        self.assertEqual(RR.compare(record, same)[0], "equal")
        verdict, lines = RR.compare(record, figures(unlayeredPaths=[]))
        self.assertEqual(verdict, "lower")
        self.assertIn("  unlayeredFiles: recorded 1, measured 0", lines)

    def test_a_fall_in_a_pair_with_a_rise_only_in_unrelated_files_is_a_notice(self):
        # #1140: the fall and the rise are not related. src/http.rs has a deviating pair
        # too, but not the one that fell.
        for unknown in ({"src/cli.rs": 18}, {"src/http.rs": 8}, {"src/new.rs": 3}):
            verdict, lines = self.verdict(pairs={CAPTURE: 4}, unknown=unknown)
            self.assertEqual(verdict, "lower", unknown)
            self.assertIn("NOTICE", lines[0])
            self.assertIn("  src/store.rs -> src/capture.rs: deviating references recorded 6, "
                          "measured 4", lines)
            self.assertTrue(any("unknown references rose" in line and "(+3)" in line
                                and "Not a failure" in line for line in lines), lines)
            self.assertFalse(any("FAILED" in line for line in lines))

    def test_a_fall_in_a_pair_with_a_rise_from_its_source_file_is_lost_coverage(self):
        verdict, lines = self.verdict(pairs={CAPTURE: 4}, unknown={"src/store.rs": 22})
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], "  src/store.rs -> src/capture.rs: deviating references "
                         "recorded 6, measured 4; unknown references from src/store.rs: "
                         "recorded 20, measured 22 (+2)")
        # Only the pair that fell is named, not the source file's other pair.
        self.assertFalse(any("src/indexer.rs" in line for line in lines))

    def test_a_removed_pair_with_a_rise_from_its_source_file_is_lost_coverage(self):
        # The pair is gone; the source file still has, or no longer has, other pairs.
        for gone, source in ((CAPTURE, "src/store.rs"), (STORAGE, "src/http.rs")):
            before = RECORD["unknownReferencesBySource"][source]
            verdict, lines = self.verdict(pairs={gone: 0}, unknown={source: before + 1})
            self.assertEqual(verdict, "fail", gone)
            self.assertIn("lost coverage", lines[0])
            self.assertIn(f"  {gone[0]} -> {gone[1]}: deviating references recorded "
                          f"{RECORD['deviatingReferencesByPair'][gone[0]][gone[1]]}, measured 0; "
                          f"unknown references from {source}: recorded {before}, "
                          f"measured {before + 1} (+1)", lines)

    def test_lost_coverage_does_not_need_the_unknown_total_to_rise(self):
        # The source file's rise is hidden in the total by a fall elsewhere.
        verdict, lines = self.verdict(pairs={INDEXER: 2},
                                      unknown={"src/store.rs": 21, "src/cli.rs": 10})
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])

    def test_an_excepted_pair_that_turns_unknown_with_a_rise_from_its_source_is_lost_coverage(self):
        # #1211: the excepted pair's references become unknown references of its source,
        # which has no deviating pair; no total that fails rises.
        verdict, lines = self.verdict(excepted={RETRY: 0}, unknown={"src/testing.rs": 10})
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], "  src/testing.rs -> src/store.rs (excepted): excepted "
                         "references recorded 2, measured 0; unknown references from "
                         "src/testing.rs: recorded 8, measured 10 (+2)")
        self.assertEqual(len([line for line in lines if " -> " in line]), 1)

    def test_an_excepted_pair_beside_deviating_pairs_is_named_alone(self):
        # The source file also has deviating pairs, which did not fall.
        verdict, lines = self.verdict(excepted={CLASSES: 1}, unknown={"src/store.rs": 23})
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], "  src/store.rs -> src/classes.rs (excepted): excepted "
                         "references recorded 4, measured 1; unknown references from "
                         "src/store.rs: recorded 20, measured 23 (+3)")
        self.assertFalse(any("src/capture.rs" in line or "src/indexer.rs" in line
                             for line in lines))

    def test_other_changes_in_excepted_pairs_are_a_notice(self):
        # A fall with a rise only elsewhere, a fall on fewer unknown references from its
        # source, a rise, and a new excepted pair: none is lost coverage or a deviation.
        for changed, line in (
                ({"excepted": {RETRY: 0}, "unknown": {"src/cli.rs": 17}},
                 "  src/testing.rs -> src/store.rs (excepted): excepted references recorded 2, "
                 "measured 0"),
                ({"excepted": {RETRY: 1}, "unknown": {"src/testing.rs": 7}},
                 "  src/testing.rs -> src/store.rs (excepted): excepted references recorded 2, "
                 "measured 1"),
                ({"excepted": {CLASSES: 9}},
                 "  src/store.rs -> src/classes.rs (excepted): excepted references recorded 4, "
                 "measured 9"),
                ({"excepted": {("src/http.rs", "src/store.rs"): 1}},
                 "  src/http.rs -> src/store.rs (excepted): excepted references recorded 0, "
                 "measured 1")):
            verdict, lines = self.verdict(**changed)
            self.assertEqual(verdict, "lower", changed)
            self.assertIn("the record can be updated", lines[0])
            self.assertIn(line, lines)
            self.assertFalse(any("FAILED" in each for each in lines))

    def test_an_excepted_pair_that_becomes_deviating_fails_as_a_new_pair(self):
        # Its exception was removed: the pair is deviating and the record does not have it.
        verdict, lines = self.verdict(excepted={RETRY: 0}, pairs={RETRY: 2})
        self.assertEqual(verdict, "fail")
        self.assertIn("  new deviating pair: src/testing.rs -> src/store.rs (2 references)", lines)

    def test_a_rise_in_unknown_references_without_a_fall_is_a_notice(self):
        for unknown in ({"src/cli.rs": 18}, {"src/store.rs": 23}):
            verdict, lines = self.verdict(unknown=unknown)
            self.assertEqual(verdict, "lower", unknown)
            self.assertIn("NOTICE", lines[0])
            self.assertTrue(any("unknown references rose" in line and "(+3)" in line
                                and "Not a failure" in line for line in lines), lines)
        self.assertIn("  unknown references from src/store.rs: recorded 20, measured 23", lines)

    def test_a_fall_on_equal_or_fewer_unknown_references_from_its_source_is_a_notice(self):
        for unknown in (20, 19):
            verdict, lines = self.verdict(pairs={CAPTURE: 1, INDEXER: 0},
                                          unknown={"src/store.rs": unknown})
            self.assertEqual(verdict, "lower", unknown)
            self.assertIn("the record can be updated", lines[0])
            self.assertIn(RR.UPDATE, lines[-1])
            self.assertFalse(any("rose" in line for line in lines))

    def test_an_update_that_is_lost_coverage_is_refused_without_the_flag(self):
        measured = figures(pairs={CAPTURE: 4}, unknown={"src/store.rs": 21})
        refused, lines = RR.update_refusal(RECORD, measured, False)
        self.assertTrue(refused)
        self.assertEqual(lines[0], "rules ratchet: unknownReferences: recorded 50, measured 51 (+1)")
        self.assertIn("not rewritten", lines[1])
        self.assertIn("src/store.rs -> src/capture.rs", lines[2])
        self.assertIn(f"{RR.UPDATE} --accept-unknown-rise", lines[-1])
        accepted, lines = RR.update_refusal(RECORD, measured, True)
        self.assertFalse(accepted)
        self.assertIn("(+1)", lines[0])
        self.assertIn("--accept-unknown-rise", lines[1])
        self.assertIn("src/store.rs -> src/capture.rs", lines[2])

    def test_an_update_that_loses_an_excepted_pairs_coverage_is_refused_without_the_flag(self):
        measured = figures(excepted={RETRY: 1}, unknown={"src/testing.rs": 9})
        refused, lines = RR.update_refusal(RECORD, measured, False)
        self.assertTrue(refused)
        self.assertIn("not rewritten", lines[1])
        self.assertIn("src/testing.rs -> src/store.rs (excepted)", lines[2])
        self.assertFalse(RR.update_refusal(RECORD, measured, True)[0])

    def test_other_updates_are_not_refused_and_print_the_unknown_change(self):
        for changed, delta in (
                ({"unknown": {"src/cli.rs": 18}}, "(+3)"),
                # A fall with a rise in unrelated files only.
                ({"pairs": {CAPTURE: 4}, "unknown": {"src/cli.rs": 18}}, "(+3)"),
                ({"pairs": {CAPTURE: 4}, "unknown": {"src/store.rs": 18}}, "(-2)"),
                ({"pairs": {CAPTURE: 7}, "unknown": {"src/store.rs": 21}}, "(+1)"),
                ({"pairs": {("src/web.rs", "src/storage.rs"): 1}}, "(+0)"),
                ({}, "(+0)")):
            refused, lines = RR.update_refusal(RECORD, figures(**changed), False)
            self.assertFalse(refused, changed)
            self.assertEqual(len(lines), 1)
            self.assertIn(delta, lines[0])

    def test_pair_totals_never_fail(self):
        # Fewer comparable or conforming pairs (code deleted, files merged) and more
        # unknown pairs (a file split) are notices.
        for changed in ({"comparablePairs": 39}, {"conformingPairs": 29}, {"unknownPairs": 8},
                        {"comparablePairs": 35, "conformingPairs": 26, "unknownPairs": 9}):
            verdict, lines = self.verdict(**changed)
            self.assertEqual(verdict, "lower", changed)
            self.assertIn("NOTICE", lines[0])

    def test_improvements_are_only_a_notice(self):
        for changed in ({"pairs": {STORAGE: 0, CAPTURE: 2}},
                        {"unknown": {"src/cli.rs": 5}, "unknownPairs": 6}, {"partialFiles": 0},
                        {"pairs": {STORAGE: 0}, "unknown": {"src/http.rs": 4},
                         "conformingPairs": 31, "comparablePairs": 41}):
            verdict, lines = self.verdict(**changed)
            self.assertEqual(verdict, "lower", changed)
            self.assertIn("NOTICE", lines[0])
            self.assertIn(RR.UPDATE, lines[-1])

    def test_a_payload_is_summarized_without_its_external_destinations(self):
        measured = payload(
            row("deviates", 4), row("deviates", 6), row("conforms", 9), row("conforms", 1),
            row("unknown", 2, destination=None), row("deviates", 5, excepted=True),
            row("unknown", 1, destination=stdlib("os")),
            row("unknown", 3, destination={**stdlib("serde", "rust"), "standardLibrary": False}))
        measured["partialFiles"] = [{"path": "a.rs"}]
        self.assertEqual(RR.summarize(measured), ({
            "deviatingPairs": 2, "deviatingReferences": 10, "unknownReferences": 2,
            "partialFiles": 1, "unlayeredFiles": 0, "comparablePairs": 6, "conformingPairs": 2,
            "unknownPairs": 1,
            "deviatingReferencesByPair": {"src/http.rs": {"src/storage.rs": 10}},
            "exceptedReferencesByPair": {"src/http.rs": {"src/storage.rs": 5}},
            "deviatingReferencesByRule": {}, "exceptedReferencesByRule": {},
            "unknownReferencesBySource": {"src/http.rs": 2}, "unjudgedCallsBySource": {},
            "withinSources": [], "unlayeredPaths": [], "unprovedManifests": [],
            "nestedUnprovedManifests": [], "declarationManifestsByPackage": {},
            "declarationRootsByPackage": {}}, (2, 0)))

    def test_a_file_no_layer_covers_fails_from_payloads_and_passes_once_mapped(self):
        # #1393, as src/architecture_core/dependencies.rs was: every instance from a file no
        # layer covers is unknown, with no source layer, whatever its destination.
        record, _ = RR.summarize(payload(*TREE))
        self.assertEqual(record["unlayeredFiles"], 0)
        new = "src/architecture_core/dependencies.rs"

        def added(layer):
            status = "unknown" if layer is None else "conforms"
            return payload(*TREE, row("unknown", 3, destination=None, source=new, layer=layer),
                           row(status, 9, source=new, layer=layer),
                           unassigned=[new] if layer is None else [])

        measured, _ = RR.summarize(added(None))
        self.assertEqual((measured["unlayeredFiles"], measured["unlayeredPaths"]), (1, [new]))
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[:3], ["rules ratchet FAILED: source files have no layer",
                                     "  unlayeredFiles: recorded 0, measured 1",
                                     f"  no layer of .trellis/rules.toml covers {new}"])
        # Mapped to a layer, the same file is an ordinary rise in unknown references.
        measured, _ = RR.summarize(added("query"))
        self.assertEqual(measured["unlayeredFiles"], 0)
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "lower")
        self.assertFalse(any("FAILED" in line for line in lines))

    def test_unlayered_files_have_the_populations_exclusions(self):
        # A file whose only instances have an external destination, and a synthetic cohort
        # template, are not in the population, so they are not unlayered files either.
        record, _ = RR.summarize(payload(*TREE))
        template = "tools/synthetic-cohorts/templates/small/rust.rs"
        measured, left_out = RR.summarize(payload(
            *TREE, row("unknown", 1, destination=stdlib("os"), source="tools/x.py", layer=None),
            row("unknown", 2, destination=None, layer=None, source=template),
            # Unassigned with no production instance, such as a test-only file.
            unassigned=["tools/x.py", template, "src/only_tests.rs"]))
        self.assertEqual(left_out, (2, 1))
        self.assertEqual(measured, record)

    def test_a_declaration_row_on_a_mapped_file_is_not_an_unlayered_file(self):
        # Prime2's #1396 review: a declaration-rule instance has no source layer on any
        # file. On a mapped file, which `unassigned` does not name, it counts nothing.
        record, _ = RR.summarize(payload(*TREE))
        mapped = "src/architecture_core/dependencies.rs"
        declaration = {**row("conforms", 0, destination=None, source=mapped, layer=None),
                       "rule": "no-sql-in-query"}
        measured, _ = RR.summarize(payload(*TREE, row("conforms", 9, source=mapped),
                                           declaration))
        self.assertEqual((measured["unlayeredFiles"], measured["unlayeredPaths"]), (0, []))
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "lower")
        self.assertFalse(any("FAILED" in line for line in lines))

    def test_the_synthetic_cohort_templates_are_in_no_figure(self):
        # #1236: an instance from one of the twelve named templates, whatever its status,
        # is left out and counted apart; a file beside them, or under them by another
        # name, is not a template and stays.
        self.assertEqual(len(RR.TEMPLATES), 12)
        template = "tools/synthetic-cohorts/templates/medium/python.py"
        record, _ = RR.summarize(payload(*TREE))
        measured, left_out = RR.summarize(payload(
            *TREE, row("unknown", 2, destination=None, source=template),
            row("deviates", 1, source="tools/synthetic-cohorts/templates/large/rust.rs"),
            row("conforms", 3, source="tools/synthetic-cohorts/templates/small/java.java"),
            row("unknown", 1, destination=stdlib("os"), source=template)))
        self.assertEqual(left_out, (2, 3))
        self.assertEqual(measured, record)
        self.assertEqual(RR.compare(record, measured)[0], "equal")
        for path in ("tools/synthetic-cohorts/generate.mjs",
                     "tools/synthetic-cohorts/templates/medium/extra.py",
                     "tests/fixtures/templates/medium/python.py"):
            measured, left_out = RR.summarize(payload(
                *TREE, row("unknown", 2, destination=None, source=path)))
            self.assertEqual(left_out, (1, 0), path)
            self.assertEqual(measured["unknownReferences"], record["unknownReferences"] + 2, path)

    def test_only_excepted_deviations_are_excepted_pairs(self):
        # An excepted instance keeps its status: an excepted unknown or conforming one is
        # in no pair map, and an excepted unknown one in no unknown count.
        measured, _ = RR.summarize(payload(
            row("deviates", 3, excepted=True, source="src/testing.rs"),
            row("unknown", 4, excepted=True, destination=None, source="src/testing.rs"),
            row("conforms", 2, excepted=True, source="src/testing.rs"),
            row("deviates", 1, excepted=True, destination=stdlib("os"), source="src/testing.rs")))
        self.assertEqual(measured["exceptedReferencesByPair"],
                         {"src/testing.rs": {"src/storage.rs": 3}})
        self.assertEqual(measured["unknownReferencesBySource"], {})
        self.assertEqual(RR.recorded(measured)["unknownReferencesBySource"], {"src/testing.rs": 0})

    def test_a_payload_is_summarized_by_pair_and_by_source_file(self):
        # A pair is the instance's `target` path and its destination's path; an unknown
        # instance's references belong to its `target` path.
        measured, _ = RR.summarize(payload(
            row("deviates", 4), row("deviates", 6, destination={**NATIVE, "path": "src/capture.rs"}),
            row("deviates", 3, source="src/store.rs"),
            row("deviates", 5, source="src/cli.rs", excepted=True),
            row("unknown", 2, destination=None), row("unknown", 7, destination=None, source="src/cli.rs"),
            row("unknown", 1, destination=stdlib("os"), source="src/store.rs")))
        self.assertEqual(measured["deviatingReferencesByPair"], {
            "src/http.rs": {"src/storage.rs": 4, "src/capture.rs": 6},
            "src/store.rs": {"src/storage.rs": 3}})
        self.assertEqual(measured["unknownReferencesBySource"], {"src/http.rs": 2, "src/cli.rs": 7})

    def test_a_rule_other_than_layers_is_keyed_by_its_rule(self):
        # #1266: an access-rule deviation on the same file pair as a `$layers` one is a
        # second pair, kept under its rule, and a `within` pair of one layer too.
        measured, _ = RR.summarize(payload(
            row("deviates", 4),
            row("deviates", 2, rule="db-only-from-storage"),
            row("deviates", 1, rule="listeners", source="src/a.rs",
                destination={**NATIVE, "path": "src/b.rs"})))
        self.assertEqual(measured["deviatingReferencesByPair"],
                         {"src/http.rs": {"src/storage.rs": 4}})
        self.assertEqual(measured["deviatingReferencesByRule"], {
            "db-only-from-storage": {"src/http.rs": {STORAGE_JSON: 2}},
            "listeners": {"src/a.rs": {'{"language":"rust","path":"src/b.rs"}': 1}}})
        self.assertEqual((measured["deviatingPairs"], measured["deviatingReferences"]), (3, 7))
        self.assertEqual(RR.recorded(measured)["unknownReferencesBySource"],
                         {"src/a.rs": 0, "src/http.rs": 0})
        record, _ = RR.summarize(payload(*TREE))
        verdict, lines = RR.compare(record, RR.summarize(payload(
            *TREE, row("deviates", 4, rule="db-only-from-storage")))[0])
        self.assertEqual(verdict, "fail")
        self.assertIn(f"  new deviating pair: src/http.rs -> {STORAGE_JSON} "
                      "[rule db-only-from-storage] (4 references)", lines)

    def test_a_layers_pair_replaced_by_a_rule_pair_with_a_look_alike_path_fails(self):
        # Prime2's #1474 review: a `$layers` deviation to a file named `[a] c.rs` replaced by
        # rule `a`'s deviation to `c.rs` is a new pair, never the same one.
        record, _ = RR.summarize(payload(
            row("deviates", 1, destination={**NATIVE, "path": "[a] c.rs"})))
        measured, _ = RR.summarize(payload(
            row("deviates", 1, rule="a", destination={**NATIVE, "path": "c.rs"})))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("  new deviating pair: src/http.rs -> "
                      '{"language":"rust","path":"c.rs"} [rule a] (1 references)', lines)

    def test_two_named_rules_on_look_alike_paths_are_two_pairs(self):
        first = row("deviates", 1, rule="a", destination={**NATIVE, "path": "b] c.rs"})
        second = row("deviates", 1, rule="a] b", destination={**NATIVE, "path": "c.rs"})
        record, _ = RR.summarize(payload(first))
        measured, _ = RR.summarize(payload(second))
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "fail")
        both, _ = RR.summarize(payload(first, second))
        self.assertEqual(len(RR.pairs(both)), 2)

    def test_a_non_production_pair_is_keyed_by_its_rule_beside_an_unknown_layers_pair(self):
        # #1268: `$non_production` is a rule other than `$layers`, keyed by rule, source and
        # destination, though its name starts with `$`. Its cross-app `$layers` pair stays
        # unknown, and it is never a `within` pair: its source is outside the layer.
        spike = {**NATIVE, "language": "typescript", "path": "spike/helper.ts"}
        source = "app/web/src/main.ts"
        deviation = row("deviates", 1, rule="$non_production", source=source,
                        destination=spike, layer="web", destination_layer="spike")
        cross_app = row("unknown", 1, source=source, destination=spike, layer="web",
                        destination_layer="spike")
        spike_json = '{"language":"typescript","path":"spike/helper.ts"}'
        measured, (external, _) = RR.summarize(payload(*TREE, deviation, cross_app))
        self.assertEqual(external, 1)
        self.assertEqual(measured[RR.BY_RULE], {"$non_production": {source: {spike_json: 1}}})
        self.assertEqual(measured[RR.BY_SOURCE][source], 1)
        self.assertEqual(measured[RR.WITHIN], [])
        record, _ = RR.summarize(payload(*TREE))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn(f"  new deviating pair: {source} -> {spike_json} "
                      "[rule $non_production] (1 references)", lines)
        self.assertEqual(RR.compare(RR.recorded(measured), measured)[0], "equal")

    def test_an_access_rule_row_with_a_package_destination_is_counted(self):
        # #1266: an access rule judges which sources may use a package, so its rows are
        # counted with the package; a `$external` or `$layers` package row still is not.
        measured, (external, _) = RR.summarize(payload(
            row("deviates", 3, rule="tauri-only-in-ipc", destination=npm("@tauri-apps/api"),
                source="app/web/src/main.ts"),
            row("conforms", 1, rule="tauri-only-in-ipc", destination=npm("@tauri-apps/api"),
                source="app/web/src/ipc/client.ts"),
            row("deviates", 5, rule="$external", destination=npm("left-pad")),
            row("conforms", 2, destination=npm("left-pad"))))
        self.assertEqual(external, 2)
        self.assertEqual(measured["deviatingReferencesByRule"], {"tauri-only-in-ipc": {
            "app/web/src/main.ts": {
                '{"kind":"externalPackage","language":"typescript",'
                '"package":"@tauri-apps/api","standardLibrary":false}': 3}}})
        self.assertEqual((measured["comparablePairs"], measured["conformingPairs"]), (2, 1))

    # #1269: Cargo dependency declarations, from a member's crate root to the package.
    AXUM = {"kind": "externalPackage", "sourceSetId": "source-set:v1:0", "language": "rust",
            "package": "axum", "standardLibrary": False}
    AXUM_JSON = ('{"kind":"externalPackage","language":"rust","package":"axum",'
                 '"standardLibrary":false}')

    def declaration(self, rule="$declarations", status="deviates", layer="query",
                    source="crates/app/src/lib.rs"):
        return row(status, 0, rule=rule, destination=self.AXUM, source=source,
                   layer=layer, destination_layer=layer)

    def declared(self, *instances, manifest="crates/app/Cargo.toml", unproved=()):
        """`payload` with axum's descriptor citing `manifest`, and `unproved` as the
        manifests whose declarations were not judged."""
        measured = payload(*instances)
        measured["externalPackages"] = [] if manifest is None else [{
            "identity": self.AXUM, "ecosystem": "cargo",
            "evidence": [{"kind": "manifest", "path": manifest, "section": "dependencies"}]}]
        measured["unprovedManifests"] = [{"sourceSetId": "source-set:v1:0", "path": path}
                                         for path in unproved]
        return measured

    def test_a_declaration_is_a_rule_pair_with_its_package_and_no_references(self):
        measured, (external, _) = RR.summarize(self.declared(
            *TREE, self.declaration(), self.declaration("axum-only-in-daemon"),
            self.declaration("axum-only-in-daemon", "conforms")))
        # Neither is left out as an external package; a `$external` row still would be.
        self.assertEqual(external, 1)
        self.assertEqual(measured["deviatingReferencesByRule"], {
            "$declarations": {"crates/app/src/lib.rs": {self.AXUM_JSON: 0}},
            "axum-only-in-daemon": {"crates/app/src/lib.rs": {self.AXUM_JSON: 0}}})
        self.assertEqual((measured["deviatingPairs"], measured["deviatingReferences"]), (3, 4))
        # What the pairs need besides the root manifest: the manifests their package's
        # descriptor cites, once for the package.
        self.assertEqual(measured["declarationManifestsByPackage"],
                         {self.AXUM_JSON: ["crates/app/Cargo.toml"]})
        # One layer on both ends is no `within` pair: its destination is a package.
        self.assertEqual(measured["withinSources"], [])
        record, _ = RR.summarize(payload(*TREE))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn(f"  new deviating pair: crates/app/src/lib.rs -> {self.AXUM_JSON} "
                      "[rule $declarations] (0 references)", lines)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, measured)
            self.assertEqual(RR.compare(RR.read_record(path), measured)[0], "equal")

    def test_a_removed_declaration_is_never_lost_coverage(self):
        record, _ = RR.summarize(self.declared(*TREE, self.declaration()))
        # The crate root has more unknown references, but the pair recorded none.
        measured, _ = RR.summarize(self.declared(
            *TREE, row("unknown", 3, destination=None, source="crates/app/src/lib.rs")))
        verdict, _ = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "lower")
        self.assertEqual(RR.update_refusal(RR.recorded(record), measured, False)[0], False)

    def lost(self, record, unproved):
        """compare's verdict and lines for `record` against a tree whose declaration is
        gone and `unproved` manifests prove nothing, and whether an update is refused."""
        measured, _ = RR.summarize(self.declared(*TREE, unproved=unproved))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        return verdict, lines, RR.update_refusal(RR.recorded(record), measured, False)[0]

    def test_a_declaration_gone_with_its_manifest_proof_is_lost_coverage(self):
        # The member's manifest (or the root's, for an inherited entry) stopped parsing, so
        # the declaration vanished unjudged; that is no fix.
        record, _ = RR.summarize(self.declared(*TREE, self.declaration()))
        for manifest in ("crates/app/Cargo.toml", "Cargo.toml"):
            verdict, lines, refused = self.lost(record, (manifest,))
            self.assertEqual((verdict, refused), ("fail", True), manifest)
            self.assertIn(f"  crates/app/src/lib.rs -> {self.AXUM_JSON} [rule $declarations]: "
                          "deviating references recorded 0, measured 0; Cargo manifests it "
                          f"needs newly prove nothing: {manifest}", lines)
        # A manifest the pair does not need says nothing about it: the removal is a fix.
        self.assertEqual(self.lost(record, ("crates/other/Cargo.toml",))[:1], ("lower",))

    def test_a_crate_root_outside_its_member_directory_still_needs_its_manifest(self):
        # `crates/app/Cargo.toml` has `[lib] path = "../shared/lib.rs"`: the pair's source
        # is no descendant of the manifest's directory, but the pair still needs it.
        source = "crates/shared/lib.rs"
        record, _ = RR.summarize(self.declared(*TREE, self.declaration(source=source)))
        self.assertEqual(record["declarationManifestsByPackage"],
                         {self.AXUM_JSON: ["crates/app/Cargo.toml"]})
        verdict, lines, refused = self.lost(record, ("crates/app/Cargo.toml",))
        self.assertEqual((verdict, refused), ("fail", True))
        self.assertIn(f"  {source} -> {self.AXUM_JSON} [rule $declarations]: deviating "
                      "references recorded 0, measured 0; Cargo manifests it needs newly "
                      "prove nothing: crates/app/Cargo.toml", lines)

    def test_without_recorded_prerequisites_any_unproved_manifest_is_lost_coverage(self):
        record, _ = RR.summarize(self.declared(*TREE, self.declaration()))
        record = RR.recorded(record)
        del record["declarationManifestsByPackage"]
        measured, _ = RR.summarize(self.declared(*TREE, unproved=("crates/other/Cargo.toml",)))
        self.assertEqual(RR.compare(record, measured)[0], "fail")

    def test_an_unproved_manifest_already_recorded_is_no_new_loss(self):
        unproved = ("crates/app/Cargo.toml",)
        record, _ = RR.summarize(self.declared(*TREE, self.declaration(), unproved=unproved))
        self.assertEqual(RR.recorded(record)["unprovedManifests"], list(unproved))
        self.assertEqual(self.lost(record, unproved)[:1], ("lower",))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, record)
            self.assertEqual(RR.recorded(RR.read_record(path)), RR.recorded(record))
        # A record with none keeps neither key, so an older record reads as before.
        clean, _ = RR.summarize(payload(*TREE))
        self.assertNotIn("unprovedManifests", RR.recorded(clean))
        self.assertNotIn("declarationManifestsByPackage", RR.recorded(clean))

    def test_a_package_citing_no_manifest_is_recorded_as_any(self):
        # Attribution is absent: the record says so (null), never root-only, so any newly
        # unproved manifest makes the gone pair lost coverage.
        record, _ = RR.summarize(self.declared(*TREE, self.declaration(), manifest=None))
        self.assertEqual(record["declarationManifestsByPackage"], {self.AXUM_JSON: None})
        self.assertEqual(self.lost(record, ("crates/other/Cargo.toml",))[:1], ("fail",))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, record)
            self.assertEqual(RR.recorded(RR.read_record(path)), RR.recorded(record))

    def test_prerequisite_data_and_work_grow_linearly_with_members_sharing_a_package(self):
        # N members each declare axum: the descriptor cites N manifests. The record keeps
        # them once for the package, and the bookkeeping visits each once: when it is
        # recorded, and when a removal is judged against unproved manifests.
        for members in (16, 32, 64):
            manifests = [f"crates/m{n}/Cargo.toml" for n in range(members)]
            measured = self.declared(*TREE, *(self.declaration(source=f"crates/m{n}/src/lib.rs")
                                              for n in range(members)))
            measured["externalPackages"][0]["evidence"] = [
                {"kind": "manifest", "path": path, "section": "dependencies"}
                for path in manifests]
            RR.PREREQUISITE_VISITS[0] = 0
            record, _ = RR.summarize(measured)
            self.assertEqual(RR.PREREQUISITE_VISITS[0], members)
            needs = RR.recorded(record)["declarationManifestsByPackage"]
            self.assertEqual(sum(len(paths) for paths in needs.values()), members)
            # A clean removal from every member, with no unproved manifest: a notice, and no
            # prerequisite is read.
            gone, _ = RR.summarize(self.declared(*TREE))
            RR.PREREQUISITE_VISITS[0] = 0
            self.assertEqual(RR.compare(RR.recorded(record), gone)[0], "lower")
            self.assertEqual(RR.PREREQUISITE_VISITS[0], 0)
            # A dirty removal, an unrelated manifest unproved: still a notice, and the
            # package's list is read once.
            dirty, _ = RR.summarize(self.declared(*TREE, unproved=("tools/x/Cargo.toml",)))
            RR.PREREQUISITE_VISITS[0] = 0
            self.assertEqual(RR.compare(RR.recorded(record), dirty)[0], "lower")
            self.assertEqual(RR.PREREQUISITE_VISITS[0], members)

    # #1569: a nested member's declaration also needs its own workspace root, which the
    # CLI payload's `nestedWorkspaceRoots` carries. First added with the results before the
    # fix; "Expected change" marks what it changed.
    GEN = "tools/gen/src/lib.rs"

    # The members of each nested root of the fixture. `tools/gen` is under `tools`, and so
    # is the disjoint workspace `tools/service`, whose member is `app`.
    MEMBERS = {"tools/Cargo.toml": ["tools/gen/Cargo.toml"],
               "tools/service/Cargo.toml": ["tools/service/app/Cargo.toml"],
               "other/Cargo.toml": ["other/quiet/Cargo.toml"]}

    def nested(self, *instances, proved=("other/Cargo.toml", "tools/Cargo.toml"),
               unproved=(), manifest="tools/gen/Cargo.toml"):
        """`declared` for a member of a nested workspace, with the proved nested roots and
        the retained nested manifests that are no proved root."""
        measured = self.declared(*instances, manifest=manifest)
        entry = lambda path: {"sourceSetId": "source-set:v1:0", "path": path}
        if proved or unproved:
            measured["nestedWorkspaceRoots"] = {
                "proved": [{**entry(path), "members": self.MEMBERS[path]} for path in proved],
                "unproved": [entry(path) for path in unproved]}
        return measured

    def nested_loss(self, record, **roots):
        """compare's verdict for `record` against a tree whose declaration is gone, and
        whether an update is refused."""
        measured, _ = RR.summarize(self.nested(*TREE, **roots))
        return (RR.compare(RR.recorded(record), measured)[0],
                RR.update_refusal(RR.recorded(record), measured, False)[0])

    def test_a_declaration_gone_with_its_nested_root_proof(self):
        record, _ = RR.summarize(self.nested(*TREE, self.declaration(source=self.GEN)))
        # The package's list of the manifests it needs is as before. Expected change: the
        # record keeps the member's own root apart (#1582 review), and not `other`'s.
        self.assertEqual(record["declarationManifestsByPackage"],
                         {self.AXUM_JSON: ["tools/gen/Cargo.toml"]})
        self.assertEqual(record["declarationRootsByPackage"],
                         {self.AXUM_JSON: ["tools/Cargo.toml"]})
        self.assertNotIn("nestedUnprovedManifests", RR.recorded(record))
        # The field is written and read back.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, record)
            self.assertEqual(RR.recorded(RR.read_record(path)), RR.recorded(record))
            # A malformed field is no record.
            written = json.loads(path.read_text())
            written["declarationRootsByPackage"] = {self.AXUM_JSON: []}
            path.write_text(json.dumps(written))
            with self.assertRaises(RR.Failed):
                RR.read_record(path)
        # The root `tools/Cargo.toml` stopped parsing, or is refused: the member's
        # declaration vanished unjudged. Expected change: lost coverage, not a fix.
        self.assertEqual(
            self.nested_loss(record, proved=("other/Cargo.toml",),
                             unproved=("tools/Cargo.toml",)),
            ("fail", True))
        # A record without the field reads as before.
        without = RR.recorded(record)
        del without["declarationRootsByPackage"]
        measured, _ = RR.summarize(self.nested(*TREE, proved=("other/Cargo.toml",),
                                               unproved=("tools/Cargo.toml",)))
        self.assertEqual(RR.compare(without, measured)[0], "lower")
        # The member's own manifest in the nested list, its root still proved, is no root:
        # rules check would list it in unprovedManifests when its root still claims it.
        self.assertEqual(self.nested_loss(record, unproved=("tools/gen/Cargo.toml",)),
                         ("lower", False))
        measured, _ = RR.summarize(self.nested(*TREE, proved=("other/Cargo.toml",),
                                               unproved=("tools/Cargo.toml",)))
        self.assertIn(f"  {self.GEN} -> {self.AXUM_JSON} [rule $declarations]: deviating "
                      "references recorded 0, measured 0; Cargo manifests it needs newly "
                      "prove nothing: tools/Cargo.toml",
                      RR.compare(RR.recorded(record), measured)[1])
        # The controls. The declaration was removed with its root still proved.
        self.assertEqual(self.nested_loss(record), ("lower", False))
        # Another workspace's root broke.
        self.assertEqual(
            self.nested_loss(record, proved=("tools/Cargo.toml",),
                             unproved=("other/Cargo.toml",)),
            ("lower", False))
        # The root is no longer retained.
        self.assertEqual(self.nested_loss(record, proved=("other/Cargo.toml",)),
                         ("lower", False))

    def test_a_root_above_a_declarations_own_root_is_no_prerequisite(self):
        # `app` is a member of `tools/service`, a disjoint workspace under `tools`.
        both = ("tools/Cargo.toml", "tools/service/Cargo.toml")
        app = "tools/service/app/Cargo.toml"
        record, _ = RR.summarize(self.nested(
            *TREE, self.declaration(source="tools/service/app/src/lib.rs"), proved=both,
            manifest=app))
        # The dependency is removed and `tools/Cargo.toml` is corrupted: a fix.
        self.assertEqual(
            self.nested_loss(record, proved=both[1:], unproved=both[:1], manifest=app),
            ("lower", False))
        # Its own root is corrupted. Expected change: lost coverage.
        self.assertEqual(
            self.nested_loss(record, proved=both[:1], unproved=both[1:], manifest=app),
            ("fail", True))

    def test_a_checkout_member_manifest_is_no_nested_root(self):
        # The review of ef46cc3f: a record that cites `crates/app/Cargo.toml`, an ordinary
        # member of the checkout's root and never a nested root. The member is removed from
        # the workspace and its retained manifest is left unparsable: rules check lists it
        # in `nestedWorkspaceRoots.unproved` only, and the diff has no nested prerequisite
        # for it. Expected change: lower, as the ratchet before #1569 gives, where
        # ef46cc3f failed and refused the update.
        record, _ = RR.summarize(self.declared(*TREE, self.declaration()))
        self.assertEqual(record["declarationManifestsByPackage"],
                         {self.AXUM_JSON: ["crates/app/Cargo.toml"]})
        self.assertNotIn("declarationRootsByPackage", RR.recorded(record))
        measured = self.declared(*TREE)
        measured["nestedWorkspaceRoots"] = {"proved": [], "unproved": [
            {"sourceSetId": "source-set:v1:0", "path": "crates/app/Cargo.toml"}]}
        measured, _ = RR.summarize(measured)
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")
        self.assertEqual(RR.update_refusal(RR.recorded(record), measured, False)[0], False)

    def test_a_package_citing_no_manifest_takes_no_nested_file_as_a_root(self):
        # #1269's fallback and no more: an unreadable nested file is no evidence of a
        # prerequisite, for a package with no cited manifest or an older record.
        record, _ = RR.summarize(self.nested(
            *TREE, self.declaration(source=self.GEN), manifest=None))
        self.assertEqual(
            self.nested_loss(record, proved=("other/Cargo.toml",),
                             unproved=("tools/Cargo.toml",), manifest=None),
            ("lower", False))
        record = RR.recorded(record)
        del record["declarationManifestsByPackage"]
        measured, _ = RR.summarize(self.nested(
            *TREE, proved=("other/Cargo.toml",), unproved=("tools/Cargo.toml",)))
        self.assertEqual(RR.compare(record, measured)[0], "lower")
        # A record written before #1569 lists the member's manifest and not its root: it
        # reads as before.
        record, _ = RR.summarize(self.declared(
            *TREE, self.declaration(source=self.GEN), manifest="tools/gen/Cargo.toml"))
        self.assertEqual(record["declarationManifestsByPackage"],
                         {self.AXUM_JSON: ["tools/gen/Cargo.toml"]})
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")

    def test_an_excepted_access_pair_joins_the_excepted_map(self):
        # #1266: an excepted access-rule pair is checked for lost coverage like a
        # `$layers` one.
        tree = (*TREE, row("deviates", 2, excepted=True, rule="listeners",
                           source="src/testing.rs"))
        record, _ = RR.summarize(payload(*tree))
        self.assertEqual(record["exceptedReferencesByRule"],
                         {"listeners": {"src/testing.rs": {STORAGE_JSON: 2}}})
        self.assertEqual(RR.recorded(record)["unknownReferencesBySource"],
                         {"src/http.rs": 2, "src/testing.rs": 0})
        measured, _ = RR.summarize(payload(
            *TREE, row("unknown", 2, destination=None, source="src/testing.rs")))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertEqual(lines[1], f"  src/testing.rs -> {STORAGE_JSON} [rule listeners] "
                         "(excepted): excepted references recorded 2, measured 0; unknown "
                         "references from src/testing.rs: recorded 0, measured 2 (+2)")

    # #1475: a `within` pair of the `listeners` layer, src/a.rs -> src/b.rs.
    def within(self, references, excepted=False):
        return row("deviates", references, excepted=excepted, rule="quiet", source="src/a.rs",
                   destination={**NATIVE, "path": "src/b.rs"}, layer="listeners",
                   destination_layer="listeners")

    WITHIN_PAIR = ("quiet", "src/a.rs", '{"language":"rust","path":"src/b.rs"}')

    def test_a_within_pair_records_its_sources_calls_not_judged(self):
        measured, _ = RR.summarize(payload(
            *TREE, self.within(2), row("deviates", 3, rule="db-only-from-storage"),
            unjudged=(("src/a.rs", 1), ("src/c.rs", 4))))
        self.assertEqual(measured["unjudgedCallsBySource"], {"src/a.rs": 1, "src/c.rs": 4})
        # Only the source of a `within` pair is recorded: not src/http.rs, whose rule
        # pair is between layers, and not src/c.rs, which has no pair.
        self.assertEqual(RR.recorded(measured)["unjudgedCallsBySource"], {"src/a.rs": 1})

    def test_a_within_pair_whose_calls_become_unproven_is_lost_coverage(self):
        # The pair's calls were judged; its binding went stale, so its one call is not
        # judged any more and the pair is gone. No reference became unknown.
        record, _ = RR.summarize(payload(*TREE, self.within(1)))
        self.assertEqual(RR.recorded(record)["unjudgedCallsBySource"], {"src/a.rs": 0})
        measured, _ = RR.summarize(payload(*TREE, unjudged=(("src/a.rs", 1),)))
        self.assertEqual(measured["unknownReferences"], record["unknownReferences"])
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], '  src/a.rs -> {"language":"rust","path":"src/b.rs"} '
                         "[rule quiet]: deviating references recorded 1, measured 0; calls "
                         "not judged from src/a.rs: recorded 0, measured 1 (+1)")
        refused, lines = RR.update_refusal(RR.recorded(record), measured, False)
        self.assertTrue(refused)
        self.assertIn("more calls not judged", lines[1])
        self.assertFalse(RR.update_refusal(RR.recorded(record), measured, True)[0])

    def test_a_within_pair_with_fewer_judged_calls_on_more_not_judged_is_lost_coverage(self):
        record, _ = RR.summarize(payload(*TREE, self.within(3), unjudged=(("src/a.rs", 2),)))
        measured, _ = RR.summarize(payload(*TREE, self.within(2), unjudged=(("src/a.rs", 3),)))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("calls not judged from src/a.rs: recorded 2, measured 3 (+1)", lines[1])
        # With both rises, the line names both.
        measured, _ = RR.summarize(payload(
            *TREE, self.within(2), row("unknown", 1, destination=None, source="src/a.rs"),
            unjudged=(("src/a.rs", 3),)))
        lines = RR.compare(RR.recorded(record), measured)[1]
        self.assertTrue(lines[1].endswith("unknown references from src/a.rs: recorded 0, "
                                          "measured 1 (+1); calls not judged from src/a.rs: "
                                          "recorded 2, measured 3 (+1)"), lines[1])

    def test_an_excepted_within_pair_whose_calls_become_unproven_is_lost_coverage(self):
        record, _ = RR.summarize(payload(*TREE, self.within(1, excepted=True)))
        self.assertEqual(RR.recorded(record)["unjudgedCallsBySource"], {"src/a.rs": 0})
        measured, _ = RR.summarize(payload(*TREE, unjudged=(("src/a.rs", 1),)))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("[rule quiet] (excepted): excepted references recorded 1, measured 0; "
                      "calls not judged from src/a.rs", lines[1])

    def test_unchanged_calls_not_judged_stay_equal(self):
        tree = (*TREE, self.within(2))
        record, _ = RR.summarize(payload(*tree, unjudged=(("src/a.rs", 5),)))
        measured, _ = RR.summarize(payload(*tree, unjudged=(("src/a.rs", 5), ("src/c.rs", 1))))
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "equal")
        # A fall in the pair on unchanged or fewer calls not judged is progress, a notice.
        for calls in (5, 4):
            measured, _ = RR.summarize(payload(*TREE, self.within(1),
                                               unjudged=(("src/a.rs", calls),)))
            self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")

    def test_more_calls_not_judged_without_a_fall_is_a_notice(self):
        record, _ = RR.summarize(payload(*TREE, self.within(2)))
        measured, _ = RR.summarize(payload(*TREE, self.within(2), unjudged=(("src/a.rs", 3),)))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "lower")
        self.assertIn("  calls not judged from src/a.rs: recorded 0, measured 3", lines)

    def test_calls_not_judged_never_make_a_layers_pair_lost_coverage(self):
        # src/a.rs has a `within` pair and a `$layers` deviation; the `$layers` one falls
        # while calls not judged rise, which says nothing about a `$layers` pair.
        layers = row("deviates", 2, source="src/a.rs", destination={**NATIVE, "path": "src/x.rs"})
        record, _ = RR.summarize(payload(*TREE, self.within(1), layers))
        measured, _ = RR.summarize(payload(*TREE, self.within(1), unjudged=(("src/a.rs", 4),)))
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")

    # #1273: two files that both call `GET /api/items/{id}` under `[[centralize]]`.
    ENDPOINT = {"kind": "endpoint", "method": "GET", "pathTemplate": "/api/items/{id}"}
    ENDPOINT_JSON = '{"kind":"endpoint","method":"GET","pathTemplate":"/api/items/{id}"}'

    def owner(self, source, references, status="deviates"):
        return row(status, references, rule="one-owner", source=source,
                   destination=self.ENDPOINT, layer=None)

    def test_an_endpoint_pair_is_keyed_by_its_method_and_template(self):
        measured, _ = RR.summarize(payload(*TREE, self.owner("web/a.js", 2),
                                           self.owner("web/b.js", 1)))
        self.assertEqual(measured["deviatingReferencesByRule"]["one-owner"],
                         {"web/a.js": {self.ENDPOINT_JSON: 2},
                          "web/b.js": {self.ENDPOINT_JSON: 1}})
        # A resource is no module: neither external nor a `within` pair.
        self.assertEqual(measured["withinSources"], [])

    def test_a_resource_pair_that_falls_on_a_partners_unknown_rise_is_lost_coverage(self):
        # web/b.js's call became unresolved: web/a.js's deviation is gone with it, though
        # web/a.js has no more unknown references.
        record, _ = RR.summarize(payload(*TREE, self.owner("web/a.js", 2),
                                         self.owner("web/b.js", 1)))
        measured, _ = RR.summarize(payload(
            *TREE, self.owner("web/a.js", 2, status="conforms"),
            row("unknown", 1, rule="one-owner", source="web/b.js", destination=None,
                layer=None)))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertIn(f"  web/a.js -> {self.ENDPOINT_JSON} [rule one-owner]: deviating "
                      "references recorded 2, measured 0; unknown references from web/b.js: "
                      "recorded 0, measured 1 (+1)", lines)
        self.assertIn(f"  web/b.js -> {self.ENDPOINT_JSON} [rule one-owner]: deviating "
                      "references recorded 1, measured 0; unknown references from web/b.js: "
                      "recorded 0, measured 1 (+1)", lines)

    def test_a_resource_pair_that_falls_with_no_owner_rise_is_a_notice(self):
        # The second caller moved into web/a.js: the deviation is really fixed.
        record, _ = RR.summarize(payload(*TREE, self.owner("web/a.js", 2),
                                         self.owner("web/b.js", 1)))
        measured, _ = RR.summarize(payload(
            *TREE, self.owner("web/a.js", 3, status="conforms"),
            row("unknown", 1, destination=None, source="web/c.js")))
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")

    def test_an_access_only_endpoint_pair_that_falls_on_unresolved_calls_is_lost_coverage(self):
        # #1500 review: with no `[[centralize]]`, a forbidden caller whose call became
        # unreadable leaves no unknown row; its unresolved endpoint calls are its source's
        # unknown evidence.
        access = row("deviates", 1, rule="items-via-api", source="web/page.js",
                     destination=self.ENDPOINT, layer="web")
        record, _ = RR.summarize({**payload(*TREE, access), "unresolvedEndpointCalls": []})
        measured, _ = RR.summarize({**payload(*TREE), "unresolvedEndpointCalls": [
            {"target": {**NATIVE, "path": "web/page.js"}, "calls": 1}]})
        # The calls are no instance, so no total counts them.
        self.assertEqual(measured["unknownReferences"], record["unknownReferences"])
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn(f"  web/page.js -> {self.ENDPOINT_JSON} [rule items-via-api]: deviating "
                      "references recorded 1, measured 0; unknown references from "
                      "web/page.js: recorded 0, measured 1 (+1)", lines)
        refused, _ = RR.update_refusal(RR.recorded(record), measured, False)
        self.assertTrue(refused)

    def test_a_module_pairs_partner_never_counts(self):
        # Only resource pairs share their deviation; another source of a module pair of
        # the same rule says nothing about this one.
        destination = {**NATIVE, "path": "src/db.rs"}
        record, _ = RR.summarize(payload(
            *TREE, row("deviates", 2, rule="db", source="src/a.rs", destination=destination),
            row("deviates", 1, rule="db", source="src/c.rs", destination=destination)))
        measured, _ = RR.summarize(payload(
            *TREE, row("deviates", 1, rule="db", source="src/c.rs", destination=destination),
            row("unknown", 1, destination=None, source="src/c.rs")))
        self.assertEqual(RR.compare(RR.recorded(record), measured)[0], "lower")

    # #1267: a production file no layer covers, under `unassigned = "forbid"`.
    UNASSIGNED = row("deviates", 0, rule="$unassigned", source="src/new.rs", destination=None,
                     layer=None)

    def test_an_unassigned_file_is_a_rule_pair_with_a_null_destination(self):
        measured, _ = RR.summarize(payload(*TREE, self.UNASSIGNED, unassigned=["src/new.rs"]))
        self.assertEqual(measured["deviatingReferencesByRule"],
                         {"$unassigned": {"src/new.rs": {"null": 0}}})
        self.assertEqual((measured["deviatingPairs"], measured["deviatingReferences"]), (2, 4))
        self.assertEqual(measured["unlayeredPaths"], ["src/new.rs"])
        record, _ = RR.summarize(payload(*TREE))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("  new deviating pair: src/new.rs -> null [rule $unassigned] "
                      "(0 references)", lines)
        self.assertIn("  no layer of .trellis/rules.toml covers src/new.rs", lines)
        # The record keeps it, and the same measurement holds against it.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, measured)
            self.assertEqual(RR.compare(RR.read_record(path), measured)[0], "equal")

    def test_a_gone_unassigned_file_is_a_named_notice_never_lost_coverage(self):
        # Mapping the file to a layer removes the instance; its references, now judged or
        # unknown, never make it lost coverage, since it recorded none.
        record, _ = RR.summarize(payload(*TREE, self.UNASSIGNED, unassigned=["src/new.rs"]))
        measured, _ = RR.summarize(payload(
            *TREE, row("unknown", 3, destination=None, source="src/new.rs")))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "lower")
        self.assertIn("  src/new.rs -> null [rule $unassigned]: deviating references "
                      "recorded 0, measured 0 (gone)", lines)
        self.assertIn("  deviatingPairs: recorded 2, measured 1", lines)
        self.assertEqual(RR.update_refusal(RR.recorded(record), measured, False)[0], False)

    def test_the_record_with_rule_pairs_round_trips(self):
        measured, _ = RR.summarize(payload(
            *TREE, row("deviates", 2, rule="db-only-from-storage"),
            row("deviates", 1, excepted=True, rule="listeners", source="src/testing.rs"),
            self.within(1), unjudged=(("src/a.rs", 2), ("src/c.rs", 1))))
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, measured)
            self.assertEqual(RR.recorded(RR.read_record(path)), RR.recorded(measured))
            self.assertEqual(RR.compare(RR.read_record(path), measured)[0], "equal")

    def test_counts_that_disagree_with_the_instances_are_refused(self):
        measured = payload(*TREE)
        measured["counts"]["comparable"] += 1
        with self.assertRaisesRegex(RR.Failed, "counts disagree"):
            RR.summarize(measured)

    def test_a_new_standard_library_import_in_a_tool_does_not_fail(self):
        record, _ = RR.summarize(payload(*TREE))
        added = row("unknown", 1, destination=stdlib("json"), source="tools/rules-ratchet.py")
        measured, (external, _) = RR.summarize(payload(*TREE, added))
        self.assertEqual(external, 2)
        self.assertEqual(measured, record)
        self.assertEqual(RR.compare(record, measured)[0], "equal")

    def test_a_new_first_party_upward_reference_fails(self):
        record, _ = RR.summarize(payload(*TREE))
        upward = row("deviates", 1, source="src/storage.rs",
                     destination={**NATIVE, "path": "src/http.rs"})
        measured, _ = RR.summarize(payload(*TREE, upward))
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("deviations rose", lines[0])
        self.assertIn("deviatingPairs: recorded 1, measured 2", lines[1])
        self.assertIn("deviatingReferences: recorded 4, measured 5", lines[2])

    def test_a_new_unresolved_first_party_reference_is_a_notice(self):
        record, _ = RR.summarize(payload(*TREE))
        measured, _ = RR.summarize(payload(*TREE, row("unknown", 1, destination=None)))
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "lower")
        self.assertIn("  unknownReferences: recorded 2, measured 3", lines)

    def test_a_deviation_that_becomes_unresolved_is_lost_coverage(self):
        record, _ = RR.summarize(payload(*TREE))
        measured, _ = RR.summarize(payload(row("unknown", 4, destination=None), *TREE[1:]))
        verdict, lines = RR.compare(record, measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], "  src/http.rs -> src/storage.rs: deviating references "
                         "recorded 4, measured 0; unknown references from src/http.rs: "
                         "recorded 2, measured 6 (+4)")

    def test_an_excepted_reference_that_becomes_unresolved_is_lost_coverage(self):
        # #1211 regression, from payloads: src/testing.rs has only an excepted pair, its
        # reference turns unknown, and its unknown count rises.
        tree = (*TREE, row("deviates", 2, excepted=True, source="src/testing.rs"))
        record, _ = RR.summarize(payload(*tree))
        self.assertEqual(RR.recorded(record)["unknownReferencesBySource"],
                         {"src/http.rs": 2, "src/testing.rs": 0})
        measured, _ = RR.summarize(payload(
            *TREE, row("unknown", 2, destination=None, source="src/testing.rs")))
        self.assertEqual((measured["deviatingPairs"], measured["deviatingReferences"]),
                         (record["deviatingPairs"], record["deviatingReferences"]))
        verdict, lines = RR.compare(RR.recorded(record), measured)
        self.assertEqual(verdict, "fail")
        self.assertIn("lost coverage", lines[0])
        self.assertEqual(lines[1], "  src/testing.rs -> src/storage.rs (excepted): excepted "
                         "references recorded 2, measured 0; unknown references from "
                         "src/testing.rs: recorded 0, measured 2 (+2)")

    def test_a_file_split_that_adds_an_unknown_pair_passes(self):
        # One source's unresolved references become two sources' (#1087): one more
        # unknown pair, the same unknown references.
        whole = row("unknown", 22, destination=None, source="src/scip_admission.rs")
        halves = (row("unknown", 17, destination=None, source="src/producer_pin.rs"),
                  row("unknown", 5, destination=None, source="src/scip_admission.rs"))
        record, _ = RR.summarize(payload(*TREE, whole))
        measured, _ = RR.summarize(payload(*TREE, *halves))
        self.assertEqual(measured["unknownPairs"], record["unknownPairs"] + 1)
        self.assertEqual(measured["unknownReferences"], record["unknownReferences"])
        self.assertEqual(RR.compare(record, measured)[0], "lower")

    def test_the_record_round_trips_byte_for_byte(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            # A measurement: pairs in no order, and every file's unknown references.
            measured = figures()
            measured["deviatingReferencesByPair"] = dict(reversed(
                measured["deviatingReferencesByPair"].items()))
            measured["unlayeredPaths"] = []
            RR.write_record(path, measured)
            first = path.read_bytes()
            # The record keeps the number of unlayered files, not their paths (#1393).
            self.assertEqual(json.loads(first)["unlayeredFiles"], 0)
            self.assertNotIn("unlayeredPaths", json.loads(first))
            written = RR.read_record(path)
            self.assertEqual({key: written[key] for key in RECORD}, RECORD)
            self.assertEqual(list(written["deviatingReferencesByPair"]), ["src/http.rs", "src/store.rs"])
            # The unknown references of every deviating or excepted pair's source, and of
            # no other file.
            self.assertEqual(written["unknownReferencesBySource"],
                             {"src/http.rs": 5, "src/store.rs": 20, "src/testing.rs": 8})
            self.assertEqual(RR.compare(written, measured)[0], "equal")
            RR.write_record(path, RR.read_record(path))
            self.assertEqual(path.read_bytes(), first)

    def test_the_record_says_what_it_counts(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, RECORD)
            written = json.loads(path.read_text())
            self.assertEqual(list(written), ["schemaVersion", "population", "rule", "measurement", *RR.KEYS,
                                             "deviatingReferencesByPair", "exceptedReferencesByPair",
                                             "deviatingReferencesByRule", "exceptedReferencesByRule",
                                             "unknownReferencesBySource", "unjudgedCallsBySource"])
            self.assertIn("externalPackage", written["population"])
            self.assertIn("synthetic cohort templates", written["population"])
            self.assertIn("--accept-unknown-rise", written["rule"])
            self.assertIn("renames are not detected", written["rule"])
            self.assertIn("deviatingReferencesByPair or exceptedReferencesByPair", written["rule"])
            self.assertIn("unlayeredFiles is the number", written["rule"])
            # A record of an earlier version or shape is refused: version 3 had the
            # totals only (#1140), version 4 no excepted pairs (#1211), version 5 no
            # unlayered files (#1393).
            totals = {key: RECORD[key] for key in RR.KEYS}
            version_4 = {key: value for key, value in written.items()
                         if key != "exceptedReferencesByPair"}
            for old in ({**written, "schemaVersion": 3}, {"schemaVersion": 3, **totals},
                        {**version_4, "schemaVersion": 4,
                         "unknownReferencesBySource": {"src/http.rs": 5, "src/store.rs": 20}},
                        {**{key: value for key, value in written.items()
                            if key != "unlayeredFiles"}, "schemaVersion": 5},
                        {key: value for key, value in written.items()
                         if key != "unlayeredFiles"},
                        {key: value for key, value in written.items()
                         if key != "unknownReferencesBySource"},
                        {**written, "unknownReferencesBySource": {"src/store.rs": 20,
                                                                  "src/http.rs": 5}},
                        {**written, "exceptedReferencesByPair": {"src/testing.rs": {"src/store.rs": -1}}},
                        # #1266: the rule maps are required and nested by rule.
                        {key: value for key, value in written.items()
                         if key != "deviatingReferencesByRule"},
                        {**written, "deviatingReferencesByRule": {"src/a.rs": {"x": 1}}},
                        # #1475: version 7 had no calls not judged; they are required,
                        # and only for the source of a pair of a rule other than $layers.
                        {**written, "schemaVersion": 7},
                        {key: value for key, value in written.items()
                         if key != "unjudgedCallsBySource"},
                        {**written, "unjudgedCallsBySource": {"src/http.rs": 1}},
                        {**written, "unjudgedCallsBySource": {"src/cli.rs": -1}}):
                path.write_text(json.dumps(old))
                with self.assertRaisesRegex(RR.Failed, "--update"):
                    RR.read_record(path)

    # #1569: version-8 records written before `declarationRootsByPackage`, copied byte for
    # byte from main at 3e1aa36b and from #1577 at 5ee1ff02. Each is read from disk as a
    # record without the field, older ones included, must be.
    LEGACY = ("record-v8-main.json", "record-v8-1577.json")

    def test_a_legacy_version_8_record_on_disk_reads_as_before(self):
        # Expected change: each reads, where 29af3d88 rejected both, and compares as it
        # does on main.
        for name in self.LEGACY:
            path = RR.ROOT / "tests/fixtures/rules-ratchet" / name
            record = RR.read_record(path)
            self.assertEqual(record, json.loads(path.read_text()), name)
            self.assertNotIn("declarationRootsByPackage", record, name)
            self.assertEqual(RR.compare(record, record)[0], "equal", name)
            # A measurement with a nested manifest that is no proved root, and no other
            # change, is no lost coverage for a record without the field.
            measured = dict(record, nestedUnprovedManifests=["tools/Cargo.toml"])
            self.assertEqual(RR.compare(record, measured)[0], "equal", name)
            self.assertEqual(RR.update_refusal(record, measured, False)[0], False, name)
        # The record this script writes keeps the same description, so it reads too.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "record.json"
            RR.write_record(path, RR.read_record(
                RR.ROOT / "tests/fixtures/rules-ratchet" / self.LEGACY[0]))
            self.assertEqual(json.loads(path.read_text()), json.loads(
                (RR.ROOT / "tests/fixtures/rules-ratchet" / self.LEGACY[0]).read_text()))

    def test_the_checked_in_record_is_well_formed(self):
        record = RR.read_record(RR.RECORD)
        self.assertEqual(RR.compare(record, record)[0], "equal")
        flat = RR.pairs(record)
        self.assertEqual((len(flat), sum(flat.values())),
                         (record["deviatingPairs"], record["deviatingReferences"]))


def source_extensions():
    """The extensions Trellis indexes, from the product's own table: `SOURCE_EXTENSIONS`
    in src/capture_records.rs."""
    text = (RR.ROOT / "src/capture_records.rs").read_text()
    table = re.search(r"const SOURCE_EXTENSIONS: [^=]*= &\[(.*?)\];", text, re.S).group(1)
    return re.findall(r'\("(\w+)", "\w+"\)', table)


def path_pattern(glob):
    """A `paths` glob of .trellis/rules.toml as a regular expression over a path's UTF-8
    bytes, as the product matches it: globset with `literal_separator`, under the grammar
    src/rules/parse.rs admits (`pattern`) and src/rules/glob_language.rs restates. `*` and
    `?` consume bytes and never a `/`; `**` is a whole component, a leading one matching
    zero or more directories, a middle one too, a last one everything below."""
    if (re.search(r"[\0\\\[\]{}!:]", glob)
            or any(component in ("", ".", "..") for component in glob.split("/"))):
        raise ValueError(f"not a glob the rules admit: {glob!r}")
    components = []
    for component in glob.split("/"):
        if "**" in component and component != "**":
            raise ValueError(f"not a glob the rules admit: {glob!r}")
        if component != "**" or components[-1:] != ["**"]:
            components.append(component)
    if components == ["**"]:
        return re.compile(rb".*\Z", re.S)
    out = b""
    for index, component in enumerate(components):
        if component != "**":
            if index and components[index - 1] != "**":
                out += b"/"
            out += b"".join({"*": b"[^/]*", "?": b"[^/]"}.get(part) or re.escape(part.encode())
                            for part in re.split(r"([*?])", component))
        elif index == 0:
            out += b"(?:.*/)?"
        elif index + 1 == len(components):
            out += b"/.*"
        else:
            out += b"(?:/|/.*/)"
    return re.compile(out + rb"\Z", re.S)


def extension(path):
    """A path's extension as Rust's `Path::extension` gives it, which is what the product
    reads: the file name's text after its last dot, and none for a name with no dot or
    whose only dot is its first character."""
    stem, dot, after = path.rsplit("/", 1)[-1].rpartition(".")
    return after if dot and stem else None


def unlayered(paths, globs, extensions):
    """The source files among `paths` that none of `globs` matches."""
    patterns = [path_pattern(glob) for glob in globs]
    return [path for path in paths if extension(path) in extensions
            and not any(pattern.match(path.encode()) for pattern in patterns)]


class Layers(unittest.TestCase):
    """What the nightly measurement would find a day late (#1522), read from the files
    alone: no build, no index. It asks only whether some layer's pattern matches, not
    which layer wins."""

    def test_every_tracked_source_file_has_a_layer(self):
        import tomllib
        rules = tomllib.loads((RR.ROOT / ".trellis/rules.toml").read_text())
        globs = [glob for layer in rules["layers"].values() for glob in layer["paths"]]
        tracked = subprocess.run(["git", "ls-files", "-z"], cwd=RR.ROOT, check=True,
                                 capture_output=True, text=True).stdout.split("\0")
        self.assertEqual(unlayered(tracked, globs, source_extensions()), [],
                         "no layer of .trellis/rules.toml covers these files; map each "
                         "to a layer")

    def test_every_indexed_extension_is_checked(self):
        extensions = source_extensions()
        self.assertEqual(sorted(extensions), ["cjs", "cts", "java", "js", "jsx", "mjs",
                                              "mts", "py", "rs", "ts", "tsx"])
        files = [f"new/file.{extension}" for extension in extensions]
        self.assertEqual(unlayered(files + ["new/file.json", "new/rs"], ["src/**"],
                                   extensions), files)
        # A dotfile has no extension; a dotfile with a second dot has one.
        self.assertEqual(unlayered(["new/.rs", "new/.x.rs", "new.rs/a", ".rs", "a.rs"],
                                   ["src/**"], extensions), ["new/.x.rs", "a.rs"])
        self.assertEqual(unlayered(files, ["new/**"], extensions), [])

    def test_a_glob_matches_as_globset_matches_it(self):
        for glob, matches, misses in (
                # `**/` matches zero directories, in the middle and at the start.
                ("src/**/file.rs", ["src/file.rs", "src/a/file.rs", "src/a/b/file.rs"],
                 ["src/afile.rs", "file.rs"]),
                ("**/file.rs", ["file.rs", "a/b/file.rs"], ["afile.rs"]),
                ("a/**/**/b", ["a/b", "a/c/b"], ["ab"]),
                # A last `**` needs its slash; alone it matches every path.
                ("src/**", ["src/a", "src/a/b.rs"], ["src", "srca/b"]),
                ("**", ["a", "a/b.rs"], []),
                # `?` is one byte, so never a two-byte character, and never a slash.
                ("src/?.rs", ["src/a.rs"], ["src/é.rs", "src/ab.rs", "src//.rs"]),
                ("src/??.rs", ["src/é.rs", "src/ab.rs"], ["src/a.rs"]),
                ("tools/*.py", ["tools/a.py", "tools/.py"], ["tools/a/b.py", "tools/a.pyc"]),
                ("src/a+b.rs", ["src/a+b.rs"], ["src/aab.rs"])):
            pattern = path_pattern(glob)
            for path in matches:
                self.assertTrue(pattern.match(path.encode()), (glob, path))
            for path in misses:
                self.assertFalse(pattern.match(path.encode()), (glob, path))
        for glob in ("src/[ab].rs", "src/{a,b}.rs", "src/a**", "src//a", "!src", "",
                     "src/a:b.rs", "./src/a.rs", "src/./a.rs", "src/../a.rs", "/src/a.rs"):
            with self.assertRaises(ValueError, msg=glob):
                path_pattern(glob)

class Outcomes(unittest.TestCase):
    """The exit status says whether a comparison was made (spec G1, nightly)."""
    MISSING = ["scip-typescript is missing (no launcher on the declared PATH)"]

    def test_missing_producers_are_a_notice_on_request(self):
        code, line = RR.without_producers(self.MISSING, required=False)
        self.assertEqual(code, 0)
        self.assertTrue(line.startswith("rules ratchet NOT RUN: "), line)
        self.assertIn(self.MISSING[0], line)

    def test_required_producers_that_are_missing_fail_as_not_measured(self):
        code, line = RR.without_producers(self.MISSING, required=True)
        self.assertEqual(code, RR.NOT_MEASURED)
        self.assertTrue(line.startswith("rules ratchet FAILED: not measured: "), line)
        self.assertIn(self.MISSING[0], line)
        self.assertIn("Nothing was compared", line)

    def run_main(self, check=None, argv=()):
        """main() with the measurement replaced by `check`, when one is given; returns
        (status, stderr)."""
        handlers = {signum: signal.getsignal(signum) for signum in (signal.SIGINT, signal.SIGTERM)}
        for name in ("check", "shut_down"):
            self.addCleanup(setattr, RR, name, getattr(RR, name))
        if check is not None:
            RR.check = check
        RR.shut_down = lambda trellis, daemon, home: RR.shutil.rmtree(home) or []
        self.addCleanup(setattr, RR.Signals, "cleaning", False)
        self.addCleanup(setattr, sys, "argv", sys.argv)
        sys.argv = ["rules-ratchet.py", *argv]
        out, err = io.StringIO(), io.StringIO()
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                return RR.main(), err.getvalue()
        finally:
            for signum, handler in handlers.items():
                signal.signal(signum, handler)

    def test_a_measurement_that_could_not_be_made_is_not_a_worse_one(self):
        def fails(*_):
            raise RR.Failed("producer run rust-analyzer: state failed, outcome None, producer_failed")
        code, err = self.run_main(fails)
        self.assertEqual(code, RR.NOT_MEASURED)
        self.assertIn("rules ratchet FAILED: not measured: producer run rust-analyzer", err)
        self.assertNotEqual(RR.NOT_MEASURED, RR.WORSE)

    def test_a_worse_measurement_keeps_its_own_status(self):
        self.assertEqual(self.run_main(lambda *_: RR.WORSE)[0], RR.WORSE)
        self.assertEqual(self.run_main(lambda *_: 0)[0], 0)

    def test_a_missing_record_is_not_measured(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "no-record.json"
            code, err = self.run_main(argv=["--record", str(missing), "--binary", "/bin/true"])
        self.assertEqual(code, RR.NOT_MEASURED)
        self.assertIn("rules ratchet FAILED: not measured: FileNotFoundError", err)
        self.assertIn("no-record.json", err)
        self.assertIn("Traceback", err)

    def test_a_missing_binary_is_not_measured(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "no-trellis"
            code, err = self.run_main(argv=["--binary", str(missing)])
        self.assertEqual(code, RR.NOT_MEASURED)
        self.assertIn("rules ratchet FAILED: not measured: FileNotFoundError", err)
        self.assertIn("no-trellis", err)

    def test_an_unexpected_exception_is_not_measured(self):
        def breaks(*_):
            raise KeyError("payload")
        code, err = self.run_main(breaks)
        self.assertEqual(code, RR.NOT_MEASURED)
        self.assertIn("rules ratchet FAILED: not measured: KeyError", err)


class NightlyClassifier(unittest.TestCase):
    """The nightly job names a layering outcome only from this script's own FAILED
    lines; the patterns it greps for must be the lines `compare` prints."""
    WORKFLOW = RR.ROOT / ".github/workflows/proptest-nightly.yml"

    def patterns(self):
        text = self.WORKFLOW.read_text()
        found = re.findall(r"if grep -E?q '(\^rules ratchet FAILED: [^']+)' \"\$out/ratchet\.log\"; "
                           r"then outcome=\"?(?:\$\{outcome:\+\$outcome, \})?([a-z-]+)", text)
        return {outcome: re.compile(pattern, re.MULTILINE) for pattern, outcome in found}

    def outcomes(self, log):
        return {outcome for outcome, pattern in self.patterns().items() if pattern.search(log)}

    def compared(self, pairs=None, unknown=None, **totals):
        return "\n".join(RR.compare(RECORD, figures(pairs, unknown, **totals))[1])

    def test_each_comparison_failure_is_named_from_its_own_line(self):
        self.assertEqual(set(self.patterns()), {"record-exceeded", "lost-coverage"})
        self.assertEqual(self.outcomes(self.compared(deviatingPairs=4)), {"record-exceeded"})
        self.assertEqual(self.outcomes(self.compared(partialFiles=2)), {"record-exceeded"})
        self.assertEqual(self.outcomes(self.compared(unlayeredFiles=1,
                                                     unlayeredPaths=["src/new.rs"])),
                         {"record-exceeded"})
        self.assertEqual(self.outcomes(self.compared(pairs={("src/web.rs", "src/storage.rs"): 1})),
                         {"record-exceeded"})
        lost = {"pairs": {STORAGE: 0}, "unknown": {"src/http.rs": 6}}
        self.assertEqual(self.outcomes(self.compared(**lost)), {"lost-coverage"})
        # #1475: a `within` pair that fell on more calls not judged.
        within = ("quiet", "src/a.rs", "src/b.rs")
        record = {**RECORD, "deviatingReferencesByRule": {"quiet": {"src/a.rs": {"src/b.rs": 1}}},
                  "unknownReferencesBySource": {**RECORD["unknownReferencesBySource"],
                                                "src/a.rs": 0},
                  "unjudgedCallsBySource": {"src/a.rs": 0}}
        measured = {**record, "deviatingReferencesByRule": {},
                    "unjudgedCallsBySource": {"src/a.rs": 1}}
        self.assertEqual(RR.pairs(record)[within], 1)
        log = "\n".join(RR.compare(record, measured)[1])
        self.assertEqual(self.outcomes(log), {"lost-coverage"})
        self.assertEqual(self.outcomes(self.compared(**lost, partialFiles=2)),
                         {"record-exceeded", "lost-coverage"})
        # The nightly summary is the log's last 40 lines, cut at 600 characters: the
        # line that names the pair is whole in it.
        named = [line for line in self.compared(**lost).splitlines() if "src/http.rs -> " in line]
        self.assertEqual(len(named), 1)
        self.assertLess(len(named[0]), 600)

    def test_an_exit_of_1_without_those_lines_is_not_a_layering_outcome(self):
        for log in ("Traceback (most recent call last):\nFileNotFoundError: no record\n",
                    "rules ratchet FAILED: not measured: producer run rust-analyzer\n",
                    self.compared(), ""):
            self.assertEqual(self.outcomes(log), set(), log)
        text = self.WORKFLOW.read_text()
        self.assertIn('[ -n "$outcome" ] || outcome=not-measured', text)
        self.assertNotIn("worse-than-record", text)

    def test_the_issue_explains_lost_coverage_by_the_per_pair_rule(self):
        # #1140: lost coverage can fail while the repo-wide unknown total falls, so the
        # issue's explanation must not speak of the totals.
        meaning = re.search(r"'lost-coverage': `([^`]+)`", self.WORKFLOW.read_text()).group(1)
        self.assertIn("its source file has more unknown references than recorded for it", meaning)
        self.assertIn("name each such pair", meaning)
        self.assertNotIn("deviations are below", meaning)

    def test_the_issue_explains_a_new_pair_as_the_record_exceeded(self):
        # A new deviating pair is `record-exceeded` even when no total rose.
        log = self.compared(pairs={STORAGE: 0, ("src/web.rs", "src/storage.rs"): 1})
        self.assertEqual(self.outcomes(log), {"record-exceeded"})
        self.assertNotIn("deviatingPairs: recorded", log)
        meaning = re.search(r"'record-exceeded': `([^`]+)`", self.WORKFLOW.read_text()).group(1)
        self.assertIn("a deviating pair was measured that the record does not have", meaning)


def done(code, stdout="", stderr=""):
    return subprocess.CompletedProcess([], code, stdout, stderr)


class Stub:
    """A trellis whose commands return the queued results."""

    def __init__(self, *results):
        self.results, self.calls = list(results), []

    def run(self, *args, timeout=None):
        self.calls.append(args)
        return self.results.pop(0) if len(self.results) > 1 else self.results[0]


class DeadlineRetry(unittest.TestCase):
    DEADLINE = done(1, stderr="trellis: waiting\nError: deadline_exceeded: Architecture is being computed\n")

    def test_a_deadline_is_asked_again_until_the_reply(self):
        stub = Stub(self.DEADLINE, self.DEADLINE, done(1, '{"payload": {}}', "Error: architecture deviations\n"))
        self.assertEqual(RR.rules_check(stub), {"payload": {}})
        self.assertEqual(len(stub.calls), 3)

    def test_another_error_that_mentions_a_deadline_is_not_asked_again(self):
        for other in (done(1, stderr="Error: invalid_rules: layer deadline_exceeded is unknown\n"),
                      done(2, stderr="Error: deadline_exceeded: not the CLI's failure exit\n")):
            stub = Stub(other)
            with self.assertRaisesRegex(RR.Failed, "rules check"):
                RR.rules_check(stub)
            self.assertEqual(len(stub.calls), 1)

    def test_deadlines_are_bounded(self):
        stub = Stub(self.DEADLINE)
        with self.assertRaisesRegex(RR.Failed, "deadline_exceeded"):
            RR.rules_check(stub)
        self.assertEqual(len(stub.calls), RR.RULES_ATTEMPTS)


class CatchUpRetry(unittest.TestCase):
    def setUp(self):
        self.now = 1000
        self.clock = Mock()
        self.clock.monotonic.side_effect = lambda: self.now
        self.clock.sleep.side_effect = self.advance
        clock_patch = patch.object(RR, "time", self.clock)
        clock_patch.start()
        self.addCleanup(clock_patch.stop)

    def advance(self, seconds):
        self.now += seconds

    def reply(self, *instances, catching_up=False, partial=False, older_basis=0,
              documents_catching_up=0, needs_reimport=0):
        measured = {**payload(*instances), "partial": partial,
                    "semanticDocumentStatus": {"olderBasis": older_basis,
                                               "catchingUp": documents_catching_up,
                                               "needsReimport": needs_reimport}}
        reply = {"payload": measured}
        if catching_up is not None:
            reply["catchingUp"] = catching_up
        return done(0, json.dumps(reply))

    def trellis(self, *replies):
        replies = iter(replies)
        trellis = Mock(spec=RR.Trellis)
        daemon = trellis.start_daemon.return_value
        daemon.poll.return_value = None
        daemon.returncode = 0
        trellis.run.side_effect = lambda *args, **_: (
            next(replies) if args == ("rules", "check") else done(0))
        producers = [{"name": name, "state": "ready"} for name, _ in RR.PRODUCERS]
        trellis.json.side_effect = lambda _, action, *args: {
            "doctor": {"producers": producers},
            "plan": {"planSha256": "test-plan"},
            "run": {"outcome": "imported"},
        }[action]
        return trellis

    def reads(self, trellis):
        return [read for read in trellis.run.call_args_list if read.args == ("rules", "check")]

    def run_main(self, trellis, *args):
        argv = ["rules-ratchet.py", "--binary", "/unused", *args]
        with patch.object(RR, "Trellis", return_value=trellis), \
                patch.object(RR, "signal"), patch.object(RR.Signals, "cleaning", False), \
                patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()) as out, \
                contextlib.redirect_stderr(io.StringIO()) as err:
            return RR.main(), out.getvalue(), err.getvalue()

    def test_partial_document_catch_up_then_compare_only_the_fresh_reply(self):
        partial = self.reply(catching_up=True, partial=True, documents_catching_up=1)
        fresh = self.reply(*TREE)
        trellis = self.trellis(partial, fresh)
        with tempfile.TemporaryDirectory() as directory:
            record = Path(directory) / "record.json"
            saved = Path(directory) / "saved.json"
            RR.write_record(record, RR.summarize(payload(*TREE))[0])
            code, out, err = self.run_main(trellis, "--record", str(record),
                                          "--save-payload", str(saved))
            self.assertEqual((code, err), (0, ""))
            self.assertIn("rules ratchet: deviatingPairs 1", out)
            self.assertEqual(json.loads(saved.read_text()), json.loads(fresh.stdout)["payload"])
        self.clock.sleep.assert_called_once_with(5)
        self.assertEqual(len(self.reads(trellis)), 2)

    def test_repeated_catch_up_exhausts_one_budget_without_recording(self):
        catching = self.reply(catching_up=True)
        partial = self.reply(catching_up=True, partial=True, documents_catching_up=1)
        trellis = self.trellis(catching, *[partial] * 119)
        with tempfile.TemporaryDirectory() as directory:
            record = Path(directory) / "record.json"
            saved = Path(directory) / "saved.json"
            RR.write_record(record, RR.summarize(payload(*TREE))[0])
            before = record.read_bytes()
            code, _, err = self.run_main(trellis, "--update", "--record", str(record),
                                        "--save-payload", str(saved))
            self.assertEqual(code, 3)
            self.assertIn("not measured: rules check did not run on fresh, whole evidence: "
                          "catchingUp True, partial True, {'catchingUp': 1}", err)
            self.assertEqual(record.read_bytes(), before)
            self.assertFalse(saved.exists())
        self.assertEqual(self.now, 1600)
        self.assertEqual(len(self.reads(trellis)), 120)

    def test_rules_deadline_retries_share_the_catch_up_budget(self):
        trellis = self.trellis()

        def run(*args, timeout=None):
            if args == ("status",):
                return done(0)
            if timeout is None:
                return self.reply(catching_up=True)
            if timeout == 595:
                self.advance(30)
                return DeadlineRetry.DEADLINE
            self.assertEqual(timeout, 565)
            self.advance(timeout)
            return done(-9)

        trellis.run.side_effect = run
        with self.assertRaisesRegex(RR.Failed, "did not run on fresh, whole evidence"):
            RR.measure(trellis, trellis.start_daemon.return_value)
        self.assertEqual(self.reads(trellis), [call("rules", "check", timeout=limit)
                                               for limit in (None, 595, 565)])
        self.clock.sleep.assert_called_once_with(5)
        self.assertEqual(self.now, 1600)

    def test_partial_or_stale_reply_fails_immediately(self):
        catching = self.reply(catching_up=True)
        for evidence in ({"partial": True}, {"older_basis": 1},
                         {"partial": True, "documents_catching_up": 1, "older_basis": 1},
                         {"partial": True, "documents_catching_up": 1, "needs_reimport": 1}):
            for earlier in ((), (catching,)):
                for catching_up in (False, True):
                    with self.subTest(evidence=evidence, retries=len(earlier), catching_up=catching_up):
                        self.clock.sleep.reset_mock()
                        bad = self.reply(catching_up=catching_up, **evidence)
                        trellis = self.trellis(*earlier, bad)
                        with self.assertRaisesRegex(RR.Failed, "did not run on fresh, whole evidence"):
                            RR.measure(trellis, trellis.start_daemon.return_value)
                        self.assertEqual(self.clock.sleep.call_args_list, [call(5)] * len(earlier))
                        self.assertEqual(len(self.reads(trellis)), len(earlier) + 1)

    def test_partial_document_catch_up_without_top_level_flag_is_not_measured(self):
        for catching_up in (None, False):
            with self.subTest(catching_up=catching_up), tempfile.TemporaryDirectory() as directory:
                partial = self.reply(catching_up=catching_up, partial=True, documents_catching_up=1)
                trellis = self.trellis(partial)
                record = Path(directory) / "record.json"
                saved = Path(directory) / "saved.json"
                code, _, err = self.run_main(trellis, "--update", "--record", str(record),
                                             "--save-payload", str(saved))
                self.assertEqual(code, 3)
                self.assertIn("not measured: rules check did not run on fresh, whole evidence: "
                              f"catchingUp {catching_up}, partial True, {{'catchingUp': 1}}", err)
                self.assertFalse(record.exists())
                self.assertFalse(saved.exists())
                self.clock.sleep.assert_not_called()
                self.assertEqual(len(self.reads(trellis)), 1)


class ShutDown(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        # A stand-in daemon that runs until its stdin closes, then exits 0.
        self.daemon = subprocess.Popen([sys.executable, "-c", "import sys; sys.stdin.read()"],
                                       stdin=subprocess.PIPE)
        self.addCleanup(self.daemon.stdin.close)
        self.addCleanup(self.daemon.wait)
        self.addCleanup(self.daemon.kill)

    def test_a_failed_stop_is_reported_and_the_daemon_is_ended_by_pid_before_its_home_goes(self):
        seen = []

        class Watched(Stub):
            def run(inner, *args, timeout=None):
                seen.append((self.daemon.poll() is None, self.home.exists()))
                return super().run(*args, timeout=timeout)

        problems = RR.shut_down(Watched(done(1, stderr="Error: daemon_unavailable\n")), self.daemon, self.home)
        self.assertEqual(seen, [(True, True)])
        self.assertIn("daemon stop failed (exit 1)", problems[0])
        self.assertIn(f"daemon {self.daemon.pid} was still running; sent SIGTERM", problems[1])
        self.assertEqual(problems[2], f"daemon {self.daemon.pid} was ended by SIGTERM")
        self.assertEqual(self.daemon.poll(), -15)
        self.assertFalse(self.home.exists())

    def test_a_daemon_that_exits_0_after_the_stop_leaves_no_problem(self):
        class Stops(Stub):
            def run(inner, *args, timeout=None):
                self.daemon.stdin.close()
                return super().run(*args, timeout=timeout)

        self.assertEqual(RR.shut_down(Stops(done(0, '{"stopped": true}')), self.daemon, self.home), [])
        self.assertEqual(self.daemon.poll(), 0)
        self.assertFalse(self.home.exists())

    def test_a_daemon_that_died_abnormally_is_a_problem_though_the_stop_succeeds(self):
        self.daemon.terminate()
        self.daemon.wait()
        seen = []

        class Watched(Stub):
            def run(inner, *args, timeout=None):
                seen.append(self.home.exists())
                return super().run(*args, timeout=timeout)

        problems = RR.shut_down(Watched(done(0, '{"stopped": false}')), self.daemon, self.home)
        self.assertEqual(problems, [f"daemon {self.daemon.pid} was ended by SIGTERM"])
        self.assertEqual(seen, [True])
        self.assertFalse(self.home.exists())

    def test_a_daemon_that_exits_nonzero_is_a_problem(self):
        self.daemon.stdin.close()
        self.daemon.wait()
        self.daemon.returncode = 3
        problems = RR.shut_down(Stub(done(0, '{"stopped": false}')), self.daemon, self.home)
        self.assertEqual(problems, [f"daemon {self.daemon.pid} exited with code 3"])

    def test_without_a_daemon_only_the_home_goes(self):
        self.assertEqual(RR.shut_down(None, None, self.home), [])
        self.assertFalse(self.home.exists())


class Build(unittest.TestCase):
    def test_the_build_writes_only_its_own_target_directory(self):
        calls = []
        original = RR.run
        RR.run = lambda argv, **options: calls.append((argv, options)) or done(0)
        self.addCleanup(setattr, RR, "run", original)
        binary = RR.build(Path("/checkout/target"))
        self.assertEqual(binary, Path("/checkout/target-ratchet/debug/trellis"))
        self.assertEqual(calls[0][0], ["cargo", "build", "--locked", "--bin", "trellis"])
        self.assertEqual(calls[0][1]["env"]["CARGO_TARGET_DIR"], "/checkout/target-ratchet")


if __name__ == "__main__":
    unittest.main()
