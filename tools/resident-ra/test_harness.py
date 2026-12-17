"""The equality harness fails closed (#1419 review): bounded reads, a cancel probe that needs a
matching acknowledgment in time, echo coverage, and delta checks that never pass on a missing
comparison. Run with `python3 -m unittest discover -s tools/resident-ra -p 'test_*.py'`."""
import json
from pathlib import Path
import sys
import tempfile
import textwrap
import threading
import time
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import harness  # noqa: E402

# A driver speaking just enough of the protocol: `mode` decides how it answers a cancel.
FAKE = textwrap.dedent("""
    import json, sys, time
    mode = sys.argv[1]
    def send(value):
        sys.stdout.write(json.dumps(value) + "\\n"); sys.stdout.flush()
    send({"v": 2, "type": "ready", "driverSha256": "x", "rustAnalyzer": "1"})
    pending = None
    for line in sys.stdin:
        request = json.loads(line)
        if request.get("op") == "full":
            pending = request["id"]
            # "v1": a protocol-1 driver, which knows no sidecar.
            if mode == "v1" and (request.get("v") != 1 or "expansions" in request):
                send({"v": 1, "id": pending, "type": "error", "code": "request"})
            continue
        if request.get("op") != "cancel":
            continue
        if mode in ("ack", "v1"):
            send({"v": 2, "id": pending, "type": "cancelled", "revision": None})
        elif mode == "done":
            send({"v": 2, "id": pending, "type": "done", "mode": "full"})
        elif mode == "error":
            send({"v": 2, "id": pending, "type": "error", "code": "x"})
        elif mode == "wrong":
            send({"v": 2, "id": "another", "type": "cancelled"})
        elif mode == "exit":
            sys.exit(0)
        # "ignore": no answer at all
""")


def varint(n):
    out = bytearray()
    while True:
        byte = n & 0x7F
        n >>= 7
        out.append(byte | (0x80 if n else 0))
        if not n:
            return bytes(out)


def field(number, payload):
    return varint(number << 3 | 2) + varint(len(payload)) + payload


def index(paths, tool_version="1"):
    meta = field(2, field(2, tool_version.encode()))
    return field(1, meta) + b"".join(field(2, field(1, path.encode())) for path in paths)


class FakeDriverTests(unittest.TestCase):
    def setUp(self):
        # addCleanup runs in reverse order: check after all drivers have been cleaned up.
        self.addCleanup(self.assert_no_leaked_threads, set(threading.enumerate()))
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.script = Path(self.dir.name) / "fake.py"
        self.script.write_text(FAKE)

    def assert_no_leaked_threads(self, baseline):
        leaked = set(threading.enumerate()) - baseline
        self.assertFalse(leaked, f"Threads still running after cleanup: {leaked}")

    def driver(self, mode):
        threads = []

        def capture_thread(**kwargs):
            thread = threading.Thread(**kwargs)
            threads.append(thread)
            return thread

        # Register cleanup before __init__ waits for the ready line, which can fail.
        driver = harness.Driver.__new__(harness.Driver)
        self.addCleanup(self.stop_driver, driver, threads)
        log = Path(self.dir.name) / "log"
        # The child inherits the descriptor; the test owns the parent's log file.
        with (log.open("w") as stderr,
              mock.patch.object(harness, "open", return_value=stderr, create=True),
              mock.patch.object(harness, "threading", wraps=threading) as driver_threading):
            driver_threading.Thread.side_effect = capture_thread
            driver.__init__([sys.executable, str(self.script), mode], self.dir.name, None, log, 10)
        return driver

    def stop_driver(self, driver, threads):
        if not hasattr(driver, "process"):
            return
        try:
            driver.stop()
            for thread in threads:
                thread.join(timeout=5)
        finally:
            driver.process.stdout.close()

    def test_an_acknowledged_cancel_passes(self):
        passed, record = harness.cancel_probe(self.driver("ack"), "file:///w")
        self.assertTrue(passed, record)

    def test_a_protocol_1_driver_gets_protocol_1_requests(self):
        """#1690: harness v4 still runs a driver from before protocol 2, without a sidecar."""
        passed, record = harness.cancel_probe(self.driver("v1"), "file:///w", 1)
        self.assertTrue(passed, record)
        passed, record = harness.cancel_probe(self.driver("v1"), "file:///w", 2)
        self.assertFalse(passed, record)

    def test_an_ignored_cancel_fails_within_the_grace(self):
        started = time.monotonic()
        passed, record = harness.cancel_probe(self.driver("ignore"), "file:///w")
        self.assertFalse(passed)
        self.assertIn("not acknowledged", record["reason"])
        self.assertLess(time.monotonic() - started, harness.CANCEL_GRACE + 1)

    def test_any_other_reply_fails(self):
        for mode in ("error", "wrong"):
            passed, record = harness.cancel_probe(self.driver(mode), "file:///w")
            self.assertFalse(passed, mode)
            self.assertIn("unexpected", record["reason"])

    def test_a_request_that_always_completes_first_proves_nothing(self):
        passed, record = harness.cancel_probe(self.driver("done"), "file:///w")
        self.assertFalse(passed)
        self.assertEqual(record["reason"], "no cancel demonstrated")
        self.assertEqual(len(record["attempts"]), harness.CANCEL_ATTEMPTS)

    def test_a_driver_that_ends_or_falls_silent_is_an_error(self):
        driver = self.driver("exit")
        driver.write({"v": 2, "op": "cancel", "id": "x"})
        with self.assertRaisesRegex(harness.HarnessError, "driver ended"):
            driver.read(10)
        with self.assertRaisesRegex(harness.HarnessError, "no reply within"):
            self.driver("ignore").read(0.2)


