# Trellis quickstart

Get Trellis running on a local checkout in minutes: install the binary, open the web app, connect a coding agent over MCP, and optionally add compiler-grade semantic evidence and architecture rules.

Trellis indexes JavaScript, TypeScript, Rust, Java, and Python on your machine without running repository code. Every answer states what it can prove and what it cannot. Read [Known limitations](known-limitations.md) before relying on results.

## 1. Install

Check [GitHub Releases](https://github.com/SquashMerge/trellis/releases) for published versions and set `VERSION` accordingly (`0.3.0` below is an example). Archives up to `0.2.4` contain only `trellis`; omit the two driver binaries from `install` and `xattr` for those versions. Manual and pull-request workflow artifacts are candidates, not published releases; see [Release builds](releases.md).

| Platform | Target name |
| --- | --- |
| ARM64 macOS 14 or later (with Metal) | `aarch64-apple-darwin` |
| x86-64 Linux, glibc 2.31 or later (CPU-only) | `x86_64-unknown-linux-gnu` |
| ARM64 Linux, glibc 2.31 or later (CPU-only) | `aarch64-unknown-linux-gnu` |

Download the archive and its SHA-256 checksum, then verify it. Set `TARGET` to your platform's value from the table first. On Linux, use `sha256sum -c` instead of `shasum -a 256 -c`:

```sh
VERSION=0.3.0
TARGET=aarch64-apple-darwin
BASE=https://github.com/SquashMerge/trellis/releases/download/v$VERSION
curl -fLO "$BASE/trellis-$VERSION-$TARGET.tar.gz"
curl -fLO "$BASE/trellis-$VERSION-$TARGET.tar.gz.sha256"

shasum -a 256 -c "trellis-$VERSION-$TARGET.tar.gz.sha256"
tar xzf "trellis-$VERSION-$TARGET.tar.gz"
```

The binaries are unsigned. Only if you downloaded the archive with a browser on macOS, clear the quarantine flag now, because `install` copies it:

```sh
xattr -d com.apple.quarantine trellis trellis-rust-analyzer-driver trellis-pyrefly-driver
```

Install the three executables into one directory on your `PATH`:

```sh
mkdir -p ~/.local/bin
install -m 755 trellis trellis-rust-analyzer-driver trellis-pyrefly-driver ~/.local/bin/
export PATH="$HOME/.local/bin:$PATH"
trellis --version
```

Add the `export PATH` line to your shell startup file (such as `~/.zshrc`).

**What is in the archive:** `trellis`, `LICENSE`, `THIRD-PARTY-NOTICES`, `trellis-rust-analyzer-driver`, and `trellis-pyrefly-driver`. The two drivers keep Rust and Python semantic evidence fresh after edits. Trellis looks for them only beside its own executable and accepts only matching release builds, so keep the three programs together and upgrade them together. Without the drivers, everything else still works.

Examples below also use [`jq`](https://jqlang.org) to filter JSON output.

### Optional local semantic search

To enable local vector similarity in `trellis_search` (in addition to lexical search), install the pinned `voyageai/voyage-4-nano` model once per machine. This needs network access:

```sh
trellis model install
```

Trellis never downloads model weights automatically. Defaults work without a config file or environment variables (Metal on macOS ARM64 releases, CPU on Linux). Configuration is read only at daemon startup: if a daemon is already running, close active MCP clients, run `trellis daemon stop` (this also ends a running `trellis serve`), and start Trellis again. See [Local semantic-search model and vector cache](semantic-search-local-cache.md) for config overrides, restart steps, and diagnostics.

## 2. Start Trellis and connect the web app

Create a private directory for the browser token, then start `trellis serve` inside your repository:

```sh
mkdir -m 700 -p ~/.trellis-private
cd /path/to/your/repo
trellis serve --token-file ~/.trellis-private/token
```

Open **http://127.0.0.1:8877/**. Paste the token (`cat ~/.trellis-private/token`) or choose **Load token file instead**, then select **Connect**. Optional **Remember token on this browser** saves it in browser local storage until you select **Disconnect** (under **⋯**).

- **Token file rules:** keep the file outside the checkout. `serve` creates it if it doesn't exist. An existing file must be yours and have mode `600`, or `serve` stops with `insecure token file`. See [Running `trellis serve`](daemon-operations.md#running-trellis-serve).
- **Common options:** `--workspace PATH` selects another checkout; `--bind 127.0.0.1:9000` picks another loopback port (non-loopback addresses are refused).
- **Indexing and updates:** Trellis indexes on first use and watches active checkouts, refreshing a few seconds after file saves or branch switches without running repository code. Run `trellis index` in another checkout to add it to the web app's checkout menu.
- **Stopping:** Ctrl-C stops only `serve`; the per-user background daemon keeps running (exiting after 30 minutes idle once no clients remain). To stop everything — or before changing `--bind` or `--token-file` — run:

```sh
trellis daemon stop
```

`trellis daemon stop` cancels indexing, imports and producer runs that are still going, and waits until the daemon has stopped. Wait for an import first if you want it to finish. For detached `serve` recipes (`nohup setsid` / macOS Python `os.setsid()`), browser token details, and `trellis gc`, see [Daemon, web server, and storage operations](daemon-operations.md).

## 3. What each view shows

The top bar switches between **Diagrams** and **Files**. The **Inspector** panel on the right shows measured evidence for your current selection.

**Diagrams** has five tabs:

- **Architecture:** authored layers and references between them, with rule deviations in red. Requires a [rules file](#6-architecture-rules).
- **Treemap:** directories and files sized by physical lines, colored by complexity metric or production/test role.
- **Sequence:** step-by-step static possible paths (calls, branches, returns) for a method chosen from **Most complex methods** or the file tree. Not a runtime trace. **Show all steps** reveals incidental calls and detail; **Show calls** returns to the calls-first view.
- **Classes:** declared classes, fields, and methods (shown only when the checkout has production code in a supported language). Does not draw inheritance edges yet.
- **Deviations:** tree of files, functions, and lines that break your architecture rules.

**Files** shows the indexed file tree, read-only cached source, symbol outline, and uncommitted Git diff against `HEAD` (labelled as not indexed).

## 4. Connect a coding agent with MCP

`trellis mcp` is a read-only stdio MCP server. It needs no browser token and starts the daemon automatically, so you do not need `trellis serve`.

**Automated setup (recommended).** Run this inside your repository:

```sh
trellis install --agents claude,codex
```

Then start `claude` there and approve the `trellis` server. In Codex, trust the project, and trust any hooks in `/hooks`.

Supported clients: `claude`, `codex`, `cursor`, `copilot`, and `opencode`. `trellis install` previews every change and asks before writing. Add `--hooks` for Claude Code or Codex to install the events and turn-grading hooks. Use `trellis uninstall` to remove entries and `trellis doctor` to check them.

**Manual Claude Code setup** (`.mcp.json` at the repository root, using absolute paths):

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo"]
    }
  }
}
```

For manual **Claude Desktop** config, **Antigravity (`agy`)** config with `--text-results` (required for text-only MCP clients), and MCP skills support in Claude Code and OpenCode, see [Set up coding agents](agent-install.md#manual-mcp-client-configuration).

**How agents use Trellis 0.3:**

1. Find declarations with `trellis_search`. `match: "auto"` (the default) lists the declarations with exactly the name you ask for, or ranks by meaning; `"name"` and `"meaning"` do only one. Pass a hit's `target` into `trellis_explore` with `kind: "symbol"`.
2. In a repository you don't know, ask `trellis_explore {target: ".", kind: "workspace"}` for index status, per-language syntax and semantic coverage, and apps.
3. Inspect a symbol, file, directory, endpoint, layer, app, or rule with `trellis_explore` (`declaration`, `callers`, `callees`, `references`, `rules`, `endpoints`, `source`, `metrics`, `structure`). Pass `evidenceBasis` back as `expectedBasis` when paging. Open returned paths and lines with your own file reader.
4. Use `trellis_show` to display a symbol (`sequence` or `class`) or file (`source` + `line`) in the open browser viewer.

On a cold checkout, the first call of any of the three starts background indexing and returns retryable `index_not_ready` with progress; retry after a few seconds.

A CLI read (`trellis status`, `symbols`, `query`, `references`, `rules check`, or `metrics`) on a cold checkout also starts indexing. Unlike MCP, it waits up to 90 seconds (printing progress to stderr), so you do not need to run `trellis index` first. After that, the command fails with `index_not_ready` while indexing continues; run it again.

For opt-in OpenTelemetry trace export, see [Telemetry](telemetry.md).

### Events in the prompt (clients without MCP Events)

Clients with MCP Events get pushed notifications when semantic evidence becomes fresh, deviations change, or a producer needs attention. For clients without MCP Events, a prompt hook runs `trellis events pending --hook-input` (or `--session <id>`) to print unseen events as short sentences, then marks them delivered. The first poll only registers the session; sessions last 1 hour in memory, and the command never starts the daemon.

Install it automatically with `trellis install --agents claude --hooks events`, or see [Set up coding agents: Events in the prompt](agent-install.md#events-in-the-prompt-clients-without-mcp-events) for manual hook JSON.

## 5. Add semantic evidence

Out of the box, Trellis has **syntax evidence**: declarations, call sites, control regions, and structural references extracted from source text. Calls stay unresolved because Trellis does not guess targets.

To resolve call targets, install and run a language's pinned SCIP indexer (*producer*). Producers are optional and added per language. Inside your repository, check what it needs (read-only, no daemon required, exits `0`; add `--json` for machine-readable output):

```sh
trellis producer doctor
```

Install a missing producer at its exact pinned version (prints the command and asks unless `--yes` is passed; never installs prerequisites):

```sh
trellis producer install scip-typescript
```

### Install the producers

Trellis accepts only these exact versions and refuses version-manager shims (`mise`, `asdf`, `pyenv`):

| Language | Producer | Pinned version | Install |
| --- | --- | --- | --- |
| JavaScript, TypeScript | `scip-typescript` | `0.4.0` | `npm install -g @sourcegraph/scip-typescript@0.4.0` (needs Node/npm) |
| Python | `pyrefly` | `1.6.0-dev.2` | `trellis producer install pyrefly` (installs to `~/.local/bin/pyrefly`; needs `curl`, `tar`, `gzip`) |
| Java | `scip-java` | `0.14.2` (reports `0.0.0-SNAPSHOT`) | `trellis producer install scip-java` (installs to `~/.local/bin/scip-java`; needs `curl`, JDK 17+) |
| Rust | `rust-analyzer` | `1.99.1` | `rustup toolchain install 1.99.1 --component rust-analyzer` (or `rustup component add rust-analyzer --toolchain 1.99.1`) |

Make sure `~/.local/bin` is on your `PATH`, then re-run `trellis producer doctor` until each needed producer shows `ready`.

### Run a producer

Every run has two steps: `plan` inspects inputs and prints `planSha256` without running anything; `run` executes only if the hash still matches.

```sh
cd /path/to/your/repo
PLAN=$(trellis producer plan --producer scip-typescript | jq -r .planSha256)
trellis producer run --producer scip-typescript --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

