"""`build.py pinned` names the published driver a Trellis release fetches (#1508 A4): the release
tag of the checked-in driver sources, the target's asset and the SHA-256 the pin records. Run with
`python3 -m unittest discover -s tools/resident-pyrefly -p 'test_*.py'`."""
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
    entry = next(p for p in profile["semanticProducers"] if p["name"] == "pyrefly")
    return entry.get("deltaMode")


class Pinned(unittest.TestCase):
    def test_each_qualified_target_names_its_published_asset(self):
        mode = delta_mode()
        if mode is None:
            self.skipTest("no qualified Pyrefly driver is pinned")
        self.assertEqual(mode["driverSourceSha256"], build.source_hash(),
                         "drivers/pyrefly changed: release the driver and re-qualify it")
        self.assertTrue(mode["driverSha256"])
        for target, sha in mode["driverSha256"].items():
            self.assertRegex(sha, re.compile("^[0-9a-f]{64}$"))
            self.assertEqual(build.pinned(target), {
                "tag": "pyrefly-driver-" + build.source_hash()[:12],
                "name": "trellis-pyrefly-driver",
                "asset": "trellis-pyrefly-driver-" + target,
                "sha256": sha,
            })

    def test_each_target_names_the_driver_its_own_record_qualified(self):
        # #1549 qualified the macOS binary, #1554 each published Linux binary on its own target.
        tag = "pyrefly-driver-" + build.source_hash()[:12]
        for target, record in (
                ("aarch64-apple-darwin", f"qualification-{tag}.json"),
                ("aarch64-unknown-linux-gnu", f"qualification-{tag}-aarch64-unknown-linux-gnu.json"),
                ("x86_64-unknown-linux-gnu", f"qualification-{tag}-x86_64-unknown-linux-gnu.json")):
            result = json.loads((Path(build.__file__).parent / record).read_text())
            self.assertEqual(result["result"], "passed", record)
            self.assertEqual(build.pinned(target)["sha256"], result["driverSha256"], target)

    def test_a_target_the_pin_does_not_qualify_names_nothing(self):
        self.assertIsNone(build.pinned("x86_64-apple-darwin"))


if __name__ == "__main__":
    unittest.main()
