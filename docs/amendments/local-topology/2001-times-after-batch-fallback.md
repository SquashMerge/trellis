# Amendment (#2001): after a batch fallback, the times of a run without the server

- **Issue:** [#2001](https://github.com/SquashMerge/trellis/issues/2001)
- **Owner ruling:** none yet; this changes the times the owner ruled on 2026-12-01 for [#1417](1417-delta-cadence.md)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [Automatic producer re-runs (#660)](../../local-topology.md#automatic-producer-re-runs-660)

With `resident = true`, if P's last automatic run used the batch command because it couldn't use
the resident server, P's next automatic run waits for at least 60 s without changes and 120 s since
the last start. Longer times in `producers.toml` still apply. Shorter ones are meant for the server
and don't shorten this wait. Every kind of fallback counts, including a server start held back by
the battery or load gate. Once a run uses the server again, the [#1417](1417-delta-cadence.md)
times are back, so a one-time problem slows only one run.

The reason comes from the `resident` note in the automatic runs' `run.json`, also after a restart.
A run with no note, such as one cancelled before it chose between the server and the batch command,
changes nothing. A run cancelled after that choice counts.
