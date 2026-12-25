# Amendment (#1371): the proposal prompt proposes a rules summary block

- **Issue:** [#1371](https://github.com/SquashMerge/trellis/issues/1371)
- **Owner ruling:** the owner kept #1371 in the 0.3 build order (2026-11-30); its acceptance criteria are the scope, which the supervisor narrowed on 2026-12-03 to the prompt step, the marker convention and this amendment, without the optional `trellis rules summary` command
- **Date:** 2026-11-30
- **Ratification:** Ratified by the supervisor on 2026-12-04 under the owner's amendment-ratification delegation (2026-11-08); it implements #1371's acceptance criteria as scoped, with the #783/#1131 dependency scope and #1378's Claude routing, as confirmed in review.
- **Amends:** [One no-argument proposal prompt](../../mcp-readonly-pilot-contract.md#one-no-argument-proposal-prompt), [Amendment (#770)](../../mcp-readonly-pilot-contract.md#amendment-770-a-bounded-prompt-reference-view), [Proposal workflow](../../rules.md#proposal-workflow)

Once `.trellis/rules.toml` exists, an agent that edits the checkout learns its layers only
by calling `trellis_rules_explain` or `trellis_rules_check`. Most coding agents read their
own instruction file first, so the proposal prompt now also proposes a short summary of the
rules for that file.

- **Workflow step 5.** After the four steps of [#770](../../mcp-readonly-pilot-contract.md#amendment-770-a-bounded-prompt-reference-view),
  the instructions tell the agent to propose, with the rules diff, a summary block for the
  checkout's agent instruction file, as its own diff for human review. It is derived only
  from the proposed `rules.toml`, never from the evidence, and has three parts:
  - **Layers:** each layer's name, its order or shared, and its path globs, grouped by app
    when the layers are per app.
  - **Dependencies:** with zero or one app, or when the two layers share an app (two
    ordered layers of the same app, an ordered layer and a shared layer that serves that
    app, or two shared layers that serve a common app), the ordinary directions:
    downward, within a layer and into a shared layer are allowed; upward always deviates;
    cross-peer and shared-to-ordered deviate unless an explicit `peers="allow"` or
    `shared_outbound="allow"` overrides the default, which the block names. That is the
    scope of the [#783 direction table](../../rules.md#amendment-783-apps-and-per-app-layers).
    For two layers that share no app, the authored `may_use` decides, as
    [#1131](../../rules.md#amendment-1131-import-specifier-mappings-and-declared-cross-app-use)
    says: if an app of the source layer declares `may_use` of an app of the destination
    layer and lists the destination layer, the reference conforms; if such declarations
    exist but none lists it, it deviates; if no app of the source layer declares
    `may_use` of any app of the destination layer, it is unknown (`cross_app`), not a
    deviation.
  - <a id="pointer"></a>**Pointer:** one line saying `.trellis/rules.toml` is the source of truth and
    `trellis_rules_check` checks a change against it.
    *Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): the line
    names `trellis rules check`.*
- **Markers.** The block is the lines from `<!-- trellis:rules begin -->` to
  `<!-- trellis:rules end -->`, the `rules` name that
  [#1378 reserved](../../agent-install.md#the-managed-block) beside `trellis install`'s
  `tools` block, in the same grammar: each marker is a whole line, an existing
  `trellis:rules` block is replaced in place, a new one goes at the end of the file after
  one blank line, and every other line, the `trellis:tools` block included, is kept. So a
  later refresh replaces only that block.
- **Which file.** Always `AGENTS.md`. The same block is also proposed for
  `.claude/rules/trellis.md` exactly when `trellis install` would route Claude Code's
  instructions there ([#1378](../../agent-install.md#per-client)). For example, a
  `CLAUDE.md` only in a directory above the checkout needs it, but a `.claude/CLAUDE.md`
  that imports `AGENTS.md` does not. The prompt states the rule by reference and does not
  restate #1378's routing. It never asks for a new `CLAUDE.md`.
- **Unchanged:** Trellis writes no files. The prompt, like the rest of its output, asks for
  a diff for human review, and any edit uses the agent's ordinary authorized tools. The
  `propose-rules` skill's workflow carries the same step. `prompts/list`, the prompt's
  arguments, payload, bounds and failures are unchanged. The prompt text is not part of the
  tool catalog, so the catalog and `toolVersion` are unchanged.
- **Not built.** A deterministic `trellis rules summary` command that renders the block
  from the current `rules.toml`, and a check that flags a stale block, are a possible
  follow-up.
