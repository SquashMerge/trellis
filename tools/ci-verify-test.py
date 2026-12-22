#!/usr/bin/env python3
"""Offline checks of tools/ci-verify.sh, the factory's repository verify on CI.

Each test runs the real script with fake `git` and `gh` first on PATH in a
temporary directory with its own HOME and XDG_CONFIG_HOME. The fakes need no
Git configuration or credentials; nothing reaches the network and nothing is
pushed. The fake gh answers each call with the next scripted response (the
last one repeats) and applies the script's own --jq filter with the real jq.
The first gh call is the script's look at the commit's runs before it pushes.
With FAKE_LOCAL_COMMIT set, GitHub does not know the commit until it is pushed:
gh answers those calls with 422 "No commit found for SHA" and they use up no
scripted response.

Time is virtual (#1537). CI_VERIFY_CLOCK names a fake clock that only moves when
the script waits between polls, by exactly the poll interval, and that wait
returns at once. So the deadline, start wait and outage window are reached
after a fixed number of polls however slow the machine is, and no test asserts
on elapsed real time. The only real-time bounds left are BACKSTOP, a hang
backstop on each run that no test expects to reach, and the script's own call
watchdog, set far beyond it so that it never fires in a test."""
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "tools" / "ci-verify.sh"
SHA = "0123456789abcdef0123456789abcdef01234567"
REF = f"refs/heads/qualify/factory-{SHA}"
REQUIRED = [f"{job} ({os_})" for os_ in ("ubuntu-latest", "macos-latest")
            for job in ("browser", "tests", "checks")]
JQ = shutil.which("jq")
REAL_AWK = shutil.which("awk")
REAL_MV = shutil.which("mv")
REAL_DATE = shutil.which("date")
REAL_SLEEP = shutil.which("sleep")
BACKSTOP = 300  # seconds; a hang backstop, never an expected outcome
# Seconds for a run's killed processes to be gone once it has exited; also a
# backstop: a process left running (such as a watchdog's timer) never goes.
LEFTOVER_BACKSTOP = 60
TOKEN = "fake-token-never-printed"
WAIT_SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)

FAKE_GIT = r"""#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_DIR/git-calls"
case "$1 $2" in
  "rev-parse HEAD") echo "$FAKE_SHA" ;;
  "remote get-url") echo "$FAKE_PUSH_URL" ;;
  "push --porcelain")
    if [ "${FAKE_PUSH_EXIT:-0}" != 0 ]; then echo "fatal: unable to access remote" >&2; exit 128; fi
    flag='*'; note='[new branch]'
    if [ "${FAKE_PUSH_STATE:-new}" = uptodate ]; then flag='='; note='[up to date]'; fi
    printf 'To remote\n%s\t%s\t%s\nDone\n' "$flag" "$4" "$note" ;;
esac
"""

# awk and mv stand-ins: transparent unless the test asks one to misbehave. The
# script's two awk programs are told apart by the verdict's `-v base=`.
FAKE_AWK = r"""#!/bin/sh
case "$*" in *base=*) role=verdict ;; *) role=baseline ;; esac
if [ "$role" = "${{FAKE_AWK_ROLE:-verdict}}" ]; then
  case ${{FAKE_AWK:-}} in
    fail) echo "awk: write error" >&2; exit 2 ;;
    silent) exit 0 ;;
    truncated) {awk} "$@" | head -n 3; exit 0 ;;
    forged) echo "VERDICT pass 6"; exit 0 ;;
  esac
fi
exec {awk} "$@"
"""
FAKE_MV = r"""#!/bin/sh
if [ -n "${{FAKE_MV_FAIL:-}}" ]; then echo "mv: cannot move" >&2; exit 1; fi
exec {mv} "$@"
"""
# The virtual clock (CI_VERIFY_CLOCK): `now` prints whole seconds, `sleep N`
# advances them by N and returns at once. FAKE_CLOCK_GARBAGE makes it read
# garbage; FAKE_SIGNAL_AT=pause sends the script FAKE_SIGNAL while it waits.
FAKE_CLOCK = r"""#!/bin/sh
f="$FAKE_DIR/clock"
[ -f "$f" ] || echo 1000000 >"$f"
t=$(cat "$f")
case $1 in
  now)
    if [ -n "${FAKE_CLOCK_GARBAGE:-}" ]; then echo "not-a-time"; else echo "$t"; fi ;;
  sleep)
    case $2 in *[!0-9]* | "") echo "clock: whole seconds only, not '$2'" >&2; exit 2 ;; esac
    printf '%s\n' "$2" >>"$FAKE_DIR/pauses"
    echo $((t + $2)) >"$f"
    if [ "${FAKE_SIGNAL_AT:-}" = pause ]; then kill -s "$FAKE_SIGNAL" "$PPID"; fi ;;
  *) echo "clock: unknown command '$1'" >&2; exit 2 ;;
esac
"""

