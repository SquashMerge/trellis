# Amendment (#1376): `trellis_rules_diff` checks a proposed change

- **Issue:** [#1376](https://github.com/SquashMerge/trellis/issues/1376)
- **Owner ruling:** part 2 is a `patch` input on `trellis_rules_diff`, not a new tool; the MCP 16 KiB request line is unchanged; a patch that does not apply is a new failure code, `patch_conflict`, on this tool only (owner, 2026-12-03)
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1376 rulings (part 2 as a `patch` input on `trellis_rules_diff` and `trellis rules diff --patch`; design questions 2–12 as recommended), with the review-time refinements (base64 CLI transport, ignore-file refusal, server-owned diagnostics) confirmed in review, as confirmed in Prime's source review.
- **Amends:** [MCP read-only pilot: first-release wire contract](../../mcp-readonly-pilot-contract.md#mcp-read-only-pilot-first-release-wire-contract), [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)

`toolVersion` is **45** (previously 42, #1273; 43 and 44 are taken by changes in flight).
The other fourteen tools, their schemas and their answers are unchanged.

- **Input.** `trellis_rules_diff` takes exactly one of `base` and `patch`:
  `{schemaVersion:1,workspace?:string,base?:Basis,patch?:string,expectedBasis?:Basis,paths?:string[],limit?:UInt,offset?:UInt}`.
  `patch` is a git-format unified diff, as `git diff` prints it, of 1 to 16,384 bytes, which
  the 16,384-byte request line bounds too; a longer line is refused before any tool runs.
  The input schema says the two are exclusive (`oneOf`). Neither, or both, is
  `invalid_request` with a message that names them.
- **Meaning.** With `patch`, the earlier side is the admitted head and the later side is the
  head with the patch applied, evaluated in memory under the
  [proposal rules](../rules/1376-proposed-diff.md). An `expectedBasis` must be the head;
  any other revision is `revision_conflict`. A patch the server cannot parse, or a proposal v1
  does not support (adding or deleting a build manifest, removing the rules file, changing a
  `.gitignore` or `.ignore` file), is `invalid_request`; its message names the patch line,
  section or bound, and never echoes the patch. A patched rules file that does not parse is
  the located `invalid_rules`, whose diagnostic keeps its kind and coordinates with a
  server-owned message.
- **Data** is the rules diff answer, with the optional `proposal:{digest,files}` object that
  only a proposal's answer has, and the proposal's `limitations`. A change the proposal alone
  has carries no `nextCall`. Paging is unchanged: each page re-sends the same `patch`.
- **Failures.** The tool's failure enum gains `patch_conflict`: a hunk that does not match the
  head, an added path the head has, or a changed or deleted path it does not. Its message
  names the file section and hunk by number. It is retryable only while the answering
  workspace is catching up, when the head may yet reach the caller's tree. `building` is
  also answered while the owner builds the proposal's core; the retry reads the same outcome.
- **Description.** One sentence says to check a change before writing it with `patch` in
  place of `base`, and what `patch_conflict` means.
- **Clients.** `tools/mcp-smoke` calls the tool once more, with a patch that adds one file
  indexing ignores, so the live smoke builds nothing.

The rule that tool evidence comes from cached index state is unchanged: a diff with `patch`
evaluates caller-supplied text over the pinned revision in memory; it reads no live source
file and writes nothing. The live `.trellis/rules.toml` is read once, as for any rules read,
and is the base the patch's rules hunks apply to.

## Sizes

- **The entry.** `trellis_rules_diff` grows from 12,039 to 12,936 compact bytes: the
  `patch` input and its exclusivity, the `proposal` output object, the `patch_conflict` code
  and the description sentence.
- **The frames.** With the largest request ID, the modern `tools/list` frame grows from
  239,893 to 240,790 bytes, and the legacy frame from 239,836 to 240,733: 13,162 bytes under
  the 253,952-byte budget ([#1376 part 1](1376-rules-for.md#budget)).
