# Trellis 0.3.0 release notes

**Version:** `0.3.0`. **Release date:** not released yet. These notes compare 0.3 with [0.2.4](release-notes-0.2.4.md), the previous release.

## What gets better

- **Three tools instead of 13.** Coding agents search with `trellis_search`, ask with `trellis_explore`, and open a diagram for you with `trellis_show`.
- **Shorter answers.** An agent gets the facts first and asks for the full detail only when it needs it.
- **Answers that say what they can't see.** Lists of callers, callees, and references state whether they are complete, and what they leave out.
- **Evidence that follows your edits.** If you turn it on, Trellis keeps the language tools running and starts to update call targets about two seconds after you stop editing.
- **Rules for a change, not only for the whole repository.** You can check a patch before you apply it, and let Trellis check each agent turn.

**The upgrade needs some work:** the old MCP tools are gone, and Python and Java need new language tools. Follow the steps below.

## Before you upgrade

1. **Close your agent sessions and stop Trellis.** Otherwise an open session can start the old version again.

   ```sh
   trellis daemon stop
   ```

2. **Install three programs instead of one.** The download now contains `trellis`, `trellis-rust-analyzer-driver`, and `trellis-pyrefly-driver`. Put them in the same folder. See [Install](quickstart.md#1-install).

3. **Update your agent setup.** Your existing `trellis mcp` configuration keeps working. Replace the old tool names in your prompts, skills, and permission lists; the [table below](#old-and-new-mcp-tools) shows the new calls. The new [`trellis install`](agent-install.md) command can set up the server and the agent instructions for you. If you used a build between 0.2.4 and 0.3, run `trellis install` again: it updates the Trellis block in your agent instructions, and removes `--tools`, which no longer starts.

4. **Open your repository.** Trellis builds its index again by itself, which can take minutes for a large repository. Files in a `build/` folder are now indexed too, unless an ignore file excludes them.

5. **Update the producers,** if you use them. These are the language tools that find the real target of a call. `trellis producer doctor` shows what is missing and how to install it.
   - **Python:** `pyrefly` replaces `scip-python`. If `.trellis/producers.toml` has an `[auto.scip-python]` section, rename it to `[auto.pyrefly]`. Until you do, automatic updates stay off for every language.
   - **Java:** install `scip-java` 0.14.2. **A run with `--trust trusted` now builds in your checkout, not in a copy, and first deletes the existing build output.**
   - Run each changed producer [once by hand](producers.md#running-a-producer). Do the same for any other language that `trellis status` reports as needing a re-import, or `trellis producer status` as `needsApproval`.

6. **Check your architecture rules,** if you have any, with `trellis rules check`. The result can change without a change in your code:
   - A rule whose `id` starts with `$` is now an error. Rename it.
   - A Cargo workspace nested inside the repository is now an app of its own, so the layers in the root rules file no longer cover it. See [Several apps](rules-guide.md#several-apps).
   - A `[[rules]]` entry about calls now also counts calls inside closures and unnamed functions. A forbidden call that was missed before can now be reported.

### Old and new MCP tools

Each call also needs `schemaVersion: 1`. The [MCP tools reference](mcp-tools.md) has all inputs and example answers.

| 0.2.4 tool | 0.3 |
| --- | --- |
| `trellis_workspace_describe` | `trellis_explore` with `target: "."`, `kind: "workspace"` |
| `trellis_find_symbols` | `trellis_search` with `match: "name"`, or `trellis_explore` if you have the exact lookup key |
| `trellis_search_symbols` | `trellis_search` |
| `trellis_declaration` | `trellis_explore` on the symbol, aspect `declaration` |
| `trellis_incoming_calls` | `trellis_explore` on the symbol, aspect `callers` |
| `trellis_outgoing_calls` | `trellis_explore` on the symbol, aspect `callees` |
| `trellis_call_graph` | No single call. Follow `callers` or `callees` one step at a time. |
| `trellis_references` | `trellis_explore` on a file, directory, layer, or app, aspect `references`. For sums by directory or package, aspect `structure`. |
| `trellis_read_source` | The agent's own file reader, or `trellis_explore`, aspect `source` |
| `trellis_endpoints` | `trellis_explore` on the workspace, an app, or one endpoint, aspect `endpoints` |
| `trellis_rules_check` | `trellis_explore` on the workspace or an app, aspect `rules` |
| `trellis_rules_explain` | The call in the finding's `nextCall`, if it has one; otherwise the row is complete |
| `trellis_show` | Same name, new inputs: `target`, with optional `kind`, `view`, and `line` |

### What has no replacement

- **Several call steps in one MCP call.** On the command line, `trellis query --seed <symbol ID> --depth 3` still follows the functions that a function calls, once a [producer](producers.md) has run for that language. Nothing follows its callers over several steps.
- **Choosing which producer answers.** Each language uses its default. The command line still has `trellis query --semantic-producer-id`.
- **Showing only the rule findings with one status.** Deviations come first among the findings in production code, and again first among those in tests, which follow after. Counts show how many there are of each.
- **Reference sums for one part of a very large repository.** If the whole repository is over Trellis's work limit, `structure` returns `bounded_work`. `trellis references --path` still lists the references of that part, without sums.

A few rarely used filters are also gone; see the [list of narrowed inputs](design/1744-explore-first-surface.md#8-narrowings-approved-by-the-owner-2026-12-17).

## What is new

### Ask about code

- **One question, several answers.** One `trellis_explore` call can return a function's declaration, callers, and callees together. It also works on files, directories, apps, endpoints, and rules.
- **`complete`, `listed`, or `gaps`.** The first page of a list of calls already says how far you can trust the whole list, and why. Callers with current proof come first. Even `complete` [doesn't prove that a function is unused](known-limitations.md#what-complete-leaves-out).
- **More calls found.** Calls inside closures now lead to the function around them. In Rust, Trellis also reads the arguments of common logging macros, and finds calls written by other macros if you use the resident server described below.
- **For agents that see only text,** such as Antigravity, `trellis mcp --text-results` puts the whole answer in the text.

### Check architecture rules

- **Rules about who may use what:** a package, a layer, or an HTTP endpoint. You can also require that only one layer calls an endpoint. See [Access rules](rules-guide.md#access-rules).
- **Check a change.** `trellis rules diff --patch` reports the deviations a patch would add. `trellis rules for` says which rules apply to a file, even before you create it.
- **Check each agent turn.** A [hook for Claude Code and Codex](agent-install.md#grade-each-turn) tells the agent about new deviations before it finishes.
- **A quicker start:** the [rules guide](rules-guide.md) and seven [starter templates](rules-starter-templates.md).

### Keep evidence up to date

- **Resident servers.** Trellis can keep `rust-analyzer`, `pyrefly`, `scip-typescript`, or `scip-java` running between edits, and import only what changed. This is off by default and uses memory while it runs. See [Resident servers](producers.md#resident-servers).
- **Not for every project.** Java needs Gradle and a trusted run. A TypeScript project with `references` in its root `tsconfig.json` still runs in full each time.
- **Better project support,** including nested Cargo workspaces, Gradle and Maven wrappers, and TypeScript project references.

### Set up and observe

- **`trellis install`** sets up Claude Code, Codex, Cursor, Copilot, and OpenCode. It shows every change and asks first. `trellis uninstall` removes it again, and `trellis doctor` checks it. See [Set up coding agents](agent-install.md).
- **Skills and notices for agents.** Trellis brings four skills, and can tell an agent when fresh evidence or a new deviation arrives.
- **Telemetry, off by default.** Trellis can send timings to your own OpenTelemetry collector, without any of your code. See [Telemetry](telemetry.md).

## Fixes you may notice

- A symbolic link or another unusual file in the repository no longer stops the whole index.
- If a producer uses the same name for two symbols, Trellis leaves out that name instead of rejecting the whole import.
- Source menus in the web app stay open while the status refreshes.

## Known limitations

Read [Known limitations](known-limitations.md) before you rely on an answer. The most important ones:

- **No callers doesn't mean unused.** Search the repository's text too before you delete a function.
- **A passing rules check isn't full proof.** What Trellis can't judge is `unknown`, and doesn't fail the check.
- **Some Rust macro calls need the resident server.** Without it, calls inside most macros are missing.
- **Speed and memory use in very large repositories haven't been measured for 0.3.**
