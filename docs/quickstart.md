# Trellis quickstart

Trellis is a local code browser for JavaScript, TypeScript, Rust, Java and Python. It indexes a checkout on your machine, then shows you its architecture, file sizes, classes and static call sequences in a web app, and answers the same questions for coding agents over MCP. It reads your code without running it, and it marks what it can prove and what it can't. Everything stays on your machine.

See [known limitations](known-limitations.md) before you rely on it.

## 1. Install

Check the [GitHub Releases page](https://github.com/SquashMerge/trellis/releases) for published
archives. The commands below use `0.3.0` as an example; they do not mean that version has
been published. Set `VERSION` to an available release. Archives up to 0.2.4 hold only `trellis`,
so leave the two drivers out of the `install` and `xattr` lines for those. Manual and pull-request workflow
artifacts are candidates, not published releases; see [Release builds](releases.md).

| Platform | Target name |
| --- | --- |
| ARM64 macOS 14 or later, with Metal | `aarch64-apple-darwin` |
| x86-64 Linux, glibc 2.31 or later | `x86_64-unknown-linux-gnu` |
| ARM64 Linux, glibc 2.31 or later | `aarch64-unknown-linux-gnu` |

Download the archive and its checksum, check it, and put its three programs in one folder on your `PATH`:

```sh
VERSION=0.3.0
TARGET=aarch64-apple-darwin
BASE=https://github.com/SquashMerge/trellis/releases/download/v$VERSION
curl -fLO "$BASE/trellis-$VERSION-$TARGET.tar.gz"
curl -fLO "$BASE/trellis-$VERSION-$TARGET.tar.gz.sha256"

shasum -a 256 -c "trellis-$VERSION-$TARGET.tar.gz.sha256"   # Linux: sha256sum -c
tar xzf "trellis-$VERSION-$TARGET.tar.gz"
# Only for a browser download on macOS, and before installing, because install copies the flag:
# xattr -d com.apple.quarantine trellis trellis-rust-analyzer-driver trellis-pyrefly-driver
mkdir -p ~/.local/bin
install -m 755 trellis trellis-rust-analyzer-driver trellis-pyrefly-driver ~/.local/bin/
export PATH="$HOME/.local/bin:$PATH"
trellis --version
```

Add the `export` line to your shell's startup file (such as `~/.zshrc`) to keep it.

The archive holds these programs and `LICENSE`:

- **`trellis`** is Trellis itself.
- **`trellis-rust-analyzer-driver`** and **`trellis-pyrefly-driver`** keep Rust and Python [evidence fresh within seconds of an edit](#keep-evidence-fresh-with-a-resident-server). Trellis looks for them only in the folder that holds its own binary, and accepts only the exact builds released with it. So keep the three together, and replace all three when you upgrade. Without the drivers everything else works. TypeScript, JavaScript and Java need no extra file.

The binaries aren't signed, so macOS quarantines them if you downloaded the archive with a browser. Once the checksum is right, clear that flag with the `xattr` line above, before you install.

The examples below also use [`jq`](https://jqlang.org) to read Trellis's JSON output.

### Optional local semantic search

For semantic symbol search, install the local embedding model before starting Trellis:

```sh
trellis model install
```

This explicit command needs network access on first install. It downloads and verifies
the reviewed `voyageai/voyage-4-nano` model into a shared user-wide directory, so you
only need to install it once across checkouts. Defaults work without a configuration file
or model environment variables, including for Claude Desktop. Backend selection is
automatic: official macOS ARM64 releases support Metal with CPU fallback; Linux
releases use CPU.

The model is optional for the browser and lexical symbol search, but required for
vector-based semantic symbol search. Trellis never downloads weights implicitly.
If a daemon is already running, install prints a restart hint. Close active MCP clients,
then run `trellis daemon stop` and start Trellis again to load the model. Restart any
`trellis serve` command too. Model loading and vector coverage build in the background;
lexical results stay available. See the [restart steps](semantic-search-local-cache.md#configuration-and-daemon-restart).
See the [local model guide](semantic-search-local-cache.md) for optional configuration
and availability diagnostics.

## 2. Start Trellis and connect the web app

Create a private folder for the token, then start Trellis from your repository:

```sh
mkdir -m 700 -p ~/.trellis-private
cd /path/to/your/repo
trellis serve --token-file ~/.trellis-private/token
```

`serve` prints the address. Then open **http://127.0.0.1:8877/**. Trellis indexes the checkout in the background once the web app, a CLI command or an MCP client first uses it.

**How the token file works.** The web app needs a token to talk to Trellis. If the file doesn't exist, `serve` creates it with a random token, readable only by you. If it exists, `serve` reuses it. The file must:

- be outside the checkout;
- have a parent folder that already exists;
- be private to you (mode `600`). Otherwise `serve` stops with `insecure token file`.

**To connect,** paste the token (`cat ~/.trellis-private/token`) or choose **Load token file instead** and pick the file, then select **Connect**. **Remember token on this browser** is optional: it keeps the token in this browser's local storage until you select **Disconnect** (under the **⋯** menu).

**Useful `serve` options:**

- `--workspace PATH` serves a checkout other than the current one.
- `--bind 127.0.0.1:9000` uses another port. Only loopback addresses are accepted.

**Stopping.** `serve` is a thin client of a per-user background process, `trellis daemon`, which does the work. Ctrl-C ends `serve`, but the daemon keeps running and the web app keeps working. Running the same `serve` command again attaches to it. While `serve` runs, its control connection keeps the daemon alive even without an open browser. After the last `serve` stops, the daemon may exit after its ordinary 30-minute idle grace if no other clients or work remain.

To stop everything, or before you change the port or token file, stop the daemon. Otherwise `serve` fails with `serve bind conflicts with running listener` or `serve token file conflicts with running listener`.

```sh
trellis daemon stop
```

Stop waits for accepted indexing or import work to finish and for the old daemon
to release ownership. It can take longer than a minute; there is no completion
read timeout.

### Keep a live serve detached

For a long-running live instance, do not leave `serve` owned by an agent's tool
shell. Use both `nohup` (ignore terminal hangup) and a new session (detach from
the shell's process group), with stdin and both output streams redirected.
Use an installed binary and absolute paths, not `cargo run`.

On **Linux**, `setsid` is provided by util-linux:

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
nohup setsid /absolute/path/to/trellis serve \
  --workspace /absolute/path/to/checkout \
  --token-file "$HOME/.trellis-private/token" \
  </dev/null >"$HOME/.trellis-private/serve.log" 2>&1 &
```

**macOS does not ship `setsid`.** With Python 3 installed, create the session
before replacing the launcher with Trellis:

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
nohup python3 -c 'import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])' \
  /absolute/path/to/trellis serve \
  --workspace /absolute/path/to/checkout \
  --token-file "$HOME/.trellis-private/token" \
  </dev/null >"$HOME/.trellis-private/serve.log" 2>&1 &
```

Check `serve.log` for the readiness banner. `nohup` alone does not create a new
session, and `&` alone does not detach it. Detachment does not prevent a tool
that explicitly kills all its descendants from stopping it; use a persistent
terminal or a user service manager in that environment.

`serve` logs `SIGTERM` or `SIGINT` when explicitly stopped and exits successfully.
If its daemon control connection closes independently, even after a normal daemon
exit, it logs `daemon_unavailable` and exits nonzero. EOF cannot reveal the
daemon's OS exit status: `serve` may have attached to an already-running daemon.
The log says the status is unavailable rather than guessing it.

**More checkouts.** One daemon handles all your checkouts. Run `trellis index` in another checkout, and it appears in the checkout menu at the top of the web app.

**Staying up to date.** Trellis watches each open checkout and refreshes its index a few seconds after you save a file or switch branches. It doesn't run your code or your build to do this.

## 3. What each view shows

The top bar switches between **Diagrams** and **Files**.

**Diagrams** has five tabs:

- **Architecture** draws your layers and the references between them, with arrows that break your rules in red. It needs a [rules file](#6-architecture-rules). Without one, it tells you so.
- **Treemap** shows folders and files sized by lines. Color shows a complexity metric that you choose, or production versus test.
- **Sequence** shows what a method does, step by step: calls, branches and returns. Pick a method from **Most complex methods** or from the file tree. These are static possible paths, not a runtime trace. **Show all steps** restores admitted detail and incidental calls; **Show calls** returns to the calls-first view.
- **Classes** finds a class and shows its declared fields and methods. The tab appears only when the checkout has production code in a language the class catalog reads.
- **Deviations** lists every production reference that breaks your layer rules, as a tree of files, functions and lines. It uses the same [rules file](#6-architecture-rules) as Architecture.

**Files** is a file tree with a read-only source view. It shows the indexed version of a file, and uncommitted changes against `HEAD` when you have them.

The **Inspector** panel on the right shows the evidence for whatever you've selected.

## 4. Connect a coding agent with MCP

`trellis mcp` is a read-only MCP server that talks over stdin and stdout. It needs no token, and it starts the daemon if it isn't running, so you don't need `serve` for it.

**The quick way.** `trellis install --agents claude,codex` (or `cursor`, `copilot`, `opencode`) registers the server, adds a short Trellis usage block to the agent's instruction file and, with `--hooks`, the events and grade hooks below. It previews every change and asks first; `trellis uninstall` removes it again and `trellis doctor` checks it. See [Set up coding agents](agent-install.md) for what it writes for each client. The sections below do the same by hand.

**Claude Code.** Put this in `.mcp.json` at the root of your repository. Replace
both example paths with the absolute binary and checkout paths on your machine:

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

Start `claude` in the repository and approve the server when asked. `claude mcp list` shows its status.

Claude Code versions with MCP skills support also get four Trellis skills from the server, loaded only when a task needs them: `trellis:explore-checkout`, `trellis:impact-analysis`, `trellis:evidence-freshness` and `trellis:propose-rules`. They ship inside the binary, so they always match its tools. OpenCode v2.4.3 and later also loads MCP skills, behind an experimental flag: set `"experimental": {"mcp_skills": true}` in its config, or `OPENCODE_FLAGS=mcp_skills`. Skills appear there as `<server>:<skill>`, such as `trellis:impact-analysis` for a server named `trellis`. Clients without skills support, such as Claude Desktop, still get the same tools and the `trellis_propose_rules` prompt.

**Claude Desktop.** Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (**Settings → Developer → Edit Config** opens it), then restart the app. Desktop doesn't start in your repository and doesn't use your shell's `PATH`, so use absolute paths for both the binary and the checkout:

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/Users/you/.local/bin/trellis",
      "args": ["mcp", "--workspace", "/Users/you/path/to/repo"]
    }
  }
}
```

**Antigravity (`agy`).** Google's Antigravity shows the model only a tool result's text, so add `--text-results`: without it the agent sees a one-line summary and none of Trellis's data. Put this in `.agents/mcp_config.json` at the root of your repository, or in `~/.gemini/config/mcp_config.json` for every project:

```json
{
  "mcpServers": {
    "trellis": {
      "command": "/absolute/path/to/trellis",
      "args": ["mcp", "--workspace", "/absolute/path/to/repo", "--text-results"]
    }
  }
}
```

With `--text-results`, each result's text is the whole answer as JSON, `structuredContent` is left out and tools advertise no output schemas. The answers hold the same data. Use it for any other client that forwards only the text, and leave it out for the clients above. It doesn't work with `--full-output-schemas`.

Limits seen with `agy` 1.6.1:

- **Long answers go to a file.** Antigravity showed the agent a 5 KB answer directly, and saved one of 12 KB to a file for the agent to read. The file holds the whole answer.
- **One file read stops at 46,080 bytes.** Antigravity tells the agent so, and the agent reads on from there. An answer of 57 KB took two reads, and no rows were lost.
- **Smaller answers save these extra steps.** Answers are compact by default, so leave out `detail:"full"`.
- **Timeouts.** Antigravity's documented defaults are 3 minutes for a call and 5 minutes to connect, far longer than Trellis takes to answer.

**In use.** The first call on a new checkout can return `index_not_ready` while it indexes. It's safe to retry after a few seconds. A CLI read (`trellis symbols`, `query`, `references`, `rules check`, `metrics` or `status`) on a new checkout instead starts indexing and waits for it, printing progress to stderr; you never need to run `trellis index` first (owner ruling 2026-11-09, #842). Use Trellis to find symbols, follow calls and references, and check architecture rules. Start with `trellis_explore` on `target:"."`, `kind:"workspace"` to see what evidence each language has, find code with `trellis_search`, and open returned paths and lines with your own file reader.

For the exact text of the indexed snapshot, or for a client without a file reader, ask Explore for `aspects:["source"]` on a symbol or file.

**Upgrading from 0.2.** Of 0.2.4's 13 MCP tools only `trellis_show` is left, and it now takes a `target`. The others, such as `trellis_workspace_describe` and `trellis_incoming_calls`, are gone. Run `trellis install` again: it updates the Trellis block in `AGENTS.md`, which still names the old tools. An entry with `--tools`, an option that builds between 0.2.4 and 0.3 had, no longer starts; `trellis install` corrects that too.

**Telemetry (optional).** To see where time goes inside Trellis, it can export OpenTelemetry spans for each tool call and its daemon work to Glasshouse or any OTLP collector. It's off unless you set an endpoint; see [Telemetry](telemetry.md).

### Events in the prompt (clients without MCP Events)

Clients with MCP Events get Trellis's events pushed: evidence that became fresh, rules deviations that changed, and producers that need your attention. For a client without them, a prompt hook can add the same events to the agent's next prompt. `trellis events pending --session <id>` prints the events that session hasn't seen yet as short sentences, one per line, and then marks them delivered. With nothing new it prints nothing. Its first run for a session only registers it, so events from before then aren't reported. Sessions are kept in memory for an hour after their last poll. The command never starts the daemon and never starts a producer.

**Claude Code.** `trellis install --agents claude --hooks events` adds this hook for you. By hand, add a `UserPromptSubmit` hook to `.claude/settings.json` in your repository. `--hook-input` reads `session_id` from the hook's JSON input on stdin, and `|| true` makes sure a missing daemon never blocks your prompt:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis events pending --hook-input --workspace /absolute/path/to/repo 2>/dev/null || true",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
```

The agent then sees lines such as `Trellis: JavaScript semantic evidence is fresh at index revision 42 (it was possibly stale). trellis_explore {target:".",kind:"workspace",aspects:["declaration"]} has the details.` with your next prompt. `--format json` prints a JSON array of `{name, timestamp, message}` instead. Events arrive while Trellis has the checkout active, for example while the MCP server or the web app uses it.

## 5. Add semantic evidence

Out of the box, Trellis knows what your code *says*: which functions exist and which calls are written where. That's **syntax evidence**. It doesn't know which function a call really reaches.

For that, run a language's own indexer, called a *producer*, and import the result. That gives you **semantic evidence**: resolved call targets, better Sequence diagrams, and more accurate Architecture references. Producers are optional, and you add them per language.

**Semantic evidence (optional).** Everything above works without producers, on native evidence only. To see which producers your checkout would use and what each one needs, run this from inside the repository:

```sh
trellis producer doctor          # add --json for a machine-readable report
```

It is read-only and needs no daemon. For each producer that matches a language in the checkout it reports `ready`, `missing`, `wrongVersion` (with the version found and the pinned one), `unverifiable` (for example a version-manager shim or a hash mismatch) or `prerequisiteMissing` (for example no Node, no JDK, or no pinned Rust toolchain), and the exact pinned install command for each one that isn't ready. `ready` means `producer plan` will verify it. It always exits 0.

To run one pinned install command, ask for it explicitly:

```sh
trellis producer install scip-typescript   # prints the command, then asks; --yes skips the prompt
```

It runs exactly the command `doctor` printed and nothing else, then checks the producer again. It never installs a prerequisite: with no Node, `rustup`, `curl` or pinned Rust toolchain it refuses with `prerequisite_missing` and runs nothing. Without a terminal it refuses with `confirmation_required` unless you pass `--yes`. Trellis never installs a producer on its own: not the daemon, not `producer plan`, `run` or `pickup`, and not an automatic run.

### Install the producers

Trellis accepts only the exact versions below. It never installs them on its own; `trellis producer install <producer>` runs the pinned command only when you ask.

| Language | Producer | Version | Install |
| --- | --- | --- | --- |
| JavaScript, TypeScript | `scip-typescript` | 0.4.0 | `npm install -g @sourcegraph/scip-typescript@0.4.0` |
| Python | `pyrefly` | 1.6.0-dev.2 | `trellis producer install pyrefly` (downloads the release binary for your platform from GitHub, checks its SHA-256 and installs it at `~/.local/bin/pyrefly`) |
| Java | `scip-java` | 0.14.2 (it reports `0.0.0-SNAPSHOT`) | `trellis producer install scip-java` (downloads [upstream's release launcher](https://github.com/scip-code/scip-java/releases/tag/v0.14.2) `scip-java-v0.14.2`, checks its SHA-256 and installs it at `~/.local/bin/scip-java`) |
| Rust | `rust-analyzer` | 1.99.1 | `rustup toolchain install 1.99.1 --component rust-analyzer`, or with the toolchain already installed, `rustup component add rust-analyzer --toolchain 1.99.1` (what `producer install` runs) |

- `scip-typescript` needs Node. `pyrefly` is a single binary and needs nothing else; installing it needs `curl`, `tar` and `gzip`. Installing `scip-java` needs `curl`.
- `trellis producer install scip-java` and `trellis producer install pyrefly` install into `~/.local/bin`, creating it first if it doesn't exist. Make sure `~/.local/bin` is on your `PATH`; `producer doctor` tells you if it isn't.
- `scip-java` needs a JDK, 17 or newer: set `JAVA_HOME`, or put a JDK's `java` on your `PATH`. A trusted Gradle run whose root build file declares a toolchain (`JavaLanguageVersion.of(21)`) needs a JDK of that version there.
- Version-manager shims (mise, asdf, pyenv) are refused. Put the real install's `bin` folder on your `PATH`, or pass the real file with `--executable` to both `plan` and `run`.

Check what Trellis can see, from inside your repository:

```sh
trellis producer doctor
```

Each producer you need should show `ready`. Otherwise the reason says what's wrong, for example `wrongVersion (found 0.4.1, pinned 0.4.0)`. `trellis producer status` reports the same detection per trust profile, through the daemon.

### Run a producer

A run has two steps. `plan` shows exactly what would run and prints a hash, and it runs nothing. `run` repeats the plan and goes ahead only if the hash still matches.

```sh
cd /path/to/your/repo
PLAN=$(trellis producer plan --producer scip-typescript | jq -r .planSha256)
trellis producer run --producer scip-typescript --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

Success is `"state": "done"` and `"outcome": "imported"`. Use the same commands with `pyrefly` and `scip-java`.

Rust must use `--trust trusted`, in both commands:

```sh
PLAN=$(trellis producer plan --producer rust-analyzer --trust trusted | jq -r .planSha256)
trellis producer run --producer rust-analyzer --trust trusted --plan-sha256 "$PLAN" | jq '{state, outcome, errorCode}'
```

**Trust profiles:**

- `--trust restricted` is the default and runs none of your repository's code. Java build files, `lsif-java.json`, `pyproject.toml`, `pyrightconfig.json`, `pyrefly.toml`, `.pyrefly.toml` and `mypy.ini` are left out, and Java runs no build. That means calls into third-party dependencies may stay unresolved.
- `--trust trusted` lets the producer run your repository's build logic, which is not sandboxed. Trusted `pyrefly` runs nothing of yours, but reads the installed packages of the `python3` on your `PATH` (its virtual environment's `site-packages`), so calls into them resolve. Use it only on code you trust. `rust-analyzer` always needs it, because it can't turn off build scripts and proc macros. Trusted `scip-java` runs your Gradle or Maven build in your checkout itself, as running scip-java yourself would: through its `gradlew` or `mvnw` wrapper when that script is executable, else the `gradle` or `mvn` on your `PATH`. It runs the build tool's `clean` first (Gradle `clean`, Maven `clean verify`), so your existing build outputs are removed and rebuilt, and it writes `build/`, `target/` and `.gradle/` there as your build does. If you edit an indexed file while it runs, the run ends `stale_basis` and imports nothing; run it again. If your own Gradle build holds the project's locks, the run fails with `producer_failed: build_tool_busy`. Gradle and Maven keep their downloads in a Trellis-owned cache (`~/Library/Caches/Trellis/producers` on macOS, `~/.cache/trellis/producers` on Linux). Generated sources under `build/` or `target/` are left out of the import, and the run's `buildOutputOmitted` counts them.

Every other run happens in a private copy of the indexed files, and your checkout isn't touched. The defaults are a 30-minute limit and 8 GiB of memory; change them with `--timeout-secs` and `--memory-mib`, on both commands. `rust-analyzer` gets half of your machine's memory instead, from 8 to 16 GiB. For scip-typescript, 80% of the memory limit (at least 4 GiB) is Node's heap limit, so raise `--memory-mib` if a run's stderr ends with `JavaScript heap out of memory`.

If a run fails, `producer run` prints one line saying why, and `.failure` in its output (and in `producer status`'s `lastRun`) has the exit, the peak memory, and the last stderr and stdout lines (`stderrLines`, `stdoutLines`). A build tool such as Maven may report a failure on stdout only. A `node_heap_exhausted` reason means Node ran out of heap: raise `--memory-mib`. `.diagnostics.stderrTail` and `.diagnostics.stdoutTail` have more.

### Re-run after edits

Semantic evidence describes the code as it was when you imported it. A change to an indexed source file affects the evidence of the producers that cover its language: the changed file's evidence is [stale](#stale-and-possibly-stale), and every other file's evidence from those producers is [possibly stale](#stale-and-possibly-stale). Other languages' evidence stays fresh. A change to a manifest or project config makes every producer's evidence possibly stale. Trellis keeps the old results for unchanged files and labels them, but it doesn't re-run a producer by itself unless you turn on [automatic re-runs](#automatic-re-runs-optional). To refresh, repeat the commands above for each producer you use:

```sh
for P in scip-typescript pyrefly scip-java; do
  PLAN=$(trellis producer plan --producer $P | jq -r .planSha256)
  trellis producer run --producer $P --plan-sha256 "$PLAN" | jq -c '{producer, state, outcome}'
done
```

You always need a new plan. An old hash fails with `plan_changed`. If you edit a file during a run, it fails with `stale_basis`, and you run it again.

### Automatic re-runs (optional)

Trellis can re-run a producer for you after you edit, switch branches or pull. It is off by default. Turn it on per producer in `.trellis/producers.toml` at the checkout root:

```toml
[auto.rust-analyzer]
enabled = true
quietSecs = 60          # 1 to 3600: wait this long after the last change
minIntervalSecs = 120   # 60 to 86400: at least this long between automatic starts
batteryGate = true      # don't start on battery
loadGate = true         # don't start while the machine is busy
```

Only `enabled` is needed; the rest show their defaults. This starts the whole producer each time. To get fresh evidence much sooner, [add a resident server](#keep-evidence-fresh-with-a-resident-server). A value out of range isn't clamped: the file is rejected, and `producer status` shows `invalidConfig` with the reason.

**One manual run approves.** The file alone starts nothing. An automatic run needs an approval, and only a manual `producer run` that ends `imported` writes one. It records the trust profile, limits, executable and environment of that run. Automatic runs keep those limits: to change their memory limit, or to get a new default, run the producer by hand again. If you have changed the toolchain since, or the checkout was garbage-collected or replaced, `producer status` shows `needsApproval` with a reason, and you run the producer by hand again.

Trellis starts a run only when the checkout has been quiet for `quietSecs`, no indexing is pending, nothing else is running a producer and at least `minIntervalSecs` have passed since the last automatic start. If you change files while it runs, the run is cancelled and tried again after whichever is later: the next quiet period, or `minIntervalSecs` after the cancelled run started. A manual `producer run` takes priority over an automatic run that hasn't reached its import yet.

**The gates.** Before a start, Trellis skips the run while the machine is on battery or its 1-minute load is at or above its CPU count, and checks again about a minute later. An unknown reading doesn't hold a run back. A gate never stops a run that has begun. Turn one off with `batteryGate = false` or `loadGate = false`.

**What you see.** Each producer in `trellis producer status` has an `autoRun` object with `state` (`off`, `idle`, `scheduled`, `running`, `deferred`, `failed`, `needsApproval` or `invalidConfig`), a `reason` and the times `dueSince` and `nextEarliestStart`. While a run is scheduled or running, evidence that would say **needs re-import** says **catching up** instead. After a failure it keeps **needs re-import** with the reason `automatic re-run failed: <code>`, and Trellis doesn't try again until the checkout changes or `minIntervalSecs` has passed, whichever is later. Storage contention, such as `rebuild_in_progress` while the index is being rebuilt, isn't a failure: the re-run stays `scheduled` and is tried again once the rebuild publishes, or, if the producer had already started, once `minIntervalSecs` has passed too.

**Settings.** An automatic run doesn't use your manual overrides, such as `--cargo-features`. It reads settings from your project's files, as a plain `plan` does. If you rely on an override, automatic runs can differ from yours. See [known limitations](known-limitations.md#automatic-re-runs).

#### Keep evidence fresh with a resident server

With `resident = true`, Trellis keeps the producer running between automatic runs. After an edit it then imports only what changed:

```toml
[auto.rust-analyzer]
enabled = true
resident = true
```

- **It works for all four producers:** `rust-analyzer`, `pyrefly`, `scip-typescript` and `scip-java`. Rust and Python need their [driver beside `trellis`](#1-install). `trellis producer doctor --json` lists each one as `rust-analyzer resident driver` or `pyrefly resident driver`, with `present`. Without `--json`, `doctor` shows only what is missing. A root `tsconfig.json` with `references` always uses the normal command.
- **Java** needs a Gradle build and a manual run with `--trust trusted`. Other Java runs use the normal command. The server keeps a Gradle daemon of its own, beside any that your own builds use. On a large project it held 4.5 to 5.8 GiB, and over 10 GiB after full recompiles. See [Java provisioning](semantic-evidence/producer-provisioning.md#scip-java-jdk-and-build-tool) for its memory limit and for tasks you may want to leave out.
- **It starts sooner.** The defaults become `quietSecs = 2` and `minIntervalSecs = 5` (5 is also the lowest allowed value).
- **It holds memory while it waits.** The server stops after `residentIdleSecs` without use (600 by default, 60 to 86400). A run that can't use the server falls back to the normal command, and `producer status` records why.

**After a manual run.** A manual `producer run` never uses rust-analyzer's resident driver, which finds the calls that macros write. With `resident = true` for `rust-analyzer` and its driver installed (`present` in `producer doctor --json`), Trellis follows each manual run with one automatic run, without an edit, and Rust says **catching up** until it ends. If that run fails, `producer status` shows `failed` with the reason, and the evidence from your manual run stays current. A manual run with other settings, such as `--cargo-features`, isn't followed by one.

### Project settings

`plan` reads each producer's settings from your project's own files, so you don't write producer config. Its `settings` list shows each setting, where it came from, and the hashes of those files. The settings are part of `planSha256`.

- **Rust:** the Cargo features that your workspace's binaries, tests, benches and examples list in `required-features`, such as a `test-support` feature, so the code behind them is analyzed. Nothing else is turned on, never all features. The plan also lists the workspace members it read.
- **TypeScript and JavaScript:** the root `tsconfig.json`, else the root `jsconfig.json`, else a config Trellis generates. The plan also lists the projects the root `tsconfig.json` reaches through `references`, such as Angular's `tsconfig.app.json` and `tsconfig.spec.json`. A project that lists only entry files, such as `files: ["src/main.ts"]`, is widened to every source under its directory, because scip-typescript indexes only the files a config names. If a run still covers under a quarter of your TypeScript and JavaScript files, `producer status` and `producer doctor` warn and name the config used.
- **Python, trusted:** the project name and version from `pyproject.toml` (`[project]`, else `[tool.poetry]`), else from `setup.cfg` `[metadata]`. The restricted profile reads neither file, so it uses `trellis-workspace` and `0`.
- **Java, trusted:** Maven if the root has `pom.xml`, Gradle if it has `build.gradle`, `build.gradle.kts`, `settings.gradle` or `gradlew`, and scip-java's own SCIP build tool if it has `lsif-java.json`. Having two is refused; pick one with `--java-build-tool`.

To use other values, pass them to both `plan` and `run`. They replace what the plan read:

```sh
trellis producer plan --producer rust-analyzer --trust trusted --cargo-features test-support,extra
trellis producer plan --producer scip-typescript --ts-project generated
trellis producer plan --producer pyrefly --python-project-name myapp --python-project-version 1.0
trellis producer plan --producer scip-java --trust trusted --java-build-tool gradle
```

`--cargo-features ''` turns on no extra features. `--ts-project` takes `tsconfig.json`, `jsconfig.json` or `generated`. `--java-build-tool` takes `maven`, `gradle` or `scip`, in the trusted profile only. If your project config can't be parsed, or contradicts itself, `plan` fails with `producer_config_unresolved` and names the file. It never falls back to defaults.

### Upgrading Trellis

An upgrade can rebuild the native index when its schema or extractor changes. Trellis keeps the last successfully imported `producer run` input directory for each producer, in its original private location. After a rebuild it tries that batch again through normal validation, joining and publication. This does not run the producer.

If the inputs are missing or no longer match, status, the web app and MCP show **semantic evidence needs re-import**, with a per-language reason. Run the producer again using the commands above, or refresh your configured pickup artifact. A queued import does not clear the warning; successful validated publication does. A retained batch alone never means evidence is fresh.

The first upgrade onto this retention behavior also needs re-import for languages a producer covered (a successful `producer run` or a configured pickup): older versions deleted successful run inputs. A language that never had a producer is reported as not configured. Trellis does not migrate old index layouts to recover them. Retained inputs are disposable and GC may remove them; keep any artifact you need to archive outside Trellis. Configured pickup keeps its existing artifact-watch behavior.

## 6. Architecture rules

Rules live in one reviewed file, `.trellis/rules.toml`, in your repository. Trellis never writes it unless you confirm a change in the web app. A small example:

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

- **Layers** select files with `paths`. A lower `order` is higher in the stack.
- References going **down** the stack are fine. References going **up** are deviations.
- Two layers with the same `order` are peers, and references between them are deviations.
- A `shared = true` layer can be used by anyone, but references out of it into ordered layers are deviations.
- Files in no layer stay visible and count as `unknown`, not as passing.

`display` sets how the Architecture tab draws a layer:

- `"expanded"` starts open.
- `"collapsed"` starts as a summary. This is the default.
- `"hidden"` leaves the layer out of the drawing and lists it in a note below, where you can show it. Use it for scripts, build helpers and fixtures. Hidden layers are also left out of the **Most complex methods** list. `display` only affects the web app: rule checks still cover the layer.

Check the rules from the command line. This prints a JSON report, with a summary under `.payload.counts` and each finding under `.payload.instances`:

```sh
trellis rules check
```

If there are deviations, the command prints `Error: architecture deviations` and exits with `1`. It also exits with `1` if the check can't run, for example with no rules file. To fail a script or CI step, don't pipe the command: a pipeline normally returns the exit status of its last command, so `trellis rules check | jq ...` passes even with deviations. Save the report first instead:

```sh
trellis rules check > rules-report.json
```

Use `--path 'src/**'` to check only some source files.

### Grade each turn

A hook can check every agent turn against the rules, so an agent hears about a deviation in the turn that added it, before it says it's done. `trellis hook grade` runs from two hooks. When you submit a prompt it records where the turn started, and prints nothing. When the agent stops, it compares the checkout then with the turn's start and reports only what the turn changed: each new deviation with its file pair, layers, rule and the reference, and each fixed one. When the turn changed no deviation, it prints nothing.

- **New deviations** go to the agent, once per distinct result in a turn, so it can fix them. Add `--fail-on new` to block the stop until it does; the hook still lets the turn end once the same result has been reported.
- **Only fixed deviations**, and anything that kept the turn from being checked (no daemon, the index still catching up, the rules still being computed, an invalid rules file), are shown to you only, as one line. The hook never fails a turn and never starts the daemon.
- **What counts** is the working tree, committed or not. The hook can't tell who made an edit, so an edit you make in your editor during the turn counts toward it.
- **Long turns.** When a turn starts, the daemon keeps the turn's starting rules result in memory, so a turn of any length is graded, up to the hour a turn baseline lasts unused. It keeps at most four such results at once; a turn past that keeps only its starting revision, which Trellis keeps for about 15 minutes after the turn's first edit, and a longer turn then ends "turn start no longer retained".

The hook reads the checkout from the hook input's `cwd`, so it follows an agent into a worktree; `--workspace` is used only when the input has none. Its stop hook waits at most `--wait-secs` (30 by default, at most 120) for the result.

**Install them.** `trellis install --agents claude,codex --hooks grade` adds both hooks for Claude Code and Codex (a bare `--hooks` adds the events hook too), and `--fail-on new` makes them blocking. It previews the change and asks first; `trellis uninstall` removes them and `trellis doctor` checks them. See [Set up coding agents](agent-install.md#hooks).

**Subagents (Claude Code).** The same command also runs from Claude Code's `SubagentStart` and `SubagentStop` hooks, which `trellis install` adds too. Each subagent's turn runs from its start to its stop, keyed by its `agent_id`, and its report goes to the subagent, which can fix what it added. Subagents working in the same checkout can't be told apart: each one's report covers every edit made in that checkout while it ran, and the main agent's `Stop` covers them all again. Claude Code says a subagent starts in the main conversation's working directory, and doesn't say that a subagent with `isolation: worktree` reports its worktree to hooks, so such a subagent may be graded in the main checkout rather than its own worktree, or get "no turn baseline".

**Claude Code by hand.** Add the hooks to `.claude/settings.json` in your repository. Keep the `# trellis:grade` marker at the end of each command: it is how `trellis install`, `uninstall` and `doctor` find them.

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ],
    "SubagentStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "SubagentStop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client claude --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ]
  }
}
```

The agent then sees, after a turn that crossed a layer boundary:

```text
Trellis: this turn added 1 architecture deviation (rules at index revision 1012, turn start 1007).
- new: `src/domain/order.rs` (layer `domain`) -> `src/ui/view.rs` (layer `ui`), rule `$layers`, at `src/domain/order.rs:12` `crate::ui::view::render`
Fix the reference, or ask for a reviewed exception in .trellis/rules.toml. Trellis's MCP tools explain a row.
```

**Codex by hand.** Add the same two hooks to `.codex/hooks.json` with `--client codex`, and trust them in Codex's `/hooks`. Codex has no way to give a stop hook's report to the agent without continuing the turn, so a new deviation always continues the turn with the report as its prompt, once per distinct result:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client codex --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 10
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/absolute/path/to/trellis hook grade --client codex --workspace /absolute/path/to/repo 2>/dev/null || true # trellis:grade",
            "timeout": 45
          }
        ]
      }
    ]
  }
}
```

Keep each hook's `timeout` above the hook's own bound: 2 seconds for the prompt and subagent-start hooks, and `--wait-secs` for the stop hooks, plus some margin. `trellis install` writes 10 and 45 seconds.

Agents read the rules with `trellis_explore`'s `rules` aspect, and the `trellis_propose_rules` MCP prompt drafts apps and layers for you to review. See the [rules reference](rules.md) for exceptions and external package rules.

## 7. Read the results

### Syntax or semantic

Every answer says which kind of evidence it's built on.

- **Syntax:** measured from your source text. A call is real source text, but its target is unverified.
- **Semantic:** a call target resolved by a producer, for a version of the code that matches.

**In the web app,** the Sequence header says `Semantic bindings · rust-analyzer`, or `Syntax only` and why. Calls without a verified target are labelled, for example `measured syntax; target unverified`.

**With MCP,** each call has an `evidenceTier` of `syntax` or `semantic`. Symbol search results are always `syntax`, even in a language with imported evidence.

**At the command line:**

```sh
trellis status | jq '.semanticLanguages[] | {language, semanticState, semanticProducerId, coverage: .coverage.summary}'
```

### Partial

`partial` means Trellis knows something is missing, not that something is wrong. The results you got are valid, but they may not be all of them, so don't read a missing call or reference as proof that there is none.

- **MCP answers** about calls and references say it for that answer, in `completeness.status`. For calls, a file with a gap that can't matter to your question doesn't make the answer partial. For references it still does ([#1789](https://github.com/SquashMerge/trellis/issues/1789)).
  - `complete`: every site that Trellis can see by name is accounted for. `completeness.limits` names what it can't see that way, such as aliases, function values, re-exports and dynamic dispatch. A function that is only passed as a callback can be `complete` with 0 callers. See [what `complete` leaves out](known-limitations.md#what-complete-leaves-out).
  - `textual` (callers only): Trellis can't prove the list is complete, but a text search of the code it couldn't measure doesn't find the name either, apart from the places listed in `gapCandidates`. That search can't see names that a macro puts together, or files that a build generates and Rust includes from `OUT_DIR`; `unverifiedIncludes` counts the files with such an include.
  - `partial`: something may be missing, or the answer was cut off. `completeness` and `warnings` say what.
- **`trellis status`** counts each language's files as complete, partial or failed under `coverage`. `coverage.summary` gives the common reasons, failed first, such as `partial: 1 · native macro/attribute gaps only` or `failed: 2 · not in producer output; partial: 1 · native macro/attribute gaps only`.
- **`failed` under `coverage`** means the imported evidence doesn't cover a file. Usually the file wasn't compiled, as with Rust behind a feature that no target requires (see [Project settings](#project-settings)), or it changed after the import.

The most common cause is Rust macros. A macro Trellis can't see into is shown as a boundary, and the file counts as partial under `coverage`. See [known limitations](known-limitations.md#rust-macros).

### Stale and possibly stale

Imported evidence describes an earlier version of your code as soon as you edit an indexed source file or project config. Until you [re-import](#re-run-after-edits), it has one of two states:

- **Stale:** this file changed since the import, so its evidence no longer applies. The file counts as `failed` under `coverage`, and its calls go back to syntax.
- **Possibly stale:** this file didn't change, but something around it did: another file in a language the same producer covers, or a manifest or project config. Its evidence may still be right, but Trellis can't prove it, so it stops drawing conclusions from it. A change confined to files in other languages leaves the evidence fresh.

Where you'll see this:

- **Web app:** Sequence falls back to `Syntax only · Semantic evidence for <file> is stale…` in both cases. The green **Fresh** label in the top bar is about the syntax index only. It doesn't mean imported evidence is current.
- **MCP, for a call in a changed file:** `evidenceTier` is `syntax`, with `boundaryReason: "missingEvidence"`. If an answer does return old evidence for a changed file, it's marked `freshness: "stale"`.
- **MCP, for a call in an unchanged file:** the call keeps its old target, marked `freshness: "possiblyStale"`, and isn't followed any further.
- **MCP, for a language:** `semantic.freshness` is the worst state among the files it still covers, usually `possiblyStale`, with `available: false`.
- **`trellis status`:** `semanticState` shows `stale` in both cases.

`fresh` comes back when you've re-imported.

## Dogfood an installed candidate

For a release candidate or a real-repository MCP check, follow the
[installed-binary smoke steps](releases.md#installed-binary-mcp-dogfood). The runner
uses your installed binary and chosen checkout, checks every live catalog tool,
and reports errors and missing capabilities without printing tokens. It needs
this project's tooling checkout and Node dependencies; it is not bundled in the
release archive.

## Next

- [Known limitations](known-limitations.md)
- [Rules reference](rules.md)
- [Release builds](releases.md)
- [Telemetry: exporting spans to an OTLP collector](telemetry.md)
- [Optional local semantic search](../README.md#local-semantic-search)