Success is `"state": "done"` and `"outcome": "imported"`. Use the same commands for `pyrefly` and `scip-java`.

`rust-analyzer` always requires `--trust trusted` on both commands (because build scripts and proc macros cannot be disabled):

```sh
PLAN=$(trellis producer plan --producer rust-analyzer --trust trusted | jq -r .planSha256)
trellis producer run --producer rust-analyzer --trust trusted --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

- `--trust restricted` (default) runs no repository code. `--trust trusted` allows repository build logic (unsandboxed); use it only on code you trust.
- Default limits are 30 minutes (`--timeout-secs 1800`) and 8 GiB RAM (`--memory-mib 8192`; `rust-analyzer` defaults to half of machine RAM, clamped to 8–16 GiB).
- After edits, repeat `plan` and `run` to refresh semantic evidence.

See [Semantic producers](producers.md) for trust-profile details (including trusted `scip-java` in-checkout builds), failure diagnostics, project settings overrides, and `trellis producer pickup`.

### Automatic re-runs (optional)

Automatic re-runs are off by default. Enable them per producer in `.trellis/producers.toml` at the checkout root:

```toml
[auto.rust-analyzer]
enabled = true
```

The file alone starts nothing: each producer also needs one successful manual `trellis producer run` (`"outcome": "imported"`), which records approval, trust profile, and resource limits. See [Semantic producers: Automatic re-runs](producers.md#automatic-re-runs) for `quietSecs`, `minIntervalSecs`, battery/load gates, and `trellis producer status`.

#### Keep evidence fresh with a resident server

Add `resident = true` under `[auto.<producer>]` to keep a producer process warm and import incremental deltas within seconds of an edit (`quietSecs` defaults to `2`, `minIntervalSecs` to `5`):

```toml
[auto.rust-analyzer]
enabled = true
resident = true
```

Resident mode supports all four producers (`rust-analyzer`, `pyrefly`, `scip-typescript`, `scip-java`). Rust and Python require the matching driver binaries beside `trellis`; Java needs a Gradle build and a manual run with `--trust trusted`. A resident server holds memory while it waits. See [Semantic producers: Resident servers](producers.md#resident-servers) for memory use, idle timeouts, and when Trellis falls back to a normal run.

### Upgrading Trellis

From 0.2, follow [the steps in the 0.3 release notes](release-notes-0.3.md): most MCP tools have new names.

When a Trellis upgrade creates the index again, as from 0.2.4 to 0.3, type checker evidence is gone until the producers have run again ([#2170](https://github.com/SquashMerge/trellis/issues/2170)). Automatic runs that are still approved start by themselves. Otherwise status, the web app, and MCP report **semantic evidence needs re-import**; run the producer once by hand to clear it. See [Semantic producers: Upgrading Trellis](producers.md#upgrading-trellis).

## 6. Architecture rules

Architecture rules live in one human-reviewed file, `.trellis/rules.toml`, at the repository root. Trellis writes it only when you confirm a diff in the web app's Architecture tab. Minimal example:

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

- Lower `order` is higher in the stack. References going down are allowed; references going up or between peer layers (same `order`) are deviations.
- A `shared = true` layer can be referenced by any layer, but references out of it into ordered layers are deviations.
- Unassigned files remain visible as `unknown`, not passing.
- `display` controls only the Architecture diagram (`"collapsed"` default, `"expanded"`, or `"hidden"` — hidden layers are also excluded from **Most complex methods**); rule checks still cover every layer.

Check rules from the CLI (prints JSON with `.payload.counts` and `.payload.instances`):

```sh
trellis rules check > rules-report.json
```

`trellis rules check` exits `1` when deviations exist or when the check fails (such as a missing rules file). Save stdout to a file rather than piping directly to `jq`, because a pipeline hides the exit status of `trellis`. Use `--path 'src/**'` to restrict source files, or `--format compact` for compact evidence.

Agents check rules with `trellis_explore {target: ".", kind: "workspace", aspects: ["rules"]}` and can draft `.trellis/rules.toml` proposals with the `trellis_propose_rules` MCP prompt. See [Starter templates](rules-starter-templates.md) and the [Rules reference](rules.md).

### Grade each turn

A hook can run `trellis hook grade` at prompt submit and agent stop so coding agents learn about newly introduced architecture deviations before finishing a turn. When no deviation changed, it prints nothing. Pass `--fail-on new` to block a stop until new deviations are fixed (once per distinct result).

Install it for Claude Code or Codex with:

```sh
trellis install --agents claude,codex --hooks grade
```

See [Set up coding agents: Grade each turn](agent-install.md#grade-each-turn) for exact timeout settings, long-turn retention limits, Claude Code subagent caveats, and manual hook JSON.

## 7. Read the results

### Syntax or semantic

Every answer states its evidence tier:

- **Syntax:** measured from source text; call targets are unverified.
- **Semantic:** call targets resolved by a pinned producer at a matching revision.

Where to see it:

- **Web app:** the Sequence header shows `Semantic bindings · <producer>` or `Syntax only` with the reason; unverified calls are labelled (for example, `measured syntax; target unverified`).
- **MCP:** `trellis_explore {target: ".", kind: "workspace"}` reports each language's semantic availability, freshness, and coverage. In `trellis_explore` call sections, pass `detail: "full"` for per-call `evidenceTier` and bindings; compact rows omit `freshness` when `fresh` and carry warning codes when evidence is syntax-only or stale. `trellis_search` results are always syntax declarations (never semantic call bindings).
- **CLI:**

```sh
trellis status | jq '.semanticLanguages[] | {language, semanticState, semanticProducerId, coverage: .coverage.summary}'
```

### Partial

`partial` means Trellis knows something may be missing — not that returned items are wrong. Never read a missing call or reference in a partial answer as proof that none exists.

In `trellis_explore`, `completeness.status` says how a whole list stands. A list of calls (`callers`, `callees`) is `complete`, `listed` or `gaps`, on every page. A list of references is `complete` or `partial`.

- `complete`: Trellis found no gap in the source it searched, and every site in the list is proved. `completeness.limits` names what is still excluded (aliases, function values, re-exports, dynamic dispatch, implicit calls, procedural macros). **Zero callers in a `complete` answer does not prove a function is unused** — see [What `complete` leaves out](known-limitations.md#what-complete-leaves-out).
- `listed` (calls): nothing that Trellis checked forces `gaps`, but something is still open. `completeness.reasons` names it. For example, `unprovenSites` means that some listed calls have no proved target, and `unverifiedInclude` that Trellis couldn't check where an `include!` leads; it may bring in more calls.
- `gaps` (calls): calls may be missing, no file was searched, or the page wasn't checked against the earlier ones; `completeness.reasons` says why. See [How a list of calls stands](mcp-tools.md#how-a-list-of-calls-stands).
- `partial` (references): something may be missing or the answer was cut off; `completeness` and `warnings` say why. Any file with a gap makes the answer `partial`, whatever you asked about ([#1789](https://github.com/SquashMerge/trellis/issues/1789)).

In `trellis status`, `coverage` counts files per language as `complete`, `partial`, or `failed` (with `coverage.summary` giving reasons, such as `native macro/attribute gaps only` or `not in producer output`). `failed` usually means a file was not compiled by the producer or changed after import. The most common cause of `partial` in Rust is opaque macros; see [Rust macros](known-limitations.md#rust-macros).

### Stale and possibly stale

Editing an indexed source file affects semantic evidence for producers covering that language. Editing a manifest, lockfile, project config, or ignore file makes every producer's evidence possibly stale. Until you re-import:

- **Stale:** this file changed since import. Its calls fall back to syntax, and it counts as `failed` under `coverage`.
- **Possibly stale:** another file in the same producer's language (or a project config) changed. Trellis keeps prior targets labelled `possiblyStale` and stops expanding through them. Edits confined to other languages leave unrelated producers `fresh`.

Where to see it:

- **Web app:** Sequence falls back to `Syntax only · Semantic evidence for <file> is stale…`. Note: the green **Fresh** indicator in the top bar tracks the **syntax** index only, not semantic evidence.
- **MCP:** changed-file calls fall back to syntax (`boundaryReason: "missingEvidence"` or `freshness: "stale"` if old evidence is shown); unchanged-file calls keep targets marked `freshness: "possiblyStale"`; workspace language rows show the worst `semantic.freshness` with `available: false`.
- **CLI:** `trellis status` reports `semanticState: "stale"` in both cases.

`fresh` returns after a validated re-import.

## Next

- [Known limitations](known-limitations.md)
- [Set up coding agents](agent-install.md)
- [Semantic producers](producers.md)
- [Daemon, web server, and storage operations](daemon-operations.md)
- [Local semantic-search model and vector cache](semantic-search-local-cache.md)
- [Rules reference](rules.md) and [Starter templates](rules-starter-templates.md)
- [Telemetry](telemetry.md)
- [Release builds and installed-binary MCP dogfood](releases.md#installed-binary-mcp-dogfood)
