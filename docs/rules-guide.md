# Architecture rules guide

Architecture rules say which parts of a repository may use which others. People review and own them in one file, `.trellis/rules.toml`, at the repository root. Trellis checks the file against the indexed code and reports each reference as `conforms`, `deviates`, or `unknown`.

- **Trellis never writes rules by itself.** The CLI and the MCP tools only read. The web app's **Architecture** tab can edit an existing rules file, after you confirm a diff.
- **Agents propose, people approve.** An agent drafts or changes the file as a diff for review. It must not add an exception or loosen a rule just to make a check pass.
- **A passing check is not full proof.** `unknown` results don't fail it. See [What a check does not prove](#what-rules-checks-do-not-prove).

To start from a common layout (Rust, Next.js, React, NestJS, Spring Boot, FastAPI, Python), copy a [starter template](rules-starter-templates.md). The [rules contract](rules.md) is the full specification, and wins if this guide differs.

## Quick start

1. Create `.trellis/rules.toml`, or ask your coding agent to draft one with the `trellis_propose_rules` MCP prompt:

   ```toml
   version = 1

   # Lower order is higher in the stack: tooling may use api, and api may use core.
   [layers.tooling]
   order = 0
   display = "hidden"
   paths = ["tools/**", "build.rs"]

   [layers.api]
   order = 1
   paths = ["src/api/**"]

   [layers.core]
   order = 2
   paths = ["src/core/**"]

   # Every layer may use shared; shared may use only shared.
   [layers.shared]
   shared = true
   paths = ["src/model.rs"]
   ```

   `version = 1` is required. An unknown key is an error, never ignored.

2. Check it, inside the repository or with `--workspace /absolute/path`:

   ```sh
   trellis rules check > rules-report.json
   ```