# For the run on the real clock: `date` and `sleep` that record their arguments.
# The poll's sleep returns at once; the call watchdog's sleep is real.
FAKE_DATE = r"""#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_DIR/date-calls"
exec {date} "$@"
"""
FAKE_SLEEP = r"""#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_DIR/sleep-calls"
[ "$1" = "$FAKE_POLL_SLEEP" ] && exit 0
exec {sleep} "$@"
"""

FAKE_GH = r"""#!{python}
import json, os, signal, subprocess, sys
d = os.environ["FAKE_DIR"]


def http_error(status, message):
    # What real gh does: the error body on stdout, "gh: <message> (HTTP <status>)"
    # on stderr, exit 1. The --jq filter is not applied to an error body.
    sys.stdout.write(json.dumps({{"message": message, "status": str(status)}}))
    sys.stderr.write("gh: " + message + " (HTTP " + str(status) + ")\n")
    sys.exit(1)


with open(os.path.join(d, "gh-calls"), "a") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
git_calls = os.path.join(d, "git-calls")
pushed = os.path.exists(git_calls) and any(
    line.startswith("push --porcelain") for line in open(git_calls))
if os.environ.get("FAKE_SIGNAL_AT") == "gh" and pushed:
    # The script is waiting for this call: signal it now.
    os.kill(os.getppid(), getattr(signal, "SIG" + os.environ["FAKE_SIGNAL"]))
if os.environ.get("FAKE_LOCAL_COMMIT") and not pushed:
    with open(os.path.join(d, "gh-unknown"), "a") as f:
        f.write("x\n")
    http_error(422, "No commit found for SHA: " + os.environ["FAKE_SHA"])
with open(os.path.join(d, "gh-calls")) as f:
    n = sum(1 for _ in f)
unknown = os.path.join(d, "gh-unknown")
if os.path.exists(unknown):
    with open(unknown) as f:
        n -= sum(1 for _ in f)
with open(os.path.join(d, "gh-responses.json")) as f:
    responses = json.load(f)
r = responses[min(n, len(responses)) - 1]
args = sys.argv[1:]
# Like real gh, a GH_HOST without --hostname sends the request to that host.
host = args[args.index("--hostname") + 1] if "--hostname" in args else os.environ.get("GH_HOST", "github.com")
if host != "github.com":
    sys.stderr.write("could not resolve host " + host + "\n")
    sys.exit(1)
if isinstance(r, dict) and "http" in r:  # an HTTP error answer
    http_error(r["http"], r["message"])
if isinstance(r, dict):  # raw output, as if the filter's output were cut or mangled
    sys.stdout.write(r["raw"])
    sys.exit(0)
if r == "down":
    sys.stderr.write("error connecting to api.github.com\n")
    sys.exit(1)
body = {{"total_count": len(r), "check_runs": r}}
out = subprocess.run([{jq!r}, "-r", args[args.index("--jq") + 1]], input=json.dumps(body),
                     capture_output=True, text=True, check=True)
sys.stdout.write(out.stdout)
"""


def group_alive(group):
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        return False
    return True


def stop_group(group):
    try:
        os.killpg(group, signal.SIGKILL)
    except ProcessLookupError:
        pass


