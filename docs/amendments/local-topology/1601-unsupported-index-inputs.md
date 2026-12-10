# Amendment (#1601 follow-up): typed outcomes for unsupported index inputs

- **Issue:** [#1601](https://github.com/SquashMerge/trellis/issues/1601) (follow-up)
- **Owner ruling:** none; proposed below for supervisor review
- **Date:** 2026-12-10
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [T04 — One native queue and explicit requests](../../local-topology.md#t04--one-native-queue-and-explicit-requests), [#64 one-capture admission boundary](../../local-topology.md#64-one-capture-admission-boundary-intermediate-not-a-rebuild-lifecycle), [HTTP and security](../../daemon-v1.md#http-and-security)

The index admits only regular files for content reads. For existing unsupported entries:

| Input | Outcome |
| --- | --- |
| Symlinked or otherwise non-regular `.gitignore` / `.ignore` | Fail capture. Treating it as absent could admit files its rules would exclude. |
| Symlinked or otherwise non-regular root config input such as `package.json` | Fail capture. Treating it as absent could change package roots, dependencies or toolchain facts. |
| Other non-regular source candidate, such as a FIFO or socket with a supported source extension | Admit unread. Keep the file module and a whole-file coverage gap, and index the rest of the checkout. Status shows `source-input-not-regular` with the relative path, and reads that report `partialFiles` use reason `non_regular`. The gap cannot prove that a binding is absent. |
| Source symlink | Skip without a diagnostic or any link traversal, as in [the ratified #1601 amendment](1601-source-symlinks-skipped.md). |

If a non-regular source candidate's path cannot be represented in the index, it
fails capture with the same typed outcome as linked ignore and config inputs.
These failures record `index_failed: unsupported input type` in the request row.
The index error chain and daemon log name the path. The CLI and browser job status
report the fixed reason from the row; the path stays in diagnostics. A startup
reconciliation blocked on the same cause reports `recovery_blocked: unsupported input type`.

This supersedes the non-regular source refusal in #64 and the corresponding bullet
in the #1601 amendment. The existing rules for ordinary directories, regular inputs,
size limits and capture drift still apply. Any decision to accept linked ignore rules
or linked root config requires owner review; the capture does not follow those links.