class CheckTests(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        (self.dir / "a.rs").write_text("a")
        (self.dir / "b.rs").write_text("b")

    def artifact(self, paths, name="out.scip", tool_version="1"):
        path = self.dir / name
        path.write_bytes(index(paths, tool_version))
        return path

    def echo(self, *paths):
        import hashlib
        return [{"path": p, "sha256": hashlib.sha256((self.dir / p).read_bytes()).hexdigest()} for p in paths]

    def test_echo_must_be_present_and_cover_the_artifact(self):
        reply = {"artifact": self.artifact(["a.rs", "b.rs"])}
        self.assertEqual(harness.echo_problems(reply, self.dir), ["no analysed-text echo"])
        reply["documents"] = self.echo("a.rs")
        self.assertEqual(harness.echo_problems(reply, self.dir), ["emitted b.rs without an echo"])
        reply["documents"] = self.echo("a.rs", "b.rs")
        self.assertEqual(harness.echo_problems(reply, self.dir), [])
        reply["documents"][0]["sha256"] = "0" * 64
        self.assertEqual(harness.echo_problems(reply, self.dir), ["echoed hash of a.rs differs from the worktree"])

    def corpus(self):
        corpus = harness.Corpus.__new__(harness.Corpus)
        corpus.name = "probe"
        corpus.record = {"failures": []}
        return corpus

    def test_a_delta_never_passes_on_a_missing_comparison(self):
        corpus = self.corpus()
        documents = {"a.rs": field(1, b"a.rs"), "b.rs": field(1, b"b.rs")}
        # The reply says it emitted b.rs too, but the artifact holds only a.rs.
        reply = {"artifact": self.artifact(["a.rs"]), "emitted": ["a.rs", "b.rs"], "reemitted": ["a.rs", "b.rs"]}
        corpus.check_delta(reply, documents, documents, "step")
        self.assertTrue(any("re-emitted without its output" in f for f in corpus.record["failures"]))
        self.assertTrue(any("the artifact holds" in f for f in corpus.record["failures"]))
        # A document changed in the CLI's output but left out of the delta is not closed.
        corpus = self.corpus()
        changed = dict(documents, **{"b.rs": field(1, b"b.rs") + field(4, b"x")})
        reply = {"artifact": self.artifact(["a.rs"]), "emitted": ["a.rs"], "reemitted": ["a.rs"]}
        corpus.check_delta(reply, changed, documents, "step")
        self.assertTrue(any("changed outside the delta" in f for f in corpus.record["failures"]))

    def test_a_delta_that_differs_only_in_a_relationship_fails(self):
        """#1545: a re-emitted document whose relationships differ from the CLI's is not equal,
        and one whose relationships differ only in order passes on admitted evidence."""
        def doc(*relationships):
            info = field(1, b"S#") + b"".join(field(4, field(1, t) + varint(3 << 3) + varint(1))
                                              for t in relationships)
            return field(1, b"a.rs") + field(3, info)

        cli = {"a.rs": doc(b"A#", b"B#")}
        for emitted, passes in ((doc(b"B#", b"A#"), True), (doc(b"A#"), False), (doc(b"A#", b"C#"), False)):
            corpus = self.corpus()
            artifact = self.dir / "delta.scip"
            artifact.write_bytes(field(2, emitted))
            reply = {"artifact": artifact, "emitted": ["a.rs"], "reemitted": ["a.rs"]}
            exact, evidence = corpus.check_delta(reply, cli, cli, "step")
            if passes:
                self.assertEqual((exact, evidence, corpus.record["failures"]), (0, 1, []))
            else:
                self.assertEqual((exact, evidence), (0, 0))
                self.assertTrue(any(f.startswith("step: a.rs:") for f in corpus.record["failures"]),
                                corpus.record["failures"])

    def test_an_unknown_relationship_field_fails_only_when_bytes_differ(self):
        """#1545 review: the evidence comparison refuses a field it does not know, which fails
        the corpus (`run` records the error); byte-identical documents are equal in every field,
        known or not, and pass on their bytes."""
        def doc(target, extra=b""):
            relationship = field(1, target) + varint(3 << 3) + varint(1) + extra
            return field(1, b"a.rs") + field(3, field(1, b"S#") + field(4, relationship))

        def reply(emitted):
            artifact = self.dir / "delta.scip"
            artifact.write_bytes(field(2, emitted))
            return {"artifact": artifact, "emitted": ["a.rs"], "reemitted": ["a.rs"]}

        unknown = varint(6 << 3) + varint(1)
        for cli, emitted in ((doc(b"A#", unknown), doc(b"A#")), (doc(b"A#"), doc(b"A#", unknown))):
            with self.assertRaisesRegex(ValueError, r"unknown SCIP field .*Relationship\.6"):
                self.corpus().check_delta(reply(emitted), {"a.rs": cli}, {"a.rs": cli}, "step")
        same = doc(b"A#", unknown)
        corpus = self.corpus()
        self.assertEqual(corpus.check_delta(reply(same), {"a.rs": same}, {"a.rs": same}, "step"), (1, 0))
        self.assertEqual(corpus.record["failures"], [])

    def sidecar(self, reply, documents, v=1):
        import hashlib
        data = json.dumps({"v": v, "documents": documents}).encode()
        path = self.dir / "out.rax.json"
        path.write_bytes(data)
        reply["sidecar"] = path
        reply["expansions"] = {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        return reply

    def test_a_sidecar_must_match_its_echo_and_the_artifact(self):
        """#1690 A4: the sidecar is where the request said, as long and with the hash the reply
        echoes, in format 1, with one entry per artifact document in the artifact's order."""
        a, b = {"path": "a.rs", "status": "complete"}, {"path": "b.rs", "status": "complete"}
        artifact = self.artifact(["a.rs", "b.rs"])
        entries, problems = harness.load_sidecar(self.sidecar({"artifact": artifact}, [a, b]))
        self.assertEqual((sorted(entries), problems), (["a.rs", "b.rs"], []))
        self.assertEqual(harness.load_sidecar({"artifact": artifact})[1], ["no expansions echo"])
        reply = self.sidecar({"artifact": artifact}, [a, b])
        reply["expansions"]["sha256"] = "0" * 64
        self.assertEqual(harness.load_sidecar(reply)[1], ["the sidecar differs from its echo"])
        for documents in ([b, a], [a], [a, b, {"path": "c.rs"}]):
            self.assertEqual(harness.load_sidecar(self.sidecar({"artifact": artifact}, documents))[1],
                             ["the sidecar's documents differ from the artifact's"], documents)
        self.assertEqual(harness.load_sidecar(self.sidecar({"artifact": artifact}, [a, b], v=2))[1],
                         ["sidecar is not format 1"])

    def test_an_inherited_entry_is_compared_with_the_fresh_full_emission(self):
        """#1690 A4: an inherited document's base entry must equal its entry in a fresh full
        emission of the edited tree; comparing it with the base alone would prove nothing."""
        scip = {"a.rs": b"A", "b.rs": b"B"}
        base = {"a.rs": {"call": False}, "b.rs": {"call": False}}
        fresh = {"a.rs": {"call": True}, "b.rs": {"call": True}}
        # b.rs's SCIP is unchanged but its entry changed, and the delta did not re-emit it.
        reply = {"mode": "delta", "entries": {"a.rs": {"call": True}}}
        corpus = self.corpus()
        row = corpus.check_step_sidecar(reply, base, fresh, scip, scip, "step")
        self.assertEqual(corpus.record["failures"], ["step (inherited): b.rs: sidecar entry differs"])
        self.assertEqual(row["sidecarOnly"], ["a.rs", "b.rs"])
        # Re-emitted, it passes; a re-emitted entry unlike the fresh one fails.
        corpus = self.corpus()
        reply["entries"]["b.rs"] = {"call": True}
        row = corpus.check_step_sidecar(reply, base, fresh, scip, scip, "step")
        self.assertEqual((corpus.record["failures"], row["sidecarReemittedEqual"]), ([], 2))
        corpus = self.corpus()
        reply["entries"]["b.rs"] = {"call": False}
        corpus.check_step_sidecar(reply, base, fresh, scip, scip, "step")
        self.assertEqual(corpus.record["failures"], ["step: b.rs: sidecar entry differs"])
        # A changed text hash alone is not a sidecar-only change.
        corpus = self.corpus()
        rehashed = {"a.rs": {"call": False, "sha256": "2"}, "b.rs": {"call": False}}
        row = corpus.check_step_sidecar({"mode": "full", "entries": rehashed}, dict(base, **{"a.rs": {
            "call": False, "sha256": "1"}}), rehashed, scip, scip, "step")
        self.assertEqual((corpus.record["failures"], row["sidecarOnly"]), ([], []))
        # An escalated step is its own fresh emission; a document whose SCIP changed is not a
        # sidecar-only change.
        corpus = self.corpus()
        row = corpus.check_step_sidecar({"mode": "full", "entries": fresh}, base, fresh, scip,
                                        dict(scip, **{"b.rs": b"B2"}), "step")
        self.assertEqual((corpus.record["failures"], row["sidecarOnly"]), ([], ["a.rs"]))

    def test_a_delta_revert_must_not_inherit_an_edited_entry(self):
        """#1732 review: a delta revert that re-emits only `a.rs` leaves the edited tree's
        `b.rs` entry in place, a sidecar-only change its SCIP cannot show; the inherited entry
        is compared with the base's too."""
        base = {"a.rs": {"call": False}, "b.rs": {"call": False}}
        edited = {"a.rs": {"call": True}, "b.rs": {"call": True}}
        corpus = self.corpus()
        back = {"mode": "delta", "entries": {"a.rs": {"call": False}}}
        self.assertEqual(corpus.check_revert_sidecar(back, edited, base, "revert"), 1)
        self.assertEqual(corpus.record["failures"], ["revert: b.rs: sidecar entry differs"])
        corpus = self.corpus()
        back["entries"]["b.rs"] = {"call": False}
        self.assertEqual(corpus.check_revert_sidecar(back, edited, base, "revert"), 2)
        self.assertEqual(corpus.record["failures"], [])
        # A full revert stands on its own entries, and must hold every base document.
        corpus = self.corpus()
        corpus.check_revert_sidecar({"mode": "full", "entries": {"a.rs": {"call": False}}}, edited,
                                    base, "revert")
        self.assertEqual(corpus.record["failures"], ["revert: b.rs: no sidecar entry to compare"])
        # A protocol-1 driver has no entries at all: nothing to compare.
        corpus = self.corpus()
        self.assertEqual(corpus.check_revert_sidecar({"mode": "delta", "entries": {}}, {}, {}, "r"), 0)
        self.assertEqual(corpus.record["failures"], [])

    def test_the_first_difference_names_the_metadata(self):
        left = self.artifact(["a.rs"], "left.scip", "1.99.1 (58cf8f9c 2026-10-13)")
        right = self.artifact(["a.rs"], "right.scip", "1.99.1 (58cf8f9 2026-10-13)")
        difference = harness.first_difference(left, right)
        self.assertTrue(difference.startswith("metadata:"), difference)
        self.assertIn("58cf8f9 2026", difference)
        self.assertIsNone(harness.first_difference(left, left))


if __name__ == "__main__":
    unittest.main()
