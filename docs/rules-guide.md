# Architecture rules guide

Trellis checks human-reviewed architecture rules stored in `.trellis/rules.toml` at the repository root. CLI commands and MCP tools are read-only; only the web app's **Architecture** tab writes `.trellis/rules.toml`, after showing a diff preview and asking for confirmation.

For copy-paste starting files, see [Starter architecture templates](rules-starter-templates.md). For the full normative specification and amendments, see the [Reviewed architecture rules contract](rules.md).

## Quick start

1. Create `.trellis/rules.toml` (or ask your coding agent to draft one with the `trellis_propose_rules` MCP prompt):

   ```toml
   version = 1

   [layers.api]
   order = 1
   paths = ["src/api/**"]

   [layers.core]
   order = 2
   paths = ["src/core/**"]

   [layers.shared]
   shared = true
   paths = ["src/model.rs"]

   [layers.tooling]
   order = 1
   display = "hidden"
   paths = ["tools/**", "build.rs"]
   ```

2. Check rules from the CLI and save the JSON report (do not pipe `trellis rules check` directly into `jq` in CI, because a pipeline hides its exit code `1` on deviations):

   ```sh
   trellis rules check > rules-report.json
   ```

3. From a coding agent using Trellis 0.3 MCP, read workspace rules or check a file before editing:
   - Checkout verdict: `trellis_explore {target: ".", kind: "workspace", aspects: ["rules"]}`
   - Governance for an existing or prospective file: `trellis_explore {target: "src/api/new_route.rs", kind: "file", aspects: ["rules"]}`
   - Explain one finding: follow the row's `nextCall` (an Explore `rule` target with `instance` and `expectedBasis`).

## Core concepts

### Layers and direction policy

Every layer has either an integer `order` or `shared = true` (never both), and at least one `paths` or `external` selector. Lower `order` sits higher in the stack; table order in TOML has no meaning.

| Reference direction | Default verdict | Override |
| --- | --- | --- |
| Same layer | `conforms` | — |
| Lower `order` -> higher `order` (downward, including skipping levels) | `conforms` | — |
| Higher `order` -> lower `order` (upward) | `deviates` (`$layers`) | Reviewed exception |
| Different layers with equal `order` (peers) | `deviates` (`$layers`) | `[layer_policy] peers = "allow"` |
| Any layer -> `shared = true` (including shared -> shared) | `conforms` | — |
| `shared = true` -> ordered layer | `deviates` (`$layers`) | `[layer_policy] shared_outbound = "allow"` |
| Source or destination in no layer | `unknown` | `[layer_policy] unassigned = "forbid"` makes unassigned production files `$unassigned` deviations |

- **Path specificity:** exact file paths beat globs; a proper-subset glob beats a broader glob (`src/store/search/**` beats `src/store/**`). Incomparable overlaps across two layers fail with a located ambiguity error. `src/store/**` selects descendants only, **not** `src/store.rs`.
- **`display` hint (presentation only):** `"collapsed"` (default), `"expanded"`, or `"hidden"`. Hiding a tooling or fixture layer removes it from the default Architecture diagram, **Most complex methods**, and default Treemap heat, without changing rule checks.
- **Non-production layers:** set `production = false` on a layer to forbid production sources outside non-production layers from reaching it (`$non_production` deviations). `display = "hidden"` does not imply `production = false`.

### Multiple apps

When Trellis detects two or more apps from build manifests (Cargo binary packages, `package.json`, `pyproject.toml` with `[project]` or `[tool.poetry]`, runnable Maven/Gradle modules) or authored `[apps.<name>]` tables:

- Each ordered layer names its app (`app = "web"`).
- Each shared layer optionally restricts apps (`apps = ["web", "api"]`; omitted means all apps).
- `order` is compared only within the same app. References across apps stay `unknown` (`cross_app`) unless declared with `may_use` or governed by `[[access_rules]]`.

### External package policy

Use `[external_policy]` to ban specific canonical packages (`$external` deviations, which take no exceptions), or assign packages to layers with `external = [...]`:

```toml
[external_policy]
deny = [{ language = "rust", package = "legacy-db", stdlib = false }]
```

- All three fields (`language`, `package`, `stdlib`) are required. `language` is `rust`, `java`, `python`, `javascript`, or `typescript`.
- Canonical names: Cargo declared package name, Maven `groupId:artifactId`, PEP 503 Python distribution name, npm package or `@scope/name`, or a standard-library catalog root.
- On Rust `deny` entries, `declarations = true` also reports workspace members declaring the dependency (`$declarations`).

