# Amendment (#1607): typed outcomes for unsupported index inputs

- **Issue:** [#1607](https://github.com/SquashMerge/trellis/issues/1607)
- **Owner ruling:** 2026-12-10: match Git for ignore files; keep root config fail-closed ([PR #1633](https://github.com/SquashMerge/trellis/pull/1633#issuecomment-7586339412))
- **Date:** 2026-12-10
- **Ratification:** Ratified by the supervisor on 2026-12-13 under the owner's amendment-ratification delegation (2026-11-08): it records the owner's 2026-12-10 ruling on #1607 (match Git for ignore files; keep root config fail-closed). Text cleared by Prime at 2fb7cfc1 (PR #1633)
- **Amends:** [T04 — One native queue and explicit requests](../../local-topology.md#t04--one-native-queue-and-explicit-requests), [#64 one-capture admission boundary](../../local-topology.md#64-one-capture-admission-boundary-intermediate-not-a-rebuild-lifecycle), [HTTP and security](../../daemon-v1.md#http-and-security)

The index admits only regular files for content reads. For existing unsupported entries:

| Input | Outcome |
| --- | --- |
| Symlinked or otherwise non-regular `.gitignore` / `.ignore` | Never open it or apply its rules. Index the rest under the remaining rules and report `ignore-file-not-regular` with its checkout-relative path in status. |
| Symlinked or otherwise non-regular root config input such as `.trellis/rules.toml` or `package.json` | Fail capture. Treating it as absent could change package roots, dependencies or toolchain facts. |
| Other non-regular source candidate, such as a FIFO or socket with a supported source extension | Admit unread. Keep the file module and a whole-file coverage gap, and index the rest of the checkout. Status shows `source-input-not-regular` with the relative path, and reads that report `partialFiles` use reason `non_regular`. The gap cannot prove that a binding is absent. |
| Source symlink | Skip without a diagnostic or any link traversal, as in [the ratified #1601 amendment](1601-source-symlinks-skipped.md). |

If a non-regular source candidate's path cannot be represented in the index, it
fails capture with the same typed outcome as linked root config inputs.
These failures record `index_failed: unsupported input type` in the request row.
The index error chain and daemon log name the path. The CLI and browser job status
report the fixed reason from the row; the path stays in diagnostics. A startup
reconciliation blocked on the same cause reports `recovery_blocked: unsupported input type`.

This supersedes the non-regular source refusal in #64 and the non-regular-source
and linked-ignore refusals in the #1601 amendment. Its linked-root-config refusal
remains in force. If an ignore file becomes non-regular after the walk loads its
rules, capture reports retryable drift so the next attempt can apply the skip policy.
The existing rules for ordinary directories, regular inputs and size limits still
apply. The capture does not follow those links. The full
MCP output schemas for references, rules check, rules explain and metrics advertise `non_regular`
where they expose `partialFiles`; this catalog change uses `toolVersion` 62.
