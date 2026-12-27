# Amendment (#2001): after a batch fallback, the times of a run without the server

- **Issue:** [#2001](https://github.com/SquashMerge/trellis/issues/2001)
- **Owner ruling:** none yet; this changes the times the owner ruled on 2026-12-01 for [#1417](1417-delta-cadence.md)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660), [#1417: delta runs get a lower cadence floor](1417-delta-cadence.md#amendment-1417-delta-runs-get-a-lower-cadence-floor)

With `resident = true`, if P's last recorded choice was to fall back to the batch command, P's next
automatic run waits for at least 60 s without changes and 120 s since P's last automatic start.
Longer times in `producers.toml` still apply. Shorter ones are meant for the server and don't
shorten this wait. A battery or load gate that holds back the server's start, so that the run uses
the batch command, counts as a fallback. A gate that only defers the run doesn't. Once a run uses
the server again, the configured times are back, so a one-time problem slows only one run.

The choice is the `resident` note in an automatic run's `run.json`. It counts even if that run is
cancelled later. A run without a note changes nothing: one cancelled before the note was written,
even if it had already tried the server, or one that started just as `resident` was switched off or
the approval ended. Manual runs and other producers' runs change nothing either. After a restart,
the newest readable note of P decides. If there is none, because the records are missing or
unreadable, the configured times apply.
