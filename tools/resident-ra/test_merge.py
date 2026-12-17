"""A qualification split by `harness.py --shard K/N` joins into one record shaped as an unsplit
run's, and only when the shards cover every document and step of one driver's run (#1533). Run
with `python3 -m unittest discover -s tools/resident-ra -p 'test_*.py'`."""
import argparse
import copy
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import harness  # noqa: E402
import merge  # noqa: E402

RECORD = Path(__file__).resolve().parent / "qualification-ra-driver-e47e1971f1b3.json"
ALONE = ("aloneEqual", "aloneEscalated", "aloneReloaded")


def split(record, count):
    """`record` as `count` shards would have written it: each check made by every shard, the
    documents and steps dealt out as --shard deals them, with the coverage each records. The
    record names no paths, so its manifest stands in as `doc<i>.rs` and its steps as the plan."""
    shards = []
    for index in range(count):
        shard = copy.deepcopy(record)
        shard["shard"] = [index, count]
        for corpus, original in zip(shard["details"], record["details"]):
            documents = corpus["documents"]
            kinds = [key for key in ALONE for _ in range(original["checks"][key])]
            assert len(kinds) == documents
            corpus["manifestSha256"] = harness.fingerprint(["doc{0}.rs".format(i) for i in range(documents)])
            corpus["checkedDocuments"] = harness.shard_indexes(documents, (index, count))
            for key in ALONE:
                corpus["checks"][key] = sum(kinds[at] == key for at in corpus["checkedDocuments"])
            corpus["plannedSteps"] = len(original["steps"])
            corpus["planSha256"] = harness.fingerprint(original["steps"])
            corpus["checkedSteps"] = harness.shard_indexes(len(original["steps"]), (index, count))
            corpus["steps"] = harness.shard_of(original["steps"], (index, count))
            corpus.pop("delta", None)
        shard["steps"] = sum(len(corpus["steps"]) for corpus in shard["details"])
        shards.append(shard)
    return shards


class ShardTests(unittest.TestCase):
    def test_a_shard_covers_every_nth_item(self):
        items = list(range(10))
        self.assertEqual(harness.shard_of(items, None), items)
        self.assertEqual(harness.shard_of(items, (1, 3)), [1, 4, 7])
        self.assertEqual(harness.shard_indexes(10, (1, 3)), [1, 4, 7])
        covered = sorted(i for k in range(4) for i in harness.shard_of(items, (k, 4)))
        self.assertEqual(covered, items)

    def test_a_shard_is_k_of_n(self):
        self.assertEqual(harness.parse_shard("2/8"), (2, 8))
        for bad in ("8/8", "-1/2", "1", "a/b", "0/0"):
            with self.assertRaises(argparse.ArgumentTypeError, msg=bad):
                harness.parse_shard(bad)

    def test_a_fingerprint_binds_order_and_content(self):
        self.assertNotEqual(harness.fingerprint(["a.rs", "b.rs"]), harness.fingerprint(["b.rs", "a.rs"]))
        self.assertNotEqual(harness.fingerprint([{"id": 0, "files": {"a.rs": [[0, 1, "x"]]}}]),
                            harness.fingerprint([{"id": 0, "files": {"a.rs": [[0, 1, "y"]]}}]))


