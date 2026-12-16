# Amendment (#1725): a 512 KiB catalog cap with a named full-catalog headroom

- **Issue:** [#1725](https://github.com/SquashMerge/trellis/issues/1725)
- **Owner ruling:** raise `CATALOG_BYTES`, the one-frame cap on a `tools/list` response, from 262,144 to 524,288 bytes (512 KiB), and add a full-catalog headroom test ([#1725](https://github.com/SquashMerge/trellis/issues/1725), owner, 2026-12-16)
- **Date:** 2026-12-16
- **Ratification:** Ratified by the supervisor on 2026-12-16 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-16 ruling on #1725 (raise `CATALOG_BYTES` to 524,288 bytes with a full-catalog headroom test at the cap minus 16 KiB, after the client message-size check the #1455 ruling requires), as confirmed in Prime's source review of #1726 (issuecomment-7782075176).
- **Amends:** [Result completeness, bounds and failure precedence](../../mcp-readonly-pilot-contract.md#result-completeness-bounds-and-failure-precedence), [Architecture references and reviewed rules (#129)](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129), [#989 Frame fitting and preservation](989-ranked-callable-metrics.md#frame-fitting-and-preservation), [#1590 Budget](1590-small-output-schemas.md#amendment-1590-small-advertised-output-schemas), [#1455 Budget](1455-catalog-budget.md#amendment-1455-the-catalog-budget-is-the-named-headroom), [Decision 0011](../../semantic-evidence/decisions/0011-test-production-declaration-role.md#decision)

`toolVersion` is unchanged. The cap is not advertised: neither the catalog text nor
describe's `limits` names it, so every tool accepts and returns exactly what it did before,
and the catalog's bytes are unchanged.

- **Cap.** The catalog cap (`CATALOG_BYTES`) is **524,288 bytes**, not 262,144. It still
  counts the complete serialized `tools/list` JSON-RPC line, including LF, in modern and
  legacy mode. It still applies only to `tools/list`; every other response, including every
  tool result, stays within the 65,536-byte response cap. The relay's line bound on daemon
  replies (`CATALOG_BYTES + 32`) and the daemon's write cap follow the constant. This
  supersedes the 262,144-byte value wherever the contract, Decision 0011 item 6 and the
  #989, #1376, #1455 and #1590 amendments state it.
- **Headroom.** The opt-in full catalog (`--tools all --full-output-schemas`), with the
  largest admitted request ID, must be at most **507,904 bytes** in modern and legacy mode:
  the cap minus a named 16,384-byte headroom. The test that checks it says the headroom ran
  out, so growth fails there before it reaches the cap. Moving this line, like moving the
  cap, needs an owner ruling. This restores Decision 0011 item 6's 16 KiB headroom, which
  #1376 had cut to 8 KiB and the #989 addendum had dropped for the full catalog.
- **Sizes.** At this amendment the full catalog's modern `tools/list` frame is 255,640
  bytes (legacy 255,583), leaving 252,264 bytes under the headroom line.
- **Unchanged.** The default catalog's 65,536-byte frame budget and the per-entry budgets
  of #1590 (now an eighth of the cap, not a quarter), the request and response caps, and
  `protocol::MAX_FRAME`, which carries only the attach handshake.
- **Why.** The #1721 and #1709 catalog changes put the full catalog about 346 bytes over the
  256 KiB cap. #1721 deleted three output-schema descriptions to fit, and the next schema
  addition would hit the cap again. 262,144 was a round number chosen in #165 when the
  catalog outgrew the response cap, not a client limit.
- **Client check.** The #1455 ruling requires a check of client message-size limits before
  the cap is raised. Each client was probed with a padded fake server that sends one
  `tools/list` line (study: `trellis-evidence/catalog-cap-study/REPORT.md`, 2026-12-16):

  | Client | Largest line | Source |
  | --- | --- | --- |
  | Codex CLI 0.174.0 | 8 MiB on `server/discover`, 16 MiB otherwise | `bounded_stdio_transport.rs`; 1 MiB passed |
  | MCP TypeScript SDK 1.32.1 | 10 MiB | `shared/stdio.js`; 10,485,761 bytes failed |
  | Claude Code 2.1.347 | no limit hit up to 12 MiB | probe |
  | OpenCode 2.5.1 | 16 MiB | 20 MiB failed |
  | MCP Python SDK 2.3.0 | unbounded | `client/stdio.py`; 16 MiB passed |
  | Claude Desktop 19.28495.1 | 10 MiB, or 32 MiB for launched stdio servers | app constants (not probed) |

  The tightest limit, Codex's 8 MiB, is 16 times the new cap.