3. [Read the result and fix the deviations](#read-and-fix-a-result).

## Check from a coding agent

Trellis 0.3 has no separate rules tool. Use the `rules` aspect of `trellis_explore`:

| Question | Call |
| --- | --- |
| Does the repository follow its rules? | `trellis_explore {schemaVersion: 1, target: ".", kind: "workspace", aspects: ["rules"]}` |
| What governs this file, even before I create it? | `trellis_explore {schemaVersion: 1, target: "src/api/new_route.rs", kind: "file", aspects: ["rules"]}` |
| Why is this one finding reported? | If the row has a `nextCall` (a `rule` target with `instance` and `expectedBasis`), make that call to see the rest of its evidence. A row without one already shows it all. |

Ask what governs a file before you edit it, and check the repository after the index has caught up with your edits. To check a change before you write it, use [`trellis rules diff --patch`](#compare-two-states). `trellis hook grade` can check each agent turn automatically; see [Grade each turn](agent-install.md#grade-each-turn).

## Read and fix a result

`trellis rules check` prints one JSON object and exits `0` only when it finds no deviation.

| Result | Exit | Meaning |
| --- | --- | --- |
| `payload.counts.deviates` is `0` | `0` | No unexcepted production deviation. Still look at `payload.counts.unknown`, `payload.unassignedFileCount`, `payload.partialFiles`, and `payload.limitations`. |
| `payload.counts.deviates` is above `0` | `1` | The deviations are in `payload.instances`. |
| `error` instead of `payload` | `1` | The rules file is invalid. `error` gives the line, the column, and the reason. |
| No JSON | not `0` | The command failed, for example with `rules_not_found`. The reason is on stderr. |

So a failing exit alone doesn't mean a deviation. In CI, save the report first: a pipe into `jq` hides the exit code. To list the deviations:

```sh
jq '.payload.instances[] | select(.status == "deviates" and (.excepted | not))
    | {rule, from: .target.path, to: .destination, uses: .referenceCount}' rules-report.json
```

Each instance is one rule, one source, and one destination, with up to 50 places in `evidence`. References from tests are listed in `payload.testOnly` and never fail the check.

Fix a deviation in this order:

1. **Change the code** so that the reference follows the allowed direction. Move the shared piece down or into a `shared` layer, or pass it in.
2. **Correct the layer** if the file is assigned to the wrong one. This changes the rules, so it needs review.
3. **Ask for a [reviewed exception](#reviewed-exceptions)** if the reference is right and the rule should stay.

## Layers

A layer has either an integer `order` or `shared = true`, never both, and at least one `paths` or `external` entry. The order of the tables in the file has no meaning.

| Reference | Verdict | To change it |
| --- | --- | --- |
| Within one layer | `conforms` | `within` in an [access rule](#access-rules) |
| Lower `order` to higher `order`, also past several levels | `conforms` | — |
| Higher `order` to lower `order` | `deviates` | Reviewed exception |
| Between two layers with the same `order` | `deviates` | `peers = "allow"` |
| Any layer to a shared layer | `conforms` | — |
| Shared layer to an ordered layer | `deviates` | `shared_outbound = "allow"` |
| From or to a file or package in no layer | `unknown` | `unassigned = "forbid"` makes each production file without a layer a deviation (`$unassigned`), even one with no references |

These three keys go in one table:

```toml
[layer_policy]
peers = "forbid"             # default
shared_outbound = "forbid"   # default
unassigned = "forbid"        # default is "allow"
```

- **Paths** are case-sensitive and start at the repository root. `*` and `?` stay within one directory; `**` crosses directories. `src/store/**` selects what is below `src/store/`, **not** `src/store.rs`.
- **Overlaps:** an exact path beats every glob, and a glob that is strictly narrower beats the wider one (`src/store/search/**` beats `src/store/**`). When neither is narrower and they are in two layers, the check fails with an `ambiguity` error.
- **`display`** is `"collapsed"` (default), `"expanded"`, or `"hidden"`. It is for the diagram only: a hidden layer also leaves **Most complex methods** and the default Treemap heat, but it is checked like any other.
- **`production = false`** makes a layer off limits to production code: a reference into it from outside such layers is a `$non_production` deviation. It needs `paths` and an `order`, and `display = "hidden"` does not imply it.

### Several apps

Trellis detects apps from build manifests: Cargo packages with a binary (the root package and workspace members), nested Cargo workspaces, `package.json`, `pyproject.toml` with a named `[project]` or `[tool.poetry]`, and runnable Maven or Gradle modules. A manifest in a hidden layer is not an app.

With two or more apps, **every ordered layer must name its app**, hidden layers too. A shared layer may list `apps`; without the key it serves all of them. `order` is compared only inside one app. A reference between two apps is `unknown` (`cross_app`) unless the source app declares what it may use:

```toml
# Needed only when the manifests don't show the real apps, or for may_use.
[apps.backend]
roots = ["."]

[apps.web]
roots = ["client"]
may_use = { backend = ["contracts"] }   # any other backend layer deviates

[layers.views]
app = "web"
order = 1
paths = ["client/views/**"]

[layers.contracts]
app = "backend"
order = 1
paths = ["contracts/**"]
```

An authored app replaces every detected app at or below its roots.

**A nested Cargo workspace** is an app with its own rules: the root file's layers don't apply to its files, unless the root file takes it over with an authored app or a hidden layer that selects its manifest. Without a rules file it is one layer, named by its directory. It can have its own `<directory>/.trellis/rules.toml`, with paths relative to that directory. For now such a file may contain only `version`, `[layers]`, `[layer_policy]`, `[apps]`, and `$layers` exceptions; any other key, a layer's `external` or `production = false` included, is an error.

## External packages

Ban a package everywhere, or give it a layer:

```toml
[external_policy]
deny = [{ language = "rust", package = "legacy-db", stdlib = false }]

[layers.adapters]
order = 3
paths = ["src/adapters/**"]
external = [{ language = "rust", package = "sqlx", stdlib = false }]
```

- All three fields are required. `language` is `rust`, `java`, `python`, `javascript`, or `typescript`. JavaScript and TypeScript need an entry each.
- `package` is the canonical name, not an alias: the Cargo package name, the Maven `groupId:artifactId`, the normalized (PEP 503) Python distribution name, the npm name or `@scope/name`, or the standard-library name with `stdlib = true`.
- Each use of a banned package is a `$external` deviation. For Rust, `declarations = true` in a `deny` entry also reports each workspace member whose `Cargo.toml` declares the package (`$declarations`), used or not.

## Access rules

An access rule says who may use a package, an npm scope, a layer, or an HTTP endpoint, whatever the layer order says:

```toml
[[access_rules]]
id = "sql-only-in-storage"
select = [{ language = "rust", package = "sqlx", stdlib = false }]
allow_only_from = ["storage"]
reason = "Only the storage layer talks to the database."

[[access_rules]]
id = "core-does-no-file-io"
select = [{ language = "rust", package = "std", stdlib = true, path = ["fs"] }]
forbid_from = ["core", "src/model/**"]

[[access_rules]]
id = "listeners-do-not-call-each-other"
select = [{ layer = "listeners" }]
within = "forbid_calls"
```

| Key | Meaning |
| --- | --- |
| `id` | Required, and unique among all rules. It must not start with `$`, which marks Trellis's own rules. |
| `select` | Required. Each entry is one of: a package as above (for Rust, optionally with a `path` inside it); `{language, npm_scope = "@scope", stdlib = false}`; `{layer = "name"}`; or `{resource = "endpoint", path_template = "/api/items/{id}", method = "GET"}`, where `method` is optional. |
| `allow_only_from` or `forbid_from` | One of them. Each entry is a layer name, or a path glob if it contains `/`, `*`, or `?`. |
| `declare_only_in` | Instead of those two, for Rust packages: the workspace members whose `Cargo.toml` may declare the package. It does not judge uses. |
| `within = "forbid_calls"` | Only with `{layer}` entries: files of the layer may not call each other. Calls to inherited members are allowed. |

### One owner per endpoint

`[[centralize]]` reports an HTTP endpoint that two or more owners call:

```toml
[[centralize]]
id = "one-owner-per-endpoint"
resources = ["endpoint"]
owner = "layer"    # or "file", "module" (the directory); default "layer"
access = "any"     # or "write", which ignores reads; default "any"
```

## Rules between declarations

A role selects declarations. A rule says what the declarations of one role must or must not do with those of another:

```toml
[roles.web-code]
select = { paths = ["src/main/java/com/example/web/**"], language = ["java"] }

[roles.repository-code]
select = { paths = ["src/main/java/com/example/repository/**"] }

[roles.resource-class]
select = { name = "*Resource", language = ["java"] }

[roles.base-resource]
select = { name = "BaseResource" }

[[rules]]
id = "web-does-not-call-repositories"
for_each = "web-code"
forbid = [{ calls = "repository-code" }]

[[rules]]
id = "resources-extend-the-base"
for_each = "resource-class"
require = [{ extends = "base-resource" }]
```

- A selector has one or more of `paths`, `name`, `language`, `extends`, and `implements`; all of them must match. `require` and `forbid` accept `calls`, `extends`, and `implements`.
- **A class does not have its methods' calls,** so a rule about calls says nothing useful for a role that selects only classes. Select the functions or methods, or select by path as above.
- **Calls in closures count** for the nearest named function around them. A closure that is the whole value of a file- or class-level name (`const load = () => …`) belongs to that name.
- **These rules need semantic evidence.** Without an imported [producer](producers.md) for the language, every constraint is `unknown`. With one:
  - `require` conforms when Trellis proves one such call or type; otherwise it stays `unknown`. It never deviates.
  - `forbid` deviates when Trellis proves one. A forbidden call conforms only when every call of the declaration is proved to go elsewhere. A forbidden `extends` or `implements` never conforms; without a proven one it stays `unknown`.
  - A target role that selects by `extends` or `implements` leaves the result `unknown`. Select targets by `name` or `paths`.

## Reviewed exceptions

An exception accepts one known deviation, with a reason. The result still shows it, with `excepted: true`, but it no longer counts.

```toml
[[exceptions]]
rule = "$layers"
target = { language = "rust", path = "src/store.rs" }
destination = { language = "rust", path = "src/navigation.rs" }
reason = "Reviewed justification for this pair"
```

| Rule | Exception |
| --- | --- |
| `$layers`, `$non_production`, and access rules between files | `target` and `destination`, each exactly `{language, path}` with a literal path. It covers every reference of that file pair, new ones too, and stops matching when a file moves. |
| `[[rules]]` | `target = {source_set, language, path, sid}`, copied from the finding (`sourceSetId` there is `source_set` here), and no `destination`. |
| `$external`, `$declarations`, `$unassigned`, `[[centralize]]`, and any package or endpoint destination | None. Change the rule instead. |

## Other keys

- `test_features = ["test-support"]`: Rust code under `#[cfg(feature = "test-support")]` counts as test code.
- `[[specifiers]]`: maps a custom JavaScript or TypeScript import prefix to files (`prefix`, with `dir`, `suffix`, or `exact`).
- `[[interfaces.wrappers]]`: names your own JavaScript or TypeScript HTTP request helpers (`callee`, `method`, `at`, `prefix`, and `root` or `app`), so that Trellis sees the endpoints they call.

The [contract](rules.md) has the exact form of each.

## CLI commands

All of them only read, and print JSON:

| Command | What it does |
| --- | --- |
| `trellis rules check` | Checks the repository. `--path GLOB` limits the source files, and can be repeated. `--format compact` leaves out proof fields ([details](rules-compact-output.md)). |
| `trellis rules for --path src/api/users.rs` | Says what governs 1 to 20 file paths: layer, allowed and forbidden targets, and rules. A file need not exist. Exits `0` whatever the verdicts. |
| `trellis rules diff …` | Compares two states. |
| `trellis references --path 'src/api/**'` | Lists the references behind the verdicts. |

### Compare two states

`trellis rules diff` reports what a change did, and exits `1` when it adds a deviation. A change it can't judge, because the evidence on one side is weaker, is `unconfirmed` and doesn't fail.

```sh
trellis rules diff --patch proposed.diff                      # a change that isn't applied yet
trellis rules diff --base-workspace /absolute/other-worktree  # another worktree, under its own rules
trellis rules diff --base GENERATION:REVISION                 # an earlier index revision
```

- `--patch` takes a file or `-`, in git's unified format, at most 512 KiB. It is applied in memory to the **indexed** files. The index follows your edits, so a `git diff` of edits you have already made fails with `patch_conflict`; use `trellis rules check` for those.
- `GENERATION:REVISION` is `payload.indexGeneration` and `payload.indexRevision` of an earlier check. A replaced revision is kept for about 15 minutes.

## What rules checks do not prove

- **Only observed, resolved references are checked.** Dependency injection, reflection, and runtime loading are not seen. An import that Trellis can't resolve is `unknown`, and references in a file listed in `partialFiles` can be missing.
- **The rules are read live, the code from the index.** Editing `.trellis/rules.toml` can change the result for the same index revision.
- **Limits:** the file is at most 2 MiB, with at most 1,024 entries in a collection (64 in `test_features`, `[[specifiers]]` and `[[interfaces.wrappers]]`) and 8,192 globs and selectors in total. Past a limit, the check fails; it never gives a partial answer.

## See also

- [Starter architecture templates](rules-starter-templates.md)
- [Architecture view](architecture-view.md), for the diagram and for editing exceptions
- [Reviewed architecture rules contract](rules.md)
