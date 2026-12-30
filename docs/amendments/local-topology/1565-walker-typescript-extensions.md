# Amendment (#1565): the walker's extensions include TypeScript

- **Issue:** [#1565](https://github.com/SquashMerge/trellis/issues/1565)
- **Owner ruling:** TypeScript is its own language, and `.ts/.tsx/.mts/.cts` are TypeScript ([Decision 0020](../../semantic-evidence/decisions/0020-typescript-language.md) item 1, owner-ratified 2026-11-07 on [#683](https://github.com/SquashMerge/trellis/issues/683))
- **Date:** 2026-11-07
- **Ratification:** Ratified by the supervisor on 2026-12-06 under the owner's amendment-ratification delegation (2026-11-08); it states existing behaviour under the owner's Decision 0020 ruling (all ten live `SOURCE_EXTENSIONS`; no admission or exclusion change), as confirmed in [Prime's source review](https://github.com/SquashMerge/trellis/pull/1573#issuecomment-7457205079).
- **Amends:** [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

T05's first paragraph lists the native source walker's supported extensions as
`js,mjs,cjs,rs,java,py`. That list predates Decision 0020 and was not updated with it. The
supported extensions are:

| Extensions | Language |
| --- | --- |
| `js`, `mjs`, `cjs` | `javascript` |
| `ts`, `tsx`, `mts`, `cts` | `typescript` |
| `rs` | `rust` |
| `java` | `java` |
| `py` | `python` |

This supersedes only that list. It is a correction to match the ratified decision and the
shipped walker (`SOURCE_EXTENSIONS` in `src/capture_records.rs`), not a new rule: the
extension is matched case-sensitively; a declaration file (`.d.ts`, `.d.mts`, `.d.cts`) ends
in a TypeScript extension and is TypeScript, measured as Decision 0020 item 2 says; `.jsx`
stays unindexed. The rest of the paragraph is unchanged, including the exclusions and #22
source-set admission.

*Amended by [#2060: `.jsx` files are indexed](../0020-typescript-language/2060-index-jsx.md).*
