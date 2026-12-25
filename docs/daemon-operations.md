# Daemon, web server, and storage operations

Trellis runs one background daemon per OS user (`trellis daemon`). That daemon is the sole writer for every checkout's index and request queue, watches active checkouts, runs semantic producers, and serves the browser web app and `trellis mcp` clients over a private Unix socket.

## Daemon lifecycle

- **Auto-start:** `trellis serve`, `trellis mcp`, and daemon-backed CLI commands start the daemon automatically if it is not running.
- **Idle exit:** when no clients, `serve` registrations, or active jobs remain, an active checkout releases after 15 minutes (`CHECKOUT_RELEASE_DELAY`), a browser listener after 15 minutes (`BROWSER_IDLE_DELAY`), and the daemon exits after 30 minutes (`DAEMON_IDLE_DELAY`).
- **Stopping the daemon:** Ctrl-C stops only `trellis serve`, leaving the daemon and web app running. To stop the daemon across all checkouts (for example, before changing `--bind` or `--token-file`, or after installing a search model or changing `~/.config/trellis/config.toml`), run:

```sh
trellis daemon stop
```

`trellis daemon stop` waits for accepted indexing or import work to finish and for the old daemon to release its socket and election lock. It can take longer than a minute and has no completion read timeout. If no daemon is running, it succeeds without starting one.

## Running `trellis serve`

`trellis serve` registers the web app listener with the daemon and prints the URL, cache path, and token file path:

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
trellis serve --workspace /absolute/path/to/repo --token-file "$HOME/.trellis-private/token"
```

Key options and defaults:

| Option | Default | Rules |
| --- | --- | --- |
| `--workspace PATH` | Nearest Git checkout from cwd | Selects the indexed checkout (and default browser root) |
| `--bind ADDR` | `127.0.0.1:8877` | Loopback only; port `0` picks an available port; non-loopback is refused |
| `--token-file PATH` | Required | Must be outside the selected checkout, have an existing parent directory, and have Unix mode `600` (if absent, `serve` creates it with mode `600` and a random token; otherwise it refuses with `insecure token file`) |
| `--max-file-bytes N` | `2097152` (2 MiB) | Range `1`–`16777216`; larger files are skipped with a diagnostic |

- **Conflicts:** starting `serve` with a different `--bind` or `--token-file` while the daemon already has an active listener fails with `serve bind conflicts with running listener` or `serve token file conflicts with running listener`. Run `trellis daemon stop` first.
- **More checkouts:** one daemon serves all checkouts. Run `trellis index` in another checkout and it appears in the web app's checkout menu.
- **Exit behavior:** `serve` logs `SIGTERM` or `SIGINT` and exits `0` when explicitly stopped. If its daemon control connection closes independently (even after a normal daemon stop), it logs `daemon_unavailable` and exits nonzero, because EOF cannot reveal the daemon's exit status.

### Keep a live `serve` detached

Do not leave a long-running `trellis serve` owned by an agent tool shell. Use both `nohup` (ignore hangup) and a new session (detach from the process group), with stdin/stdout/stderr redirected, an installed binary, and absolute paths (not `cargo run`).

**Linux** (`setsid` from `util-linux`):

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
nohup setsid /absolute/path/to/trellis serve \
  --workspace /absolute/path/to/checkout \
  --token-file "$HOME/.trellis-private/token" \
  </dev/null >"$HOME/.trellis-private/serve.log" 2>&1 &
```

**macOS** (does not ship `setsid`; create the session with Python 3 before `exec`):

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
nohup python3 -c 'import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])' \
  /absolute/path/to/trellis serve \
  --workspace /absolute/path/to/checkout \
  --token-file "$HOME/.trellis-private/token" \
  </dev/null >"$HOME/.trellis-private/serve.log" 2>&1 &
```

Check `serve.log` for the readiness banner. `nohup` alone does not create a new session, and `&` alone does not detach it. Detachment does not stop a tool that explicitly kills all of its descendants; use a persistent terminal or user service manager in that environment.

## Browser token storage

Open the printed URL (default `http://127.0.0.1:8877/`), paste the token (`cat "$HOME/.trellis-private/token"`) or select **Load token file instead**, then select **Connect**.

- **Remember token on this browser** is optional and off by default. When checked, a successful connection saves the token in `localStorage` for that exact origin (`localhost` and `127.0.0.1` store separately). This is browser storage, not an OS keychain; use it only in a trusted browser profile.
- **Disconnect** (under the **⋯** menu) and unchecking **Remember** both remove the stored token. An authentication rejection also clears it; network errors, daemon stalls, and single-path refusals (`source_forbidden`, `symlink_forbidden`, `directory_forbidden`) do not.

See [browser-token.md](browser-token.md) for the full browser-token validation note.

## Storage locations and garbage collection

Trellis keeps all derived indexes, caches, sockets, and producer state in fixed per-user cache and data directories **outside every repository** (`--state-dir` is removed).

- Each checkout (and each Git worktree) gets its own disposable index keyed by checkout path.
- The only topology write inside a repository is the shared Git workspace UUID inside the Git directory.
- Saved views, notes, and Jev/ACP providers are retired; any legacy files remain in place and are ignored, never migrated or deleted.
- Indexing never writes source files, runs package scripts, or installs dependencies.

See [Local topology T02](local-topology.md#t02--locations-and-store-responsibilities) for exact per-OS paths and store lifetimes.

### Inspecting and cleaning derived indexes (`trellis gc`)

The daemon automatically collects eligible derived indexes at most once per hour under the guarded rules of [Local topology T06](local-topology.md#t06--rebuild-and-cleanup): it verifies schema, root identity, age, and an exclusive use lock, and skips anything live, busy, hot-journalled, unknown, or unreadable. Durable state is never touched.

```sh
trellis gc --report   # read-only inventory of derived-index candidates and vector cache; deletes nothing
trellis gc --run      # run one guarded GC pass now and print what was collected and skipped, and why
```

Deleting a whole derived index invalidates pins for that generation ([Decision 0006](semantic-evidence/decisions/0006-revision-retention-and-index-gc.md)); retained revisions (15-minute supersession grace) are protected only within a live index.

## Daemon memory tuning

Optional daemon-wide memory settings live in `~/.config/trellis/config.toml` under `[daemon]` and take effect on the next daemon start:

- `malloc_space_efficient = true` (macOS): returns freed pages to the OS promptly, reducing idle footprint by half to three quarters at a ~10–25% indexing/read speed trade-off.
- `compress_kept_documents = true`: deflates kept Architecture documents between builds to cut idle memory on large checkouts.

See [Local semantic-search model and vector cache](semantic-search-local-cache.md#daemon-allocator-mode-macos) for full settings and measurements.