class MergeTests(unittest.TestCase):
    def setUp(self):
        # The record predates harness version 4: give it version 4's sidecar checks (#1690).
        self.record = json.loads(RECORD.read_text())
        self.record["harnessVersion"] = harness.HARNESS_VERSION
        self.record["driverProtocol"] = 2
        for corpus in self.record["details"]:
            corpus["checks"]["finalSidecarBytesEqual"] = True
            corpus["checks"]["sidecarAloneEqual"] = 0

    def failed(self, shards):
        merged, problems = merge.merge(shards, "t")
        self.assertEqual(problems, [])
        self.assertEqual(merged["result"], "failed")
        return merged

    def test_the_shards_of_a_passing_run_join_into_its_record(self):
        merged, problems = merge.merge(split(self.record, 3)[::-1], "aarch64-apple-darwin")
        self.assertEqual(problems, [])
        self.assertEqual(merged["result"], "passed")
        self.assertEqual(merged["failures"], [])
        self.assertEqual((merged["target"], merged["shards"]), ("aarch64-apple-darwin", 3))
        self.assertEqual(merged["steps"], self.record["steps"])
        for joined, original in zip(merged["details"], self.record["details"]):
            # The joined record adds the fingerprints; the delta summary is recomputed from the
            # steps' rounded times.
            self.assertEqual(set(joined) - set(original), {"manifestSha256", "planSha256"})
            del joined["manifestSha256"], joined["planSha256"]
            self.assertEqual(joined.pop("delta", None) is None, original.pop("delta", None) is None)
            self.assertEqual(list(joined), list(original))
            self.assertEqual(joined, original)

    def test_a_missing_or_repeated_shard_makes_no_record(self):
        shards = split(self.record, 3)
        for broken in (shards[:2], shards + [shards[0]], [dict(shards[0], shard=None)] + shards[1:]):
            merged, problems = merge.merge(broken, "t")
            self.assertIsNone(merged)
            self.assertTrue(problems)

    def test_shards_of_another_driver_make_no_record(self):
        shards = split(self.record, 2)
        shards[1]["driverSha256"] = "0" * 64
        merged, problems = merge.merge(shards, "t")
        self.assertIsNone(merged)
        self.assertEqual(problems, ["the shards differ in driverSha256"])

    def test_another_document_order_with_equal_counts_fails(self):
        # Prime's counterexample: [a.rs, b.rs] and [b.rs, a.rs] both check a.rs; the counts
        # still add up, but the manifests differ.
        shards = split(self.record, 2)
        for k, order in enumerate((["a.rs", "b.rs"], ["b.rs", "a.rs"])):
            corpus = shards[k]["details"][-2]  # producers-rust, 2 documents
            corpus["manifestSha256"] = harness.fingerprint(order)
        merged = self.failed(shards)
        self.assertEqual(merged["details"][-2]["failures"], ["the shards differ in manifestSha256"])

    def test_another_step_plan_fails(self):
        shards = split(self.record, 2)
        plan = copy.deepcopy(self.record["details"][-1]["steps"])
        plan[3]["kind"] = "another edit"
        shards[1]["details"][-1]["planSha256"] = harness.fingerprint(plan)
        merged = self.failed(shards)
        self.assertEqual(merged["details"][-1]["failures"], ["the shards differ in planSha256"])

    def test_a_repeated_or_missing_index_fails(self):
        # Shard 1 checked document 0 again instead of document 1, with counts that add up.
        shards = split(self.record, 2)
        shards[1]["details"][-1]["checkedDocuments"][0] = 0
        merged = self.failed(shards)
        self.assertEqual(len(merged["details"][-1]["failures"]), 1)
        self.assertIn("missing [1], repeated [0]", merged["details"][-1]["failures"][0])
        # A step left out, with its row.
        shards = split(self.record, 2)
        shards[1]["details"][-1]["checkedSteps"].pop()
        shards[1]["details"][-1]["steps"].pop()
        merged = self.failed(shards)
        self.assertIn("checked 23 steps of 24: missing [23]", merged["details"][-1]["failures"][0])

    def test_a_failed_shard_fails_the_record_without_a_listed_failure(self):
        shards = split(self.record, 2)
        shards[1]["result"] = "failed"
        merged = self.failed(shards)
        self.assertEqual(merged["failures"], ["shard 1: result failed"])

    def test_an_unequal_or_missing_full_emission_fails(self):
        for key in ("fullBytesEqual", "finalFullBytesEqual", "finalSidecarBytesEqual"):
            for broken in (False, None):
                shards = split(self.record, 2)
                checks = shards[1]["details"][0]["checks"]
                if broken is None:
                    del checks[key]
                else:
                    checks[key] = broken
                merged = self.failed(shards)
                self.assertFalse(merged["details"][0]["checks"][key])
                self.assertEqual(len(merged["details"][0]["failures"]), 1, key)

    def test_a_missing_or_failed_cancel_on_any_shard_fails(self):
        failed = {"attempts": [{"outcome": "completed first", "secs": 0.1}] * 3, "reason": "no cancel demonstrated"}
        for cancel in (None, failed, {"attempts": []}):
            shards = split(self.record, 2)
            if cancel is None:
                del shards[1]["details"][0]["cancel"]
            else:
                shards[1]["details"][0]["cancel"] = cancel
            merged = self.failed(shards)
            self.assertEqual(merged["details"][0]["failures"], ["shard 1: no passing cancel probe"])

    def test_missing_coverage_evidence_fails(self):
        shards = split(self.record, 2)
        del shards[1]["details"][-1]["checkedSteps"]
        merged = self.failed(shards)
        self.assertEqual(merged["details"][-1]["failures"], ["shard 1: no checkedSteps"])

    def test_a_listed_shard_failure_names_the_shard(self):
        shards = split(self.record, 2)
        shards[1]["details"][0]["failures"].append("step 3: a.rs changed outside the delta")
        merged = self.failed(shards)
        self.assertEqual(merged["details"][0]["failures"], ["shard 1: step 3: a.rs changed outside the delta"])


if __name__ == "__main__":
    unittest.main()
