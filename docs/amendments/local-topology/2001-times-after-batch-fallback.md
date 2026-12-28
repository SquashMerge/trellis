# Amendment (#2001): after a batch fallback, the times of a run without the server

- **Issue:** [#2001](https://github.com/SquashMerge/trellis/issues/2001)
- **Owner ruling:** none yet; this changes the times the owner ruled on 2026-12-01 for [#1417](1417-delta-cadence.md)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [#1417: delta runs get a lower cadence floor](1417-delta-cadence.md#amendment-1417-delta-runs-get-a-lower-cadence-floor)

With `resident = true`, if the last recorded choice of a producer P was to fall back to its batch
command, P's next automatic run waits for at least 60 s without changes and 120 s since P's last
automatic start. Longer times in `producers.toml` still apply. Shorter ones are meant for the server
and don't shorten this wait. A battery or load gate that holds back the server's start, so that the
run uses the batch command, counts as a fallback. A gate that only defers the run doesn't. Once a
run's note says that the server served it, the configured times apply again.

The choice is the `resident` note in an automatic run's `run.json`. It counts even if that run is
cancelled later. A run without a note changes nothing. That includes a run that was cancelled or
failed before the note was written, even if it had already tried the server. It also includes a run
that was refused the server because `resident` had just been switched off, the approval had ended
or Trellis was stopping. A run that couldn't have used the server in any case, such as one without
the required driver, can write its note even while `resident` is off. That note affects the times
only while `resident = true`. Manual runs and other producers' runs change nothing. After a restart,
the newest readable note of P decides. If there is none, the configured times apply.
