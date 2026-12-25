# Amendment (#1744): profile-safe Explore guidance

- **Issue:** [#1744](https://github.com/SquashMerge/trellis/issues/1744), [#1775](https://github.com/SquashMerge/trellis/issues/1775)
- **Owner ruling:** The owner-approved [Explore-first design §5](../../design/1744-explore-first-surface.md#5-install-skills-and-other-text-per-profile-and-stage) requires guidance to name only tools available in its profile. The approved #1775 brief records t6's 2026-12-18 approval of explicit optional hook rendering selection.
- **Date:** 2026-12-18
- **Ratification:** Ratified by the supervisor on 2026-12-22 under the owner's amendment-ratification delegation (2026-11-08).
- **Amends:** [#1437 skill serving and lookup](1437-usage-skills.md#skill-serving-and-lookup), [#1437 composed prompt](1437-usage-skills.md#composed-proposal-prompt), [#1456 event descriptions](1456-events-extension.md#event-descriptions), [#1463 command](1463-events-prompt-hook.md#command), [#1463 output](1463-events-prompt-hook.md#output), [#1463 daemon protocol](1463-events-prompt-hook.md#daemon-protocol), [#1705 hints and guidance](1705-explore-rule-targets.md#rule-targets)

`toolVersion` is **80** (previously 79, #1840), once for the
#1775 batch, shared with amendments 1 and 2; this amendment does not bump it
again. `schemaVersion` remains 1.

## Immutable profile selection

The MCP connection's selected tool set governs every served guidance route.
No profile is inferred from another session, installation or global state.
Before the profile flip, `default` and `all` keep their classic guidance and
membership, and `explore` still lists and accepts only `trellis_explore`.
No `preview` or `full` profile is introduced here.

## Skills and proposal prompt

*Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): every connection gets the four skills, rewritten.*

On a modern Explore connection, `skills/list` returns `skills:[]` with the
existing complete/private/zero-TTL result metadata. All four known skill
`SKILL.md` URIs fail `skills/get` with protocol `-32602`. All seven known
skill-file URIs, including the three proposal references, fail `resources/read`
with `-32602`, just like an unknown URI. `resources/list` and
`resources/templates/list` remain empty. Legacy extension admission is
unchanged. Classic manifests, digests and served file bytes are unchanged.

`trellis_propose_rules` remains available independently of skills. Explore's
composed prompt, both its head and embedded references, names only Explore:
directory/file `references` sections for witnessed edges, workspace `rules`
and pinned rule-target `nextCall` for checks and explanation. The grammar,
apps and conditional per-app material remain present, as do the pinned
evidence, untrusted-data warning, human approval and no-auto-apply rules.
Explore's proposed instruction-block pointer names `trellis rules check`.
Classic prompt composition and the neutral `prompts/list` text are unchanged.

## Events and hook rendering

*Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): this is the only text, and the hook command has no `--tools`.*

*Amended by [#1744: the `preview` rendering selection](1744-trellis-search.md#the-preview-set).*

Explore's `evidence.fresh` description and fixed hook sentence point to
`trellis_explore {target:".",kind:"workspace",aspects:["declaration"]}`.
Its `rules.deviations_changed` description and both complete and incomplete
hook sentences point to the workspace `rules` section; the description also
directs callers to a row's rule-target `nextCall`. The
`producer.attention_needed` description and sentences retain the CLI
`trellis producer status` guidance. Event types, payloads, counts, read-only
meaning, bounds, coalescing and at-most-once delivery do not change.

The hook command gains explicit optional
`trellis events pending --tools default|all|explore`. Only an explicit option
adds `toolSet:"default"|"all"|"explore"` to the closed daemon
`events_pending` payload `{session,workspace,toolSet?}`. Other values, including
null, fail `invalid_request` before polling. Omission sends exactly the old
`{session,workspace}` payload and retains classic wording; explicit `default`
and `all` render that same wording. `explore` selects only this poll's text.

The selection is neither persisted nor part of hook/session identity: changing
it does not register a new session or redeliver an event. Session ID validation,
checkout selection, registration, baseline, delivery, expiry and the single
two-second exchange deadline remain unchanged. Installed hook commands and
their command-hash trust remain byte-for-byte unchanged.

## Rule hints

Every Explore rules section, including workspace rules, preserves #1705's
Explore rule-target `nextCall` with its original instance, limit, optional
workspace and pinned `expectedBasis`. Explained rows have no continuation.
Governance guidance names Explore targets only. Classic check/explain hint
constructors and other classic helper consumers remain unchanged.