def run_(id_, name, status="completed", conclusion="success", app="github-actions"):
    return {"id": id_, "name": name, "status": status,
            "conclusion": conclusion if status == "completed" else None,
            "app": {"slug": app}}


def six(conclusion="success", start=100, **overrides):
    """One run of each required check; overrides maps a name to a conclusion,
    or to "queued"/"in_progress" for a run that has not finished."""
    runs = []
    for i, name in enumerate(REQUIRED):
        c = overrides.get(name, conclusion)
        if c in ("queued", "in_progress"):
            runs.append(run_(start + i, name, status=c))
        else:
            runs.append(run_(start + i, name, conclusion=c))
    return runs


# CI's runners have jq; there a missing jq fails these tests instead of skipping them.
@unittest.skipUnless(JQ or os.environ.get("CI"), "jq is needed to apply the script's --jq filter")
class CiVerify(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name).resolve()
        bin_ = self.dir / "bin"
        home = self.dir / "home"
        xdg_config_home = self.dir / "xdg"
        bin_.mkdir()
        home.mkdir()
        xdg_config_home.mkdir()
        (bin_ / "git").write_text(FAKE_GIT)
        (bin_ / "gh").write_text(FAKE_GH.format(python=sys.executable, jq=JQ or "jq"))
        (bin_ / "awk").write_text(FAKE_AWK.format(awk=REAL_AWK))
        (bin_ / "mv").write_text(FAKE_MV.format(mv=REAL_MV))
        (bin_ / "clock").write_text(FAKE_CLOCK)
        for name in ("git", "gh", "awk", "mv", "clock"):
            (bin_ / name).chmod(0o755)
        self.bin = bin_
        self.env = {
            "PATH": f"{bin_}:/usr/bin:/bin",
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(xdg_config_home),
            "TMPDIR": str(self.dir),
            "FAKE_DIR": str(self.dir),
            "FAKE_SHA": SHA,
            "FAKE_PUSH_URL": "https://github.com/SquashMerge/trellis.git",
            "GH_TOKEN": TOKEN,
            # Virtual seconds: each wait between polls is one of them.
            "CI_VERIFY_CLOCK": str(bin_ / "clock"),
            "CI_VERIFY_POLL_S": "1",
            "CI_VERIFY_OUTAGE_S": "1",
            "CI_VERIFY_START_WAIT_S": "30",
            "CI_VERIFY_DEADLINE_S": "40",
            # Real seconds, and far beyond BACKSTOP: a fake that is merely slow
            # is never killed, and a watchdog that is never stopped hangs the run.
            "CI_VERIFY_CALL_TIMEOUT_S": "3600",
        }

    def run_script(self, responses, env=None, script=SCRIPT, **overrides):
        (self.dir / "gh-responses.json").write_text(json.dumps(responses))
        (self.dir / "pauses").unlink(missing_ok=True)

        # A shell cannot trap a signal ignored on entry (e.g. SIGINT in a
        # background job under ./tools/verify or SIGHUP under nohup).
        def reset_signals():
            for sig in WAIT_SIGNALS:
                signal.signal(sig, signal.SIG_DFL)

        # Each run is its own process group, so the backstop can stop all of it
        # and nothing it started may outlive it.
        proc = subprocess.Popen(["sh", str(script)], cwd=self.dir, env={**(env or self.env), **overrides},
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                start_new_session=True, preexec_fn=reset_signals)
        try:
            out, err = proc.communicate(timeout=BACKSTOP)
        except subprocess.TimeoutExpired:
            stop_group(proc.pid)
            try:
                out, err = proc.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                out, err = "", "(its output pipes are still open)"
            self.fail(f"hang: ci-verify.sh still running after the {BACKSTOP} s backstop\n{err}")
        self.assert_nothing_left(proc.pid)
        self.assertNotIn(TOKEN, out + err)
        return proc.returncode, err

    def assert_nothing_left(self, group):
        """No process the run started outlives it. A process it killed may take
        a moment to go, so this waits, up to LEFTOVER_BACKSTOP."""
        deadline = time.monotonic() + LEFTOVER_BACKSTOP
        while group_alive(group):
            if time.monotonic() > deadline:
                ps = subprocess.run(["ps", "-axo", "pid=,pgid=,ppid=,command="],
                                    capture_output=True, text=True).stdout.splitlines()
                left = [line for line in ps if line.split()[1:2] == [str(group)]]
                stop_group(group)
                self.fail("processes of the ci-verify.sh run outlived it:\n" + "\n".join(left))
            time.sleep(0.05)

    def pauses(self):
        """The waits between polls, in virtual seconds."""
        path = self.dir / "pauses"
        return path.read_text().split() if path.exists() else []

    def calls(self, tool):
        path = self.dir / f"{tool}-calls"
        if not path.exists():
            return []
        lines = path.read_text().splitlines()
        return [json.loads(line) for line in lines] if tool == "gh" else lines

    def pushes(self):
        return [c for c in self.calls("git") if c.startswith("push")]

    def test_six_successes_pass_and_the_pushed_branch_is_deleted(self):
        code, err = self.run_script([[], six()])
        self.assertEqual(code, 0, err)
        self.assertEqual(self.pushes(), [f"push --porcelain origin {SHA}:{REF}",
                                         f"push origin --delete {REF}"])
        # The repository comes from the push URL and is named in every call.
        for call in self.calls("gh"):
            self.assertEqual(call[:5], ["api", "--hostname", "github.com", "--paginate",
                                        f"repos/SquashMerge/trellis/commits/{SHA}/check-runs?filter=all&per_page=100"])
            self.assertFalse({"-R", "--repo"} & set(call))

    def test_a_failed_or_timed_out_check_fails_verify(self):
        for conclusion in ("failure", "timed_out"):
            with self.subTest(conclusion):
                (self.dir / "gh-calls").unlink(missing_ok=True)
                # The failure decides at once, while other checks still run.
                runs = six(**{"tests (macos-latest)": conclusion, "browser (ubuntu-latest)": "in_progress"})
                code, err = self.run_script([[], runs])
                self.assertEqual(code, 1, err)
                self.assertIn(f"tests (macos-latest) concluded {conclusion}", err)

    def test_only_the_newest_run_of_each_check_counts(self):
        name = "checks (ubuntu-latest)"
        old_failure = six() + [run_(50, name, conclusion="failure")]
        code, err = self.run_script([[], old_failure])
        self.assertEqual(code, 0, err)
        (self.dir / "gh-calls").unlink()
        new_failure = six() + [run_(500, name, conclusion="failure")]
        code, err = self.run_script([[], new_failure])
        self.assertEqual(code, 1, err)
        self.assertIn(f"{name} concluded failure", err)

    def test_runs_from_before_the_push_do_not_answer_it(self):
        earlier = six(start=10)
        # The push started nothing: the earlier successes do not pass it.
        code, err = self.run_script([earlier, earlier], CI_VERIFY_START_WAIT_S="1")
        self.assertEqual(code, 75, err)
        # Nor do earlier failures fail it.
        (self.dir / "gh-calls").unlink()
        failed = six("failure", start=10)
        code, err = self.run_script([failed, failed + six()])
        self.assertEqual(code, 0, err)
        # A branch an earlier verify left behind already pointed here: its runs count.
        (self.dir / "gh-calls").unlink()
        code, err = self.run_script([earlier, earlier], FAKE_PUSH_STATE="uptodate")
        self.assertEqual(code, 0, err)

    def test_verify_waits_for_running_checks(self):
        pending = six(**{"browser (macos-latest)": "queued", "tests (ubuntu-latest)": "in_progress"})
        code, err = self.run_script([[], [], pending, pending, six()])
        self.assertEqual(code, 0, err)
        self.assertEqual(len(self.calls("gh")), 5)
        # One wait of the poll interval after each unanswered poll.
        self.assertEqual(self.pauses(), ["1", "1", "1"])

    def test_a_missing_check_never_counts_as_a_pass(self):
        five = [r for r in six() if r["name"] != "checks (macos-latest)"]
        # Another app's run of the same name is not the Actions check.
        five.append(run_(900, "checks (macos-latest)", app="some-other-app"))
        code, err = self.run_script([[], five], CI_VERIFY_START_WAIT_S="1")
        self.assertEqual(code, 75, err)
        self.assertIn("not started after 1 s: checks (macos-latest)", err)

    def test_nothing_started_is_unavailable(self):
        code, err = self.run_script([[], []], CI_VERIFY_START_WAIT_S="1")
        self.assertEqual(code, 75, err)
        self.assertIn("not started after 1 s", err)
        # The start wait ends it one poll interval after the push, long before
        # the 40 s deadline, however long each call really took.
        self.assertEqual(self.pauses(), ["1"])

    def test_a_check_that_could_not_run_is_unavailable(self):
        for conclusion in ("cancelled", "startup_failure", "stale", "action_required", "skipped", "neutral"):
            with self.subTest(conclusion):
                (self.dir / "gh-calls").unlink(missing_ok=True)
                code, err = self.run_script([[], six(**{"browser (ubuntu-latest)": conclusion})])
                self.assertEqual(code, 75, err)
                self.assertIn(f"browser (ubuntu-latest) concluded {conclusion}", err)

    def test_single_api_errors_are_retried(self):
        code, err = self.run_script(["down", [], "down", "down", six()], CI_VERIFY_OUTAGE_S="30")
        self.assertEqual(code, 0, err)

    def test_a_commit_github_does_not_know_yet_has_no_earlier_runs(self):
        # The baseline look gets 422 "No commit found": verify pushes at once
        # (no retry, no outage) and judges the checks this push starts.
        for runs, expected in ((six(), 0), (six("failure"), 1)):
            with self.subTest(conclusion=runs[0]["conclusion"]):
                for f in ("git-calls", "gh-calls", "gh-unknown"):
                    (self.dir / f).unlink(missing_ok=True)
                code, err = self.run_script([[], runs], FAKE_LOCAL_COMMIT="1")
                self.assertEqual(code, expected, err)
                self.assertNotIn("GitHub API call failed", err)
                self.assertEqual(self.pushes(), [f"push --porcelain origin {SHA}:{REF}",
                                                 f"push origin --delete {REF}"])
                # One 422 before the push, then a poll with nothing yet, then the runs.
                self.assertEqual(len(self.calls("gh")), 3)

    def test_other_baseline_errors_still_count_toward_the_outage(self):
        no_commit = f"No commit found for SHA: {SHA}"
        cases = {
            "another 422": {"http": 422, "message": "Validation Failed"},
            "a 502": {"http": 502, "message": "Bad Gateway"},
            "no commit found, but a 500": {"http": 500, "message": no_commit},
            "a connection error": "down",
        }
        for label, answer in cases.items():
            with self.subTest(label):
                # A single one is retried like any API error...
                for f in ("git-calls", "gh-calls"):
                    (self.dir / f).unlink(missing_ok=True)
                code, err = self.run_script([answer, [], six()], CI_VERIFY_OUTAGE_S="30")
                self.assertEqual(code, 0, err)
                self.assertIn("GitHub API call failed", err)
                self.assertNotIn("does not know", err)
                # ...and a sustained one closes the outage window before any push.
                for f in ("git-calls", "gh-calls"):
                    (self.dir / f).unlink(missing_ok=True)
                code, err = self.run_script([answer])
                self.assertEqual(code, 75, err)
                self.assertIn("GitHub unreachable for 1 s", err)
                self.assertEqual(self.pushes(), [])

    def test_no_commit_found_after_the_push_is_an_error(self):
        # Only the look before the push may read 422 "No commit found" as "no runs".
        code, err = self.run_script([[], {"http": 422, "message": f"No commit found for SHA: {SHA}"}])
        self.assertEqual(code, 75, err)
        self.assertIn("GitHub unreachable for 1 s", err)
        self.assertEqual(self.pushes()[-1], f"push origin --delete {REF}")

    def test_a_sustained_outage_is_unavailable(self):
        code, err = self.run_script([[], "down"])
        self.assertEqual(code, 75, err)
        self.assertIn("GitHub unreachable for 1 s", err)
        self.assertNotIn("deadline", err)
        self.assertEqual(self.pushes()[-1], f"push origin --delete {REF}")
        self.assertEqual(self.pauses(), ["1"])

    def test_a_broken_evaluator_never_passes(self):
        # Every check failed, or every check passed: an evaluator that fails, says
        # nothing, is cut short or forges a pass is an internal error, never a pass.
        for runs in (six("failure"), six()):
            for mode in ("fail", "silent", "truncated", "forged"):
                with self.subTest(conclusion=runs[0]["conclusion"], awk=mode):
                    (self.dir / "gh-calls").unlink(missing_ok=True)
                    code, err = self.run_script([[], runs], FAKE_AWK=mode)
                    self.assertEqual(code, 75, err)
                    self.assertIn("internal error", err)

    def test_a_failed_baseline_never_lets_earlier_runs_pass(self):
        earlier = six(start=10)
        code, err = self.run_script([earlier, earlier], FAKE_AWK="fail", FAKE_AWK_ROLE="baseline")
        self.assertEqual(code, 75, err)
        self.assertIn("internal error", err)
        self.assertEqual(self.pushes(), [])

    def test_a_failed_pipeline_stage_never_passes(self):
        code, err = self.run_script([[], six("failure")], FAKE_MV_FAIL="1")
        self.assertEqual(code, 75, err)
        self.assertIn("internal error", err)

    def test_a_shell_error_is_never_an_answer(self):
        # The clock reads garbage, so the script's arithmetic fails mid-run.
        pending = six(**{"tests (ubuntu-latest)": "in_progress"})
        code, err = self.run_script([[], pending], FAKE_CLOCK_GARBAGE="1")
        self.assertEqual(code, 75, err)
        self.assertIn("without a verdict", err)

    def test_empty_or_mangled_api_output_never_passes(self):
        line = "\t".join
        cases = {
            "empty": "",
            "cut mid-line": "".join(line([str(100 + i), n, "completed", "success"]) + "\n" for i, n in enumerate(REQUIRED[:5]))
                            + line(["105", REQUIRED[5], "compl"]),
            "extra field": "".join(line([str(100 + i), n, "completed", "success", "x"]) + "\n" for i, n in enumerate(REQUIRED)),
            "bad id": "".join(line([f"1{i}x", n, "completed", "success"]) + "\n" for i, n in enumerate(REQUIRED)),
        }
        for label, raw in cases.items():
            with self.subTest(label):
                (self.dir / "gh-calls").unlink(missing_ok=True)
                code, err = self.run_script([[], {"raw": raw}], CI_VERIFY_START_WAIT_S="1")
                self.assertEqual(code, 75, err)

    def test_gh_always_asks_github_com(self):
        # GH_HOST names another host: the script must still ask github.com.
        code, err = self.run_script([[], six()], GH_HOST="ci.example.invalid",
                                    GH_REPO="someone/else")
        self.assertEqual(code, 0, err)
        for call in self.calls("gh"):
            self.assertEqual(call[call.index("--hostname") + 1], "github.com")

    def test_the_deadline_is_unavailable(self):
        code, err = self.run_script([[], six(**{"tests (ubuntu-latest)": "in_progress"})],
                                    CI_VERIFY_DEADLINE_S="1")
        self.assertEqual(code, 75, err)
        self.assertIn("deadline of 1 s reached; still waiting: tests (ubuntu-latest)", err)

    def test_only_github_push_urls_are_accepted(self):
        accepted = {
            "https://github.com/O/R": "O/R",
            "https://github.com/O-1/r.x.git": "O-1/r.x",
            "git@github.com:O/R.git": "O/R",
            "ssh://git@github.com/O/R.git": "O/R",
        }
        for url, repo in accepted.items():
            with self.subTest(url):
                (self.dir / "gh-calls").unlink(missing_ok=True)
                code, err = self.run_script([[], six()], FAKE_PUSH_URL=url)
                self.assertEqual(code, 0, err)
                self.assertTrue(self.calls("gh")[0][4].startswith(f"repos/{repo}/commits/{SHA}/"))
        rejected = [
            "/Users/someone/trellis",
            "file:///srv/trellis.git",
            "https://gitlab.com/O/R.git",
            "https://x-access-token:secret@github.com/O/R.git",
            "https://github.com/O/R/extra",
            "https://github.com/O",
            "git@github.com:O/R;rm.git",
            "",
        ]
        for url in rejected:
            with self.subTest(url):
                (self.dir / "git-calls").unlink(missing_ok=True)
                (self.dir / "gh-calls").unlink(missing_ok=True)
                code, err = self.run_script([[], six()], FAKE_PUSH_URL=url)
                self.assertEqual(code, 75, err)
                self.assertIn("not a GitHub repository URL", err)
                if url:
                    self.assertNotIn(url, err)
                self.assertEqual(self.pushes(), [])
                self.assertEqual(self.calls("gh"), [])

    def test_a_failed_push_deletes_nothing(self):
        code, err = self.run_script([[], six()], FAKE_PUSH_EXIT="1")
        self.assertEqual(code, 75, err)
        self.assertEqual(self.pushes(), [f"push --porcelain origin {SHA}:{REF}"])

    def test_a_signal_while_waiting_deletes_the_pushed_branch(self):
        # Exercise the inherited SIGHUP disposition even without nohup.
        previous_hup = signal.signal(signal.SIGHUP, signal.SIG_IGN)
        self.addCleanup(signal.signal, signal.SIGHUP, previous_hup)
        # The signal comes while the script waits for a poll after the push
        # (gh) or between polls (pause), sent by the fake it is waiting for.
        for at in ("gh", "pause"):
            for sig in WAIT_SIGNALS:
                with self.subTest(at=at, signal=sig.name):
                    (self.dir / "git-calls").unlink(missing_ok=True)
                    (self.dir / "gh-calls").unlink(missing_ok=True)
                    code, err = self.run_script([[], []], FAKE_SIGNAL_AT=at, FAKE_SIGNAL=sig.name[3:])
                    self.assertEqual(code, 75, err)
                    self.assertNotIn("not started", err)
                    self.assertEqual(self.pushes(), [f"push --porcelain origin {SHA}:{REF}",
                                                     f"push origin --delete {REF}"])
                    # One baseline look and one poll. Only the pause case
                    # reaches the wait after that poll.
                    self.assertEqual(len(self.calls("gh")), 2)
                    self.assertEqual(self.pauses(), ["1"] if at == "pause" else [])

    def test_a_watchdog_stopped_before_it_records_its_timer_still_stops_it(self):
        # Deliver the stop, on every bounded call, just before the watchdog
        # starts its timer (so it kills a timer it has only just forked) or
        # between starting it and recording its PID: a copy of the script that
        # has the watchdog signal itself at exactly that point. The run must
        # still answer, and no timer may outlive it (run_script checks the group).
        launch = '    sleep "$call_timeout_s" &\n'
        stop = """    sh -c 'kill -USR1 "$PPID"'\n"""
        text = SCRIPT.read_text()
        self.assertEqual(text.count(launch), 1)
        probe = self.dir / "ci-verify-probe.sh"
        for at, patched in (("before", stop + launch), ("after", launch + stop)):
            probe.write_text(text.replace(launch, patched))
            for runs, expected in ((six(), 0), (six("failure"), 1)):
                with self.subTest(stop=at, conclusion=runs[0]["conclusion"]):
                    (self.dir / "gh-calls").unlink(missing_ok=True)
                    code, err = self.run_script([[], runs], script=probe)
                    self.assertEqual(code, expected, err)

    def test_without_a_clock_override_the_real_clock_and_defaults_apply(self):
        # Production sets none of CI_VERIFY_*: the clock is `date +%s` and
        # `sleep`, with the defaults (a 30 s poll, a 60 s call watchdog).
        for name in ("date", "sleep"):
            (self.bin / name).write_text({"date": FAKE_DATE, "sleep": FAKE_SLEEP}[name].format(
                date=REAL_DATE, sleep=REAL_SLEEP))
            (self.bin / name).chmod(0o755)
        env = {k: v for k, v in self.env.items() if not k.startswith("CI_VERIFY_")}
        code, err = self.run_script([[], [], six()], env=env, FAKE_POLL_SLEEP="30")
        self.assertEqual(code, 0, err)
        self.assertEqual(self.pauses(), [])
        dates = (self.dir / "date-calls").read_text().splitlines()
        self.assertTrue(dates)
        self.assertEqual(set(dates), {"+%s"})
        sleeps = (self.dir / "sleep-calls").read_text().splitlines()
        # One wait between polls; any other sleep is a call's watchdog (one that
        # is stopped before it starts its sleep records nothing).
        self.assertEqual(sleeps.count("30"), 1)
        self.assertLessEqual(set(sleeps), {"30", "60"})


