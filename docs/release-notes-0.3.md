# Trellis 0.3.0 release notes

**Version:** `0.3.0`. **Release date:** not released yet. These notes compare 0.3 with [0.2.4](release-notes-0.2.4.md), the previous release.

<!-- OPEN before release, remove each comment when it is settled: (1) the date above, (2) #2174, (3) the import times. Search for OPEN. -->

Trellis shows which calls to a function are proven, says when a list has gaps, and checks your architecture rules.

## What gets better

- **Three tools instead of 13.** Coding agents search with `trellis_search`, ask with `trellis_explore`, and open a diagram for you with `trellis_show`.
- **Callers and uses in one list.** You see which calls are proven, which ones only might be meant, and where else the function, type or constant is used. Searching for the exact name of a function already shows its first callers.
- **Lists that say what they miss.** Every list of calls is `complete`, `listed` or `gaps`, with the reason.
- **Rules for a change, not only for the whole repository.** You can check a patch before you apply it, and let Trellis check each agent turn.
- **Evidence that follows your edits.** If you turn it on, Trellis keeps the type checkers running and starts to update call targets about two seconds after you stop editing.
- **Less waiting:** [Git status, questions about a selected checkout, and imports are faster](#faster).

**The upgrade needs some work:** the old MCP tools are gone, Python and Java need new type checkers, and type checker evidence has to be created again. Follow the steps below.

## Before you upgrade

1. **Close your agent sessions and stop Trellis.** Otherwise an open session can start the old version again.

   ```sh
   trellis daemon stop
   ```

2. **Install three programs instead of one.** The download now contains `trellis`, `trellis-rust-analyzer-driver`, and `trellis-pyrefly-driver`. Put them in the same folder. See [Install](quickstart.md#1-install).

3. **Update your agent setup.** Your existing `trellis mcp` configuration keeps working. Replace the old tool names in your prompts, skills, and permission lists; the [table below](#old-and-new-mcp-tools) shows the new calls. The new [`trellis install`](agent-install.md) command can set up the server and the agent instructions for you. If you used a build between 0.2.4 and 0.3, run `trellis install` again: it updates the Trellis block in your agent instructions, and removes `--tools`, which no longer starts.

4. **Open your repository.** Trellis builds its index again by itself, which can take minutes for a large repository. Files in a `build/` folder and `.jsx` files are now indexed too, unless an ignore file excludes them.

5. **Update the producers and run them again,** if you use them. These are the type checkers that find the real target of a call. **Their evidence from 0.2.4 isn't carried over** ([#2170](https://github.com/SquashMerge/trellis/issues/2170)). Until they have run again, calls have no proven target. `trellis producer doctor` shows what is missing and how to install it.
   - **Python:** `pyrefly` replaces `scip-python`. If `.trellis/producers.toml` has an `[auto.scip-python]` section, rename it to `[auto.pyrefly]`. Until you do, automatic updates stay off for every language.
   - **Java:** install `scip-java` 0.14.2. **A run with `--trust trusted` now builds in your checkout, not in a copy, and first deletes the existing build output.**
   - **Without automatic runs:** run each producer [once by hand](producers.md#running-a-producer).
   - **With automatic runs:** a run that is still approved starts by itself, later if the machine is busy or on battery. Python and Java need one run by hand first, because their type checker changed. So does any producer that `trellis producer status` shows as `needsApproval`.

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
| `trellis_incoming_calls` | `trellis_explore` on the symbol, aspect `callers`, which also lists other uses |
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

### Callers and uses

- **Proven calls come first.** A call is proven if current type checker evidence says that it goes to exactly this function. The others say what is known: another body may run, the evidence is out of date, or there is no target.
- **`complete`, `listed`, or `gaps`.** Every page says how the whole list stands, and why.
  - `complete`: every call in the list is proven, and Trellis found no gap in the files it searched.
  - `listed`: something is still open, for example a call without a proven target.
  - `gaps`: calls or uses may be missing. The answer says what to check, and names files where it can.

  Even `complete` [doesn't prove that a function is unused](known-limitations.md#what-complete-leaves-out).
- **Other uses too.** The list also has places that import a function, pass it on, or name it as a type. This needs type checker evidence. It works for types, fields, constants and modules as well; their list is never `complete`.
<!-- OPEN, #2174 (#2172), only if merged: add to the bullet above: "`references` of a symbol gives the same list." -->
- **First callers in a search.** If `trellis_search` finds exactly one function, method or constructor with the name, the answer has its first lines of code and up to eight callers. If reading the callers takes over 2 seconds, it says that they were left out.
- **Exact names.** A search for a name that exists lists only the declarations with that name. For similar code, use `match: "meaning"`.
- **After an edit,** uses stay listed but marked as possibly out of date, and the answer warns if an edit isn't in the index yet or a known use can't be listed.
- **More calls found.**
  - **JavaScript and TypeScript:** calls between the two languages, `new X()` for the constructor of `X`, and plain calls to a `const` that holds a function, which can now be proven. `.jsx` files are indexed.
  - **TypeScript workspaces:** packages with their own `tsconfig.json` get type checker evidence too. In Yarn workspaces with `nodeLinker: node-modules`, calls from one package into another can get a target.
  - **Rust:** calls in the arguments of common logging macros, and calls written by other macros if you use the resident server described below.
  - **All languages:** calls inside closures now lead to the function around them.

### Ask about code

- **One question, several answers.** One `trellis_explore` call can return a function's declaration, callers, and callees together. It also works on files, directories, apps, endpoints, and rules.
- **The index starts with the question.** In a checkout that was never indexed, such as a new Git worktree, any question now starts the index. Until it is ready, the answer shows the progress and says to ask again. If the index can't be built, the answer says why.
- **For agents that see only text,** such as Antigravity, `trellis mcp --text-results` puts the whole answer in the text.

### Check architecture rules

- **Rules about who may use what:** a package, a layer, or an HTTP endpoint. You can also require that only one layer calls an endpoint. See [Access rules](rules-guide.md#access-rules).
- **Check a change.** `trellis rules diff --patch` reports the deviations a patch would add. `trellis rules for` says which rules apply to a file, even before you create it.
- **Check each agent turn.** A [hook for Claude Code and Codex](agent-install.md#grade-each-turn) tells the agent about new deviations before it finishes.
- **A quicker start:** the [rules guide](rules-guide.md) and seven [starter templates](rules-starter-templates.md).

### Keep evidence up to date

- **Resident servers.** Trellis can keep `rust-analyzer`, `pyrefly`, `scip-typescript`, or `scip-java` running between edits, and import only what changed. This is off by default and uses memory while it runs. See [Resident servers](producers.md#resident-servers).
- **Not for every project.** Java needs Gradle and a trusted run. A TypeScript project still runs in full each time if its root `tsconfig.json` has `references`, or if it uses the workspace support described above.
- **Your own programs go first.** The type checker of an automatic run has a lower CPU priority.
- **Edits are handled sooner.** Updating the evidence after an edit now goes before cleaning up old data. An edit during an import ends it early if its result can no longer be used. With automatic runs turned on, a new one is then planned.
- **Large Java projects.** One type checker output may have 4,000,000 relationships between symbols instead of 20,000. Projects above the old limit got no evidence at all.
- **Better project support,** including nested Cargo workspaces, Gradle and Maven wrappers, and TypeScript project references.

### Set up and observe

- **`trellis install`** sets up Claude Code, Codex, Cursor, Copilot, and OpenCode. It shows every change and asks first. `trellis uninstall` removes it again, and `trellis doctor` checks it. See [Set up coding agents](agent-install.md).
- **Skills and notices for agents.** Trellis brings four skills, and can tell an agent when fresh evidence or a new deviation arrives.
- **Telemetry, off by default.** Trellis can send timings to your own OpenTelemetry collector, without any of your code. See [Telemetry](telemetry.md).

## Faster

Each row is one measurement, before and after one change. The "before" is a development build from shortly before that change, not 0.2.4. Your times will differ.

<!-- OPEN, import times (#2166, #2167): the row "Import of type checker evidence" comes from a TRIAL build. Time the final build after #2167 and put its numbers there, in this one row. WITHOUT a measurement of the final build, DELETE the row and the word "imports" in "Less waiting" above. If #2167 is merged, also say that answers during an import take longer (trial build: median 0.67 s instead of 0.38 s). -->

| What | Size | Before | Now |
| --- | --- | --- | --- |
| Git status | Trellis itself, 2,584 tracked files | 1.9 s | 0.12 s |
| Git status | a generated checkout, 50,001 files | 24.4 s | 0.55 s |
| A question about a selected checkout | 62 TypeScript files | 0.58 s | 0.03 s |
| Import of type checker evidence | a large public TypeScript monorepo, 15,419 files | 225 to 228 s | 194 s |

- **Callers of common names** are read with much less work. In a project with 15,000 files, one name has 22,396 calls. In one folder, that question now takes about a second instead of running out of time. For the whole project it can still run out of time on a busy machine.

## Fixes you may notice

- A cache or another ignored folder that changes all the time no longer keeps interrupting the index once Trellis has compared the checkout with the disk.
- A symbolic link or another unusual file in the repository no longer stops the whole index.
- Git status works with sparse and split indexes. Files that a sparse checkout leaves out no longer show as deleted. Repositories that store their refs as a `reftable` aren't supported.
- "Unsafe Git directory" now says which folder is meant and what is wrong with it. If it belongs to another user, it also says how to fix that.
- A Rust file with many glob imports (`use a::*;`) no longer makes file references and `trellis rules check` fail with `bounded_work`. Some combinations with `use super::*;` still can ([#2125](https://github.com/SquashMerge/trellis/issues/2125)).
- If a producer uses the same name for two symbols, Trellis leaves out that name instead of rejecting the whole import.
- If a type checker finishes but its output is over a limit, the error says so, and that text search and syntax still work.
- Source menus in the web app stay open while the status refreshes.

**If you used a build between 0.2.4 and 0.3:** in `trellis_explore` and `trellis_show`, with a Rust module path as target, a name that only an unresolvable `pub use` could bring in is now `not_found`, not `bounded_work`.

## Known limitations

Read [Known limitations](known-limitations.md) before you rely on an answer. The most important ones:

- **No callers doesn't mean unused.** Search the repository's text too before you delete a function.
- **A passing rules check isn't full proof.** What Trellis can't judge is `unknown`, and doesn't fail the check.
- **Some Rust macro calls need the resident server.** Without it, calls inside most macros are missing.
- **Some uses can be missing from a `complete` list,** if the type checker couldn't resolve the import.
- **Large repositories take time.** The first index and import can take minutes. 0.3 has no measured limits for time and memory.
