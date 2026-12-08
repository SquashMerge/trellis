"""`build.py pinned` names the published driver a Trellis release fetches (#1419 A4): the release
tag of the checked-in driver sources, the target's asset and the SHA-256 the pin records. Run with
`python3 -m unittest discover -s tools/resident-ra -p 'test_*.py'`."""
import json
from pathlib import Path
import re
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402

PROFILE = build.ROOT / "docs/semantic-evidence/hardware/mac-mini-m5-pro-v1.json"


def delta_mode():
    profile = json.loads(PROFILE.read_text())
    entry = next(p for p in profile["semanticProducers"] if p["name"] == "rust-analyzer")
    return entry.get("deltaMode")


class Pinned(unittest.TestCase):
    def test_each_qualified_target_names_its_published_asset(self):
        mode = delta_mode()
        if mode is None:
            self.skipTest("no qualified rust-analyzer driver is pinned")
        self.assertEqual(mode["driverSourceSha256"], build.source_hash(),
                         "drivers/rust-analyzer changed: release the driver and re-qualify it")
        self.assertTrue(mode["driverSha256"])
        for target, sha in mode["driverSha256"].items():
            self.assertRegex(sha, re.compile("^[0-9a-f]{64}$"))
            self.assertEqual(build.pinned(target), {
                "tag": "ra-driver-" + build.source_hash()[:12],
                "name": "trellis-rust-analyzer-driver",
                "asset": "trellis-rust-analyzer-driver-" + target,
                "sha256": sha,
            })

    def test_each_release_target_names_its_qualified_driver(self):
        # Each release target's binary passed the full harness on that target (A4, #1533): the
        # macOS one locally, the Linux ones in rust-analyzer-driver-qualify.yml. Each record is
        # checked in beside this file, for the hash the pin names.
        for target, record in (
                ("aarch64-apple-darwin", "qualification-ra-driver-e47e1971f1b3.json"),
                ("aarch64-unknown-linux-gnu", "qualification-ra-driver-e47e1971f1b3-aarch64-unknown-linux-gnu.json"),
                ("x86_64-unknown-linux-gnu", "qualification-ra-driver-e47e1971f1b3-x86_64-unknown-linux-gnu.json")):
            found = build.pinned(target)
            self.assertIsNotNone(found, target)
            self.assertEqual(found["tag"], "ra-driver-e47e1971f1b3")
            self.assertEqual(found["asset"], "trellis-rust-analyzer-driver-" + target)
            qualified = json.loads((Path(build.__file__).parent / record).read_text())
            self.assertEqual(qualified["result"], "passed", target)
            self.assertEqual(found["sha256"], qualified["driverSha256"], target)

    def test_a_target_the_pin_does_not_qualify_names_nothing(self):
        # No harness ran on Intel macOS, so it is not pinned and keeps `rust-analyzer scip`.
        self.assertIsNone(build.pinned("x86_64-apple-darwin"))


if __name__ == "__main__":
    unittest.main()