class CiVerifyConfig(unittest.TestCase):
    def test_required_checks_match_the_rust_workflow_matrix(self):
        workflow = (ROOT / ".github" / "workflows" / "rust.yml").read_text()
        # The os matrix is built from github.ref: both platforms for qualify/**
        # pushes (the qualifier Factory's ci-verify.sh reads), Ubuntu alone otherwise.
        os_line = re.search(r"^\s*os: (.*)$", workflow, re.M).group(1)
        branches = re.fullmatch(
            r"\$\{\{ startsWith\(github\.ref, 'refs/heads/qualify/'\) "
            r"&& fromJSON\('(\[.*?\])'\) \|\| fromJSON\('(\[.*?\])'\) \}\}",
            os_line,
        )
        self.assertIsNotNone(branches, os_line)
        oses = json.loads(branches.group(1))
        self.assertEqual(oses, ["ubuntu-latest", "macos-latest"])
        self.assertEqual(json.loads(branches.group(2)), ["ubuntu-latest"])
        jobs = re.search(r"^\s*job: \[(.*)\]$", workflow, re.M).group(1).split(", ")
        self.assertIn('name: ${{ matrix.job }} (${{ matrix.os }})', workflow)
        script = SCRIPT.read_text()
        listed = re.search(r'^required="(.*?)"$', script, re.M | re.S).group(1).split("\n")
        self.assertEqual(sorted(listed), sorted(f"{j} ({o})" for j in jobs for o in oses))
        self.assertEqual(sorted(listed), sorted(REQUIRED))

    def test_only_the_tests_lane_takes_the_rust_lib_class(self):
        # On the self-hosted runner every lane takes the medium lease; only the
        # tests lane's Rust lib builds are exclusive with each other (#1803).
        workflow = (ROOT / ".github" / "workflows" / "rust.yml").read_text()
        self.assertEqual(re.findall(r"^\s*MIMIR_HEAVY_TIER: (.*)$", workflow, re.M), ["medium"])
        self.assertEqual(re.findall(r"^\s*MIMIR_HEAVY_MAIN_SLOTS: (.*)$", workflow, re.M), ["3"])
        self.assertEqual(re.findall(r"^\s*MIMIR_HEAVY_EXCLUSIVE_CLASS: (.*)$", workflow, re.M),
                         ["${{ matrix.job == 'tests' && 'rust-lib' || '' }}"])

    def test_factory_config_runs_this_script_within_its_timeout(self):
        config = json.loads((ROOT / ".factory.json").read_text())
        self.assertEqual(config["verify"], "sh tools/ci-verify.sh")
        self.assertEqual(config["verify_unavailable_exit"], 75)
        self.assertEqual(config["verify_scope"], "integration")
        deadline_s = int(re.search(r"CI_VERIFY_DEADLINE_S:-(\d+)", SCRIPT.read_text()).group(1))
        call_s = int(re.search(r"CI_VERIFY_CALL_TIMEOUT_S:-(\d+)", SCRIPT.read_text()).group(1))
        poll_s = int(re.search(r"CI_VERIFY_POLL_S:-(\d+)", SCRIPT.read_text()).group(1))
        # Past the deadline the script still finishes one poll, one call and the delete.
        self.assertLess((deadline_s + poll_s + 3 * call_s) * 1000, config["verify_timeout_ms"])


if __name__ == "__main__":
    unittest.main()
