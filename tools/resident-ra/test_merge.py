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
    order counts and the steps dealt out as --shard deals them."""
    shards = []
    for index in range(count):
        shard = copy.deepcopy(record)
        shard["shard"] = [index, count]
        for corpus in shard["details"]:
            corpus["plannedSteps"] = len(corpus["steps"])
            corpus["steps"] = harness.shard_of(corpus["steps"], (index, count))
            for key in ALONE:
                total = corpus["checks"][key]
                corpus["checks"][key] = total // count + (1 if index < total % count else 0)
            corpus.pop("delta", None)
        shard["steps"] = sum(len(corpus["steps"]) for corpus in shard["details"])
        shards.append(shard)
    return shards


class ShardTests(unittest.TestCase):
    def test_a_shard_covers_every_nth_item(self):
        items = list(range(10))
        self.assertEqual(harness.shard_of(items, None), items)
        self.assertEqual(harness.shard_of(items, (1, 3)), [1, 4, 7])
        covered = sorted(i for k in range(4) for i in harness.shard_of(items, (k, 4)))
        self.assertEqual(covered, items)

    def test_a_shard_is_k_of_n(self):
        self.assertEqual(harness.parse_shard("2/8"), (2, 8))
        for bad in ("8/8", "-1/2", "1", "a/b", "0/0"):
            with self.assertRaises(argparse.ArgumentTypeError, msg=bad):
                harness.parse_shard(bad)


class MergeTests(unittest.TestCase):
    def setUp(self):
        self.record = json.loads(RECORD.read_text())

    def test_the_shards_of_a_passing_run_join_into_its_record(self):
        merged, problems = merge.merge(split(self.record, 3)[::-1], "aarch64-apple-darwin")
        self.assertEqual(problems, [])
        self.assertEqual(merged["result"], "passed")
        self.assertEqual((merged["target"], merged["shards"]), ("aarch64-apple-darwin", 3))
        self.assertEqual(merged["steps"], self.record["steps"])
        for joined, original in zip(merged["details"], self.record["details"]):
            # Only the delta summary is recomputed, from the steps' rounded times.
            self.assertEqual(set(joined) ^ set(original), set())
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

    def test_uncovered_documents_or_steps_fail(self):
        shards = split(self.record, 2)
        trellis = shards[1]["details"][-1]
        trellis["checks"]["aloneEqual"] -= 1
        trellis["steps"].pop()
        merged, _ = merge.merge(shards, "t")
        self.assertEqual(merged["result"], "failed")
        self.assertEqual(merged["details"][-1]["failures"], [
            "the order check covered 535 of 536 documents", "the steps cover 23 of 24 planned"])

    def test_a_shard_failure_fails_the_record_and_names_the_shard(self):
        shards = split(self.record, 2)
        shards[1]["details"][0]["failures"].append("cancel: no cancel demonstrated")
        shards[1]["details"][0]["checks"]["finalFullBytesEqual"] = False
        merged, _ = merge.merge(shards, "t")
        self.assertEqual(merged["result"], "failed")
        self.assertEqual(merged["details"][0]["failures"], ["shard 1: cancel: no cancel demonstrated"])
        self.assertFalse(merged["details"][0]["checks"]["finalFullBytesEqual"])


if __name__ == "__main__":
    unittest.main()
