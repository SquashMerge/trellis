# Amendment (#1875): the restart check covers skills and prompts

- **Issue:** [#1875](https://github.com/SquashMerge/trellis/issues/1875)
- **Owner ruling:** the MCP identity also covers skills and prompts for every tool set, and a new version number alone never requires a restart ([owner, 2026-12-24](https://github.com/SquashMerge/trellis/issues/1875#issuecomment-8036799214))
- **Date:** 2026-12-24
- **Ratification:** ratified by the owner, 2026-12-24
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

This replaces the contract's sentence "The identity binds the complete tool catalog and
relay protocol revision; it is independent of build diagnostics and index identity." with:

> The identity binds the relay protocol revision and, for every tool set, the tool entries
> in both schema forms, the event list, the skill list (whose digests cover every skill
> file), the prompt list and the prompt's fixed text. It leaves out the `initialize` and
> `server/discover` results, so a new version number alone never requires a restart; an
> incompatible change to those results bumps the relay protocol revision. It is independent
> of build diagnostics and index identity.

*Amended by [#1744: one tool set, Explore, search and show](1744-tool-profiles.md#the-set): there is one tool set, so the identity binds that one's entries.*

So a release that changes any of those texts, even for one tool set only, refuses an older
session with `mcp_restart_required`. Without this, the old relay would refuse a skill, a
skill file or a prompt that only the new daemon knows. The error and everything else in
that paragraph are unchanged, and so is `toolVersion`.