### Access rules and centralization

- **`[[access_rules]]`** control which layers or path globs may use a package, npm scope (`npm_scope`), layer, or HTTP endpoint (`{resource = "endpoint", path_template = "...", method = "..."}`). Use `allow_only_from` or `forbid_from`, or `within = "forbid_calls"` on a `{layer}` selector to forbid cross-file calls inside that layer. Rust package selectors can also specify `path = ["fs"]`.
- **`[[centralize]]`** requires client calls to an HTTP endpoint to live in a single owner (`owner = "file" | "module" | "layer"`, `access = "any" | "write"`). Takes no exceptions.

### Roles and semantic constraints

`[roles.<name>]` selects declarations by `paths`, `name`, `language`, `extends`, or `implements`. `[[rules]]` checks `require` and `forbid` constraints (`calls`, `extends`, `implements`) between roles. Custom rule IDs must not start with `$` (reserved for Trellis built-in rules).

**What role constraints do not prove:** constraints use only non-stale bindings from a language's selected semantic producer. Without semantic bindings, constraints stay `unknown`; an absent `require` edge never reports `deviates`, and a `forbid` call rule reports `conforms` only when every call in a fully covered document is proven outside the target role.

### Reviewed exceptions

Exceptions approve specific witnessed violations without hiding underlying evidence (`excepted = true`, excluded from deviation totals).

- **Layer, access-rule, and `$non_production` file pairs** use exact literal `{language, path}` endpoints (no globs, no `source_set` or `sid`):

  ```toml
  [[exceptions]]
  rule = "$layers"
  target = { language = "rust", path = "src/store.rs" }
  destination = { language = "rust", path = "src/navigation.rs" }
  reason = "Reviewed justification for this pair"
  ```

- **Named declaration rules (`[[rules]]`)** use the four-field target `{source_set, language, path, sid}` copied from the evaluated finding and omit `destination`.
- **`$external`, `[[centralize]]`, and endpoint access rules** take no exceptions.

### Other supported top-level keys

- `test_features = ["test-support"]`: marks Rust sites under `#[cfg(feature = "...")]` as test sites rather than production.
- `[[specifiers]]`: maps custom JS/TS virtual specifier prefixes (`prefix`, `dir`, `suffix`, `exact`) to checkout files.
- `[[interfaces.wrappers]]`: names JS/TS HTTP request wrapper helpers (`callee`, `method`, `at`, `prefix`, `root` or `app`) for endpoint evidence only.

## CLI commands

All CLI commands are read-only and print JSON:

```sh
trellis rules check --format json
trellis rules check --format compact
trellis rules check --path 'src/api/**'
trellis rules diff --base GENERATION:REVISION
trellis rules diff --base-workspace /absolute/path/to/other-worktree
trellis rules diff --patch changes.diff
trellis rules for --path src/api/users.rs --path src/core/new_file.rs
trellis references --path 'src/api/**' --limit 5
```

- `trellis rules check` exits `1` when unexcepted production deviations exist (test-only deviations never fail production checks). `--format compact` omits per-entry proof fields; see [Compact rules evidence](rules-compact-output.md) for the exact retained fields.
- `trellis rules diff` compares two retained revisions, two worktrees, or head against a git unified diff (`--patch FILE` or `-` for stdin, max 512 KiB) and exits `1` when the later side introduces new deviations.
- `trellis rules for` accepts `1` to `20` checkout-relative paths (files need not exist yet) and reports each path's layer, allowed/forbidden target layers, and matching rules.

## What rules checks do not prove

- Only observed, resolved structural references are checked. Unassigned files and unresolved imports stay `unknown`; a clean exit `0` does not prove complete coverage. Always inspect `counts.unknown`, `unassignedFileCount`, and `limitations`.
- `.trellis/rules.toml` is read live (max 2 MiB, 1,024 entries per collection) against one pinned code snapshot. Editing `.trellis/rules.toml` can change results at an unchanged code pin.

## See also

- [Starter architecture templates](rules-starter-templates.md)
- [Compact rules evidence](rules-compact-output.md)
- [Reviewed architecture rules contract](rules.md)
- [Set up coding agents: Grade each turn](agent-install.md#grade-each-turn)
