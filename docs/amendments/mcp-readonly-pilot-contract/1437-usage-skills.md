# Amendment (#1437): Trellis usage skills through the MCP skills extension

- **Issue:** [#1437](https://github.com/SquashMerge/trellis/issues/1437)
- **Owner ruling:** serve Trellis usage skills from `trellis mcp` through the MCP skills extension, embedded in the binary, with the `rules.toml` proposal guidance moved into a skill; fix `serverInfo.version` ([#1437](https://github.com/SquashMerge/trellis/issues/1437), owner, 2026-11-30)
- **Date:** 2026-11-30
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements #1437 as requested by the owner (2026-11-30).
- **Amends:** [Protocol, negotiation and transport](../../mcp-readonly-pilot-contract.md#protocol-negotiation-and-transport)

Modern connections can load four Trellis usage skills on demand through the
[skills extension](https://github.com/modelcontextprotocol/ext-skills/blob/ff224337b01f0c9b18b81dcf99eefe66e9a52b5c/specification/beta/skills.mdx)
`io.modelcontextprotocol/skills`. The skills are part of the binary, so they always match
the tools of the server that serves them. Legacy connections are unchanged.

**Discovery.** Modern `server/discover` now returns exactly
`{resultType:"complete",ttlMs:0,cacheScope:"private",supportedVersions:["2026-07-28","2025-11-25"],capabilities:{tools:{},prompts:{},resources:{},extensions:{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{}}},_meta:{"io.modelcontextprotocol/serverInfo":{name:"trellis",version:<build-version>}}}`.
The events extension is [#1456's](1456-events-extension.md); both amendments state this one
shape. The skills extension requires `resources`. `directoryRead` is left out, so it is false. This
supersedes "Advertise tools and prompts only" for resources in modern mode: the only
resources are the skill files, with no subscriptions and no list-changed notifications.
Legacy `initialize` still advertises `capabilities:{tools:{},prompts:{}}`.
`<build-version>` is the binary's package version, in both modes.

<a id="skill-serving-and-lookup"></a>

**Methods, modern mode only.** Each takes the required protocol `_meta`, and every
result carries `resultType:"complete",ttlMs:0,cacheScope:"private"`.

| Method | Params besides `_meta` | Result |
| --- | --- | --- |
| `skills/list` | none | `skills:[Skill]`, in the order below, with no `nextCursor` |
| `skills/get` | `uri`, a skill's `SKILL.md` URI | `skill:Skill` |
| `resources/read` | `uri`, a skill file's URI | `contents:[{uri,mimeType:"text/markdown",text}]` |
| `resources/list` | none | `resources:[]` (skill files are listed through `skills/list`) |
| `resources/templates/list` | none | `resourceTemplates:[]` |

A `Skill` is `{uri,frontmatter,resources}`. `uri` is `skill://<name>/SKILL.md`.
`frontmatter` is the file's YAML frontmatter as a JSON object, `{name,description}`.
`resources` lists `SKILL.md` first, then every other file of the skill once, as
`{uri:"skill://<name>/<path>",digest:"sha256:<64 lowercase hex>",size}`. The digest and
size are those of the exact bytes `resources/read` returns. They are never `"dynamic"`.

An unknown URI, a file URI given to `skills/get`, a missing or non-string `uri`, any
other params key (including a `cursor`, since none is ever issued) is a protocol `-32602`.
After legacy initialization the five methods stay unknown methods (`-32601`).

*Proposed amendment [#1744: Explore skills and URI admission](1744-explore-profile-text.md#skills-and-proposal-prompt).*

*Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md).*

**The skills.** `explore-checkout`, `impact-analysis`, `evidence-freshness` and
`propose-rules`, from the repository's `skills/` directory. They describe how to use the
tools and read their answers; they carry no repository data and do not depend on the
workspace. `propose-rules` has three reference files: `references/rules-grammar.md`,
`references/apps.md` and `references/per-app-layers.md`. Every result stays within the
ordinary 65,536-byte response cap. Skills requests are non-call requests: they count
toward the 16 outstanding non-call requests (Decision 0009), not toward call capacity.

<a id="composed-proposal-prompt"></a>

*Amended by [#1744: usage text for Explore, search and show](1744-usage-text.md): the prompt names Explore calls.*

**The proposal prompt is unchanged.** Its closed grammar, apps and per-app text are now
the `propose-rules` reference files, and `prompts/get` composes the same instructions
from them, byte for byte. Clients without the skills extension keep all of it.

*Proposed amendment [#1744: profile-safe composed prompt](1744-explore-profile-text.md#skills-and-proposal-prompt).*
