# Amendment (#1376): `trellis_rules_for`, and a 253,952-byte catalog budget

- **Issue:** [#1376](https://github.com/SquashMerge/trellis/issues/1376)
- **Owner ruling:** `rules_for` is a new read-only MCP tool, `trellis_rules_for`, not a mode of `trellis_rules_explain`: it asks a distinct question with a distinct answer and simpler inputs, and catalog bytes are not model context. It takes the design's input and output shapes, adapted to a standalone tool, and a short description that says to call it before editing a file. Part 1 ships first, on its own `toolVersion` bump. The self-imposed `tools/list` test budget rises from 245,760 to 253,952 bytes, 8 KiB under the unchanged 262,144-byte `CATALOG_BYTES` (owner, 2026-12-03; recorded on [#1376](https://github.com/SquashMerge/trellis/issues/1376))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1376 rulings (new tool `trellis_rules_for`, Q2, Q12, the 253,952-byte test budget), with the reference-rules-only and `conditional` clarifications confirmed in review.
- **Amends:** [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [Amendment (#836): catalog compaction](../../mcp-readonly-pilot-contract.md#amendment-836-catalog-compaction), [Amendment (#851): apps in describe, an `app` filter, and `trellis_endpoints`](../../mcp-readonly-pilot-contract.md#amendment-851-apps-in-describe-an-app-filter-and-trellis_endpoints), [Decision 0011](../../semantic-evidence/decisions/0011-test-production-declaration-role.md#decision)

`toolVersion` is **41** (previously 40, #1266). The fourteen earlier tools, their schemas and
their answers are unchanged, except that describe's `toolVersion` is the constant 41.

## The tool

- **One new tool.** `trellis_rules_for` is entry 15 of the catalog, after
  `trellis_rules_diff`. It is read-only (`readOnlyHint` and `idempotentHint` true).
- **Description.** Call it before editing or adding a file. It says what the reviewed
  architecture rules say of each path, which need not exist, and that verdicts come from the
  live `.trellis/rules.toml` and the paths alone. It lists the reference access rules that
  apply. Declaration placement (#1269) is left to `trellis_rules_check`, as a limitation
  says.
  *Amended by [#1569: a nested Cargo workspace is an app](../rules/1569-nested-workspace-apps.md#output): verdicts come from the rules file, the paths and the head's `Cargo.toml` files, which say which nested workspaces are apps; the description and the first limitation say so; `toolVersion` 55, with no schema change.*
- **Input**, closed: `{schemaVersion:1,workspace?:string,paths:string[]}`. `paths` holds 1 to 20
  distinct checkout-relative file paths of at most 4,096 bytes each: no glob (`*`, `?`), no
  empty, `.` or `..` segment, no leading `/`, backslash or NUL. Any other value is
  `invalid_request` with a message that names `paths`. There is no `expectedBasis`: the
  answer is the head's, and verdicts do not depend on indexed evidence.
- **Data** is the [rules_for answer](../rules/1376-rules-for.md#answer):
  `{rulesForVersion:"rules-for:v1",indexGeneration,indexRevision,rulesFile,layerPolicy,denied,paths:Governance[],limitations}`.
  The answer is whole. It is never paged, and one over the 65,536-byte response cap fails
  `response_too_large`.
  *Amended by [#1270: Rust path selectors in `trellis_rules_for`](1270-rules-for-path-selectors.md): a Rust package selector with a `path` is listed as `{language,package,stdlib,path}`; `toolVersion` 44.*
  *Amended by [#1569: rules results from a nested app's own rules file](1569-nested-rules-files.md#the-shapes) (proposed): `rules-for:v2`, and each path's `scope`.*
- **Envelope.** `evidenceBasis` is the admitted head the answer read, for each indexed path's
  stored language and role. `partial` is false, because nothing in the answer is sampled
  evidence. `warnings` is empty, with no `syntaxOnly` note.
- **Failures.** The failure schema has the sixteen common codes, then `invalid_rules`
  (with its located `diagnostic`), `rules_not_found`, `bounded_work`,
  `response_too_large` and `workspace_selection_failed`. The tool reads no architecture core,
  so it never answers `building`.
  *Proposed amendment [#1744: an Explore file target takes the same paths](1744-explore-parity.md#prospective-files); this tool is unchanged.*
- **Clients.** `tools/mcp-smoke` calls the tool once, with the path of the symbol it found
  and a path that does not exist.

## Budget

The modern and legacy `tools/list` frames, with the largest admitted request ID, must each
be at most **253,952** bytes: the 262,144-byte catalog cap (`CATALOG_BYTES`, unchanged)
minus 8,192. This supersedes #1455's 245,760-byte budget, the 16,384-byte named headroom.
It also changes Decision 0011 item 6's "16 KiB headroom test" to an 8 KiB one. As #1455
says, models see only each tool's name, description and input schema, so output-schema
bytes are a transport bound, not a context cost. Every schema stays self-contained.

## Sizes

- **The entry.** It is 9,206 compact bytes: a 480-byte description, a 301-byte input schema
  and an 8,245-byte output schema. The output schema has its own `Failure`, `Basis`,
  `RuleDiagnostic` and envelope definitions, as each self-contained schema must (#836).
- **The catalog.** The compact catalog is 228,469 bytes before and 237,676 after.
- **The frames.** With the largest request ID, the modern `tools/list` frame grows from
  228,826 to 238,033 bytes, and the legacy frame from 228,769 to 237,976. That leaves 15,919
  bytes under the 253,952-byte budget.
