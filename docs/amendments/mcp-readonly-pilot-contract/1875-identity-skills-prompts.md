# Amendment (#1875): the restart check covers skills and prompts

- **Issue:** [#1875](https://github.com/SquashMerge/trellis/issues/1875)
- **Owner ruling:** none; the supervisor asked for this wording on 2026-12-24, with `initialize` and `server/discover` left out
- **Date:** 2026-12-24
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

This replaces the contract's sentence "The identity binds the complete tool catalog and
relay protocol revision; it is independent of build diagnostics and index identity." with:

> The identity binds the relay protocol revision and, for every tool set, the tool entries
> in both schema forms, the event list, the skill list (whose digests cover every skill
> file), the prompt list and the prompt's fixed text. It leaves out the `initialize` and
> `server/discover` results, so a new version number alone never requires a restart; an
> incompatible change to those results bumps the relay protocol revision. It is independent
> of build diagnostics and index identity.

So a release that changes any of those texts, even for one tool set only, refuses an older
session with `mcp_restart_required`. Without this, the old relay would refuse a skill, a
skill file or a prompt that only the new daemon knows. The error and everything else in
that paragraph are unchanged, and so is `toolVersion`.
