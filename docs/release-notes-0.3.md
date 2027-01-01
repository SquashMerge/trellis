# Trellis 0.3.0 release notes

**Version:** `0.3.0`. **Release date:** not released yet. These notes compare 0.3 with [0.2.4](release-notes-0.2.4.md), the previous release.

<!-- OPEN before release, remove each comment when it is settled: (1) the date above, (2) #2174, (3) the import times. Search for OPEN. -->

Trellis shows which calls to a function are proven, says when a list has gaps, and checks your architecture rules.

## What gets better

- **Three tools instead of 13.** Coding agents search with `trellis_search`, ask with `trellis_explore`, and open a diagram for you with `trellis_show`.
- **Callers and uses in one list.** You see which calls are proven, which ones aren't, and where else the function, type or constant is used. Searching for the exact name of a function already shows its first callers.
- **Lists that say what they miss.** The callers and callees of a function are `complete`, `listed` or `gaps`, with the reason.
- **Rules for a change, not only for the whole repository.** You can check a patch before you apply it, and let Trellis check each agent turn.
- **Evidence that follows your edits.** If you turn it on, Trellis keeps the type checkers running and starts to update call targets soon after you stop editing.
- **Less waiting:** [Git status, questions about another worktree, and imports are faster](#faster).

**The upgrade needs some work:** the old MCP tools are gone, Python and Java need new type checkers, and type checker evidence has to be created again. Follow the steps below.

## How to upgrade

1. **Close your agent sessions and stop Trellis.** Otherwise an open session can start the old version again.

   ```sh
   trellis daemon stop
   ```

   This cancels an index or import that is still running. If you want it to finish, wait before you stop.

2. **Install the new `trellis`** in place of the old one. The download also has two helper programs, `trellis-rust-analyzer-driver` and `trellis-pyrefly-driver`. Put them in the same folder. You only need them for [resident servers](producers.md#resident-servers) with Rust or Python. See [Install](quickstart.md#1-install).

3. **Update your agent setup.** The command `trellis mcp --workspace …` still starts the server, but its tools and their answers are new. Replace the old tool names in your prompts, skills, and permission lists; the [table below](#old-and-new-mcp-tools) shows the new calls. The new [`trellis install`](agent-install.md) command can set up the server and the agent instructions for you. If you used a build between 0.2.4 and 0.3, run `trellis install` again: it updates the Trellis block in your agent instructions, and removes `--tools`, which `trellis mcp` no longer accepts.

4. **Let Trellis index your repository again.** Run `trellis status` in it, or ask your agent a question that uses Trellis. This can take minutes for a large repository. Files in a `build/` folder and `.jsx` files are now indexed too, unless an ignore file excludes them.

5. **Update the producers and run them again,** if you use them. These are the type checkers that find the real target of a call. **Their evidence from 0.2.4 isn't carried over** ([#2170](https://github.com/SquashMerge/trellis/issues/2170)). Until they have run again, or you import a current result, calls have no proven target. `trellis producer doctor` shows what is missing and how to install it.
   - **Python:** `pyrefly` replaces `scip-python`. If `.trellis/producers.toml` has an `[auto.scip-python]` section, rename it to `[auto.pyrefly]`. Until you do, automatic updates stay off for every language. Also change `--producer scip-python` in your scripts.
   - **Java:** run `trellis producer install scip-java` to get version 0.14.2. Other launchers, such as one made with `coursier bootstrap`, are refused. **A run with `--trust trusted` now builds in your checkout, not in a copy, and first deletes the existing build output.** On a Mac, a trusted Maven run can need a [workaround for the old Bash there](semantic-evidence/producer-provisioning.md#scip-java-under-bash-32).
   - **Rust:** without `--memory-mib`, a run may now use half of the machine's memory, at least 8 and at most 16 GiB. Before, it was 8 GiB. Automatic runs keep their old limit until you run the producer by hand.
   - **Without automatic runs:** run each producer [once by hand](producers.md#running-a-producer).
   - **With automatic runs:** a run that is still approved starts by itself, later if the machine is busy or on battery. Python and Java need one run by hand first, because their type checker changed. So does any producer that `trellis producer status` shows as `needsApproval`.

6. **Check your architecture rules,** if you have any, with `trellis rules check`. If you have `[[rules]]` entries, wait until the type checkers from step 5 have finished. Without them, those rules say `unknown`. The result can change without a change in your code:
   - A rule whose `id` starts with `$` is now an error. Rename it.
   - A Cargo workspace nested inside the repository is now normally an app of its own, and the layers in the root rules file then no longer cover it. See [Several apps](rules-guide.md#several-apps).
   - A `[[rules]]` entry about calls now also counts calls inside closures and unnamed functions. A forbidden call that was missed before can now be reported.

### Old and new MCP tools

Each call also needs `schemaVersion: 1`. The [MCP tools reference](mcp-tools.md) has all inputs and example answers.

| 0.2.4 tool | 0.3 |
| --- | --- |
| `trellis_workspace_describe` | `trellis_explore` with `target: "."`, `kind: "workspace"`. For the files with missing evidence, run `trellis status --coverage-documents`. |
| `trellis_find_symbols` | `trellis_search` with `match: "name"`, or `trellis_explore` with `kind: "symbol"` if you have the exact lookup key |
| `trellis_search_symbols` | `trellis_search` with `match: "meaning"`. Without it, a single word finds only exact names, if there are any. |
| `trellis_declaration` | `trellis_explore` on the symbol, aspect `declaration` |
| `trellis_incoming_calls` | `trellis_explore` on the symbol, aspect `callers`, which also lists other uses |
| `trellis_outgoing_calls` | `trellis_explore` on the symbol, aspect `callees` |
| `trellis_call_graph` | No single call. Follow `callers` or `callees` one step at a time. |
| `trellis_references` | `trellis_explore` on a file, directory, layer, or app, aspect `references`. For counts grouped by directory or package (`groupBy`), aspect `structure` on a directory, layer, app, or the workspace. |
| `trellis_read_source` | The agent's own file reader, or `trellis_explore`, aspect `source` |
| `trellis_endpoints` | `trellis_explore` on the workspace, an app, or one endpoint, aspect `endpoints` |
| `trellis_rules_check` | `trellis_explore` on the workspace or an app, aspect `rules` |
| `trellis_rules_explain` | The call in the finding's `nextCall`, if it has one; otherwise the row is complete |
| `trellis_show` | Same name, new inputs: `target`, with optional `kind`, `view`, and `line` |

### What has no replacement

- **Several call steps in one MCP call.** On the command line, `trellis query --seed <symbol ID> --depth 3` still follows the functions that a function calls, once a [producer](producers.md) has run for that language. Nothing follows its callers over several steps.
- **Choosing which producer answers.** Each language uses its default. The command line still has `trellis query --semantic-producer-id`.
- **Showing only the rule findings with one status.** Deviations come first among the findings in production code, and again first among those in tests, which follow after. Counts show how many there are of each.
- **Grouped reference counts for one part of a very large repository.** If the whole repository is over Trellis's work limit, `structure` returns `bounded_work`. `trellis references --path` still lists the references of that part, without counts.
- **A few filters.** You can't ask for endpoints by HTTP method alone or by path alone, or read a range of lines that is checked against `expectedContentHash`.

## What is new

### Callers and uses

- **Proven calls come first.** A call is proven if current type checker evidence says that it goes to exactly this function. The others say what is known: another body may run, the evidence is out of date, or there is no target.
- **`complete`, `listed`, or `gaps`.** Every page says how the whole list of calls stands, and why.
  - `complete`: every call in the list is proven, and Trellis found no gap. For callers, this covers calls by the function's name, not its other uses. For callees, it covers the calls inside the function. If one goes to an interface or trait, it stays open which implementation runs.
  - `listed`: something is still open, for example a call without a proven target, or a macro that could hide a call.
  - `gaps`: calls or uses may be missing, or there was nothing to search. The answer says what to check, and names files where it can.

  Even `complete` [doesn't prove that a function is unused](known-limitations.md#what-complete-leaves-out).
- **Other uses too.** The list of callers also shows where a function is imported or passed as a value. You can ask for the uses of a type, field, constant or module in the same way. Their list is never `complete`, except for a JavaScript or TypeScript constant that holds a function. This needs type checker evidence.
<!-- OPEN, #2174 (#2172), only if merged: add to the bullet above: "`references` of a symbol gives the same list." -->
- **First callers in a search.** If `trellis_search` finds exactly one function, method or constructor with the name, the answer can show its first lines of code and up to eight callers. If the callers take too long or don't fit, it says that they were left out.
- **Exact names.** A search for one word lists only the declarations with exactly that name, if there are any. For similar code, use `match: "meaning"`.
- **After an edit,** uses in unchanged files can stay listed, marked as possibly out of date. Some uses, above all in the edited file, can be missing until the type checker has run again. The answer warns if it knows of such a use, or of an edit that isn't in the index yet.
- **More calls found.**
  - **JavaScript and TypeScript:** calls between the two languages, `new X()` for the constructor of `X`, and plain calls to a `const` that holds a function, which can now be proven. `.jsx` files are indexed.
  - **TypeScript workspaces:** packages with their own `tsconfig.json` can get type checker evidence too, if there is one at the root. In Yarn workspaces with `nodeLinker: node-modules`, many calls from one package into another can now get a target.
  - **Rust:** calls in the arguments of common logging macros, and calls written by other macros if you use the resident server described below.
  - **All languages:** calls inside closures are listed too. The list names the function around the closure.

### Ask about code

- **One question, several answers.** One `trellis_explore` call can return a function's declaration, callers, and callees together. It also works on files, directories, apps, endpoints, and rules.
- **The index starts with the question.** In a checkout that was never indexed, such as a new Git worktree, any question now starts the index. Until it is ready, the answer says that Trellis is indexing and to ask again. If the index can't be built, the answer says why.
- **For agents that see only text,** such as Antigravity, `trellis mcp --text-results` puts the whole answer in the text.

### Check architecture rules

- **Rules about who may use what:** a package, a layer, or an HTTP endpoint. You can also require that only one layer calls an endpoint. See [Access rules](rules-guide.md#access-rules).
- **Check a change.** `trellis rules diff --patch` reports the deviations a patch would add. `trellis rules for` says which rules apply to a file, even before you create it.
- **Check each agent turn.** A [hook for Claude Code and Codex](agent-install.md#grade-each-turn) tells the agent about new deviations before it finishes.
- **A quicker start:** the [rules guide](rules-guide.md) and seven [starter templates](rules-starter-templates.md).

### Keep evidence up to date

- **Resident servers.** Trellis can keep `rust-analyzer`, `pyrefly`, `scip-typescript`, or `scip-java` running between edits, and import only what changed. This is off by default and uses memory while it runs. See [Resident servers](producers.md#resident-servers).
- **Not for every project.** Java needs Gradle and a trusted run. A TypeScript project still runs in full each time if its root `tsconfig.json` has `references`, or if it uses the workspace support described above.
- **When a run starts.** With a resident server, a run waits by default until you haven't edited for two seconds. Other limits can delay it, such as the time since the last run, a busy machine, or battery power.
- **Your own programs go first.** Trellis gives the type checker of an automatic run a lower CPU priority.
- **Edits are handled sooner.** Updating the evidence after an edit now goes before cleaning up old data. An edit during an import ends it early if its result can no longer be used. With automatic runs turned on, a new one is then planned.
- **Large imports.** One type checker output may have 4,000,000 relationships between symbols instead of 20,000. Above the old limit, the whole import was refused, for example in large Java projects.
- **Better project support,** including nested Cargo workspaces, Gradle and Maven wrappers, and TypeScript project references.

### Set up and observe

- **`trellis install`** sets up Claude Code, Codex, Cursor, Copilot, and OpenCode. It shows every change and asks first, unless you pass `--yes`. `trellis uninstall` removes it again, and `trellis doctor` checks it. See [Set up coding agents](agent-install.md).
- **Skills and notices for agents.** Trellis brings four skills, and can tell an agent when fresh evidence or a new deviation arrives.
- **Telemetry, off by default.** Trellis can send timings to your own OpenTelemetry collector, without any of your code. See [Telemetry](telemetry.md).

## Faster

Each row is one measurement, before and after one change. The "before" is a development build from shortly before that change, not 0.2.4. Your times will differ.

<!-- OPEN, import times (#2166, #2167): the row "Import of type checker evidence" comes from a TRIAL build. Time the final build after #2167 and put its numbers there, in this one row. WITHOUT a measurement of the final build, DELETE the row and the word "imports" in "Less waiting" above. If #2167 is merged, also say that answers during an import take longer (trial build: median 0.67 s instead of 0.38 s). -->

| What | Size | Before | Now |
| --- | --- | --- | --- |
| Git status | Trellis itself, 2,584 tracked files | 1.9 s | 0.12 s |
| Git status | a generated checkout, 50,001 files | 24.4 s | 0.55 s |
| An agent's question about another worktree | 62 TypeScript files | 0.51 s | 0.04 s |
| Import of type checker evidence | a large public TypeScript monorepo, 15,419 files | 225 to 228 s | 194 s |

- **Callers of common names** are read with much less work. In a project with 15,000 files, one name has 22,396 calls. In one folder, that question now takes about a second instead of running out of time. For the whole project it can still run out of time on a busy machine.

## Fixes you may notice

- A cache or another ignored folder that changes all the time no longer keeps interrupting the index, once Trellis has scanned the repository after its start.
- A source file that is a symbolic link, or another unusual file, no longer stops the whole index. Settings files at the root, such as `package.json`, still have to be regular files.
- Git status works with Git's sparse and split indexes. Files that a sparse checkout leaves out no longer show as deleted. Repositories that store their refs as a `reftable` aren't supported.
- "Unsafe Git directory" now says which folder is meant and what is wrong with it. If it belongs to another user, it also says how to fix that.
- Many glob imports (`use a::*;`) in one Rust file normally no longer make file references and `trellis rules check` fail with `bounded_work`. Some combinations with `use super::*;` still do ([#2125](https://github.com/SquashMerge/trellis/issues/2125)).
- If a type checker gives two symbols the same internal name, Trellis leaves out that name instead of rejecting the whole import.
- If a type checker finishes but its output is over a limit, the error says so.
- Source menus in the web app stay open while the status refreshes.

## Known limitations

Read [Known limitations](known-limitations.md) before you rely on an answer. The most important ones:

- **No callers doesn't mean unused.** Search the repository's text too before you delete a function.
- **A passing rules check isn't full proof.** A reported `unknown` doesn't fail the check, and uses that Trellis didn't see aren't reported.
- **Some Rust macro calls need the resident server.** Without it, calls inside most macros are missing.
- **Some uses can be missing from a `complete` list,** if the type checker couldn't resolve the import.
- **Large repositories take time.** The first index and import can take minutes. 0.3 has no measured limits for time and memory.
