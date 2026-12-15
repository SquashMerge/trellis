# Amendment (#1684): the full Explore entry is at most 12,288 bytes

- **Issue:** [#1684](https://github.com/SquashMerge/trellis/issues/1684), [#1455](https://github.com/SquashMerge/trellis/issues/1455)
- **Owner ruling:** output schemas cost no model context; when a tool needs catalog room, raise the self-imposed budget rather than contort schemas, and don't drop or reshape the shared `Failure` ([#1455](https://github.com/SquashMerge/trellis/issues/1455), owner, 2026-12-01). Applied to Explore by the supervisor's ruling of 2026-12-15 for #1684 phase 1.
- **Date:** 2026-12-15
- **Ratification:** proposed, for ratification by the supervisor as matching the owner's #1455 ruling
- **Amends:** [#1584 admission, hints and fit](1584-explore.md#admission-hints-and-fit)

With `--full-output-schemas`, the `trellis_explore` entry is at most **12,288** UTF-8
bytes (previously 8,192; 11,396 at `toolVersion` 69). Its full output schema now closes the #1684 producer-reference
rows, coverage and proofs with the standalone call tools' DTOs, and keeps the shared
`Failure` of the architecture tools, with #1639's typed lookup fields, as the last branch
of its root `oneOf`, unchanged in shape.

Unchanged: the default advertised entry (at most 3,072 bytes and a tenth of the default
catalog), the code-mode Explore discovery budget, the 262,144-byte `CATALOG_BYTES` cap,
input schemas and every runtime response bound.
