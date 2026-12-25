# Daemon, web server, and storage operations

Trellis runs one background daemon per OS user (`trellis daemon`). That daemon is the sole writer for every checkout's index and request queue, watches active checkouts, and runs semantic producers. It serves the web app on a loopback address, and CLI and `trellis mcp` clients over a private Unix socket.

## Daemon lifecycle

- **Auto-start:** `trellis serve`, `trellis mcp`, and daemon-backed CLI commands start the daemon automatically if it is not running.
- **Idle exit:** the daemon exits 30 minutes after its last client and `trellis serve` are gone. It stops watching a checkout 15 minutes after that checkout's last client is gone. A browser counts as a client until 15 minutes after its last request. Work in progress delays both.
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
| `--token-file PATH` | Required | Must be outside the selected checkout, in an existing directory. If the file doesn't exist, `serve` creates it with a random token and mode `600`. If it exists, `serve` reuses it, but only if you own it and its mode is `600`; otherwise it stops with `insecure token file` |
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

Start `trellis serve` with an explicit private `--token-file` outside the selected checkout and inside an existing private parent directory (in-checkout paths such as the historical `.trellis/native-smoke/daemon.token` are refused, and old tokens or state are never migrated automatically).

Open the printed URL (default `http://127.0.0.1:8877/`), paste the token (`cat "$HOME/.trellis-private/token"`), or choose **Load token file instead** if pasting does not work, then select **Connect**.

- **Load token file instead:** reads the selected token file locally in the browser and fills only the password field; it does not connect automatically.
- **Remember token on this browser:** optional and off by default. Only a successful connection saves the token in this browser's `localStorage` for the exact origin (`scheme`, `host`, and `port`; `localhost` and `127.0.0.1` store separately). On reload, the token is pre-filled so you can select **Connect** without copying it again. Remembering never runs indexing or makes provider calls.
- **Security boundary:** this is browser `localStorage`, not an OS keychain. Other scripts on the same origin can read it; use it only in a trusted browser profile.
- **Clearing the saved token:**
  - Selecting **Disconnect** (under **⋯**) or unchecking **Remember token on this browser** removes the stored value. If browser storage access is blocked, the UI reports that site data must be cleared manually.
  - An authentication rejection forgets the stored token. Ordinary network failures, a daemon stall, and typed single-path refusals (`source_forbidden`, `symlink_forbidden`, `directory_forbidden`) do **not** clear it (#906).

## Storage locations and garbage collection

Trellis keeps all derived indexes, caches, sockets, and producer state in fixed per-user cache and data directories **outside every repository** (`--state-dir` is removed).

- Each checkout (and each Git worktree) gets its own disposable index keyed by checkout path.
- The only topology write inside a repository is the shared Git workspace UUID inside the Git directory.
- Saved views, notes, and Jev/ACP providers are retired; any legacy files remain in place and are ignored, never migrated or deleted.
- Indexing never writes source files, runs package scripts, or installs dependencies.

See [Local topology T02](local-topology.md#t02--locations-and-store-responsibilities) for exact per-OS paths and store lifetimes.

### Inspecting and cleaning derived indexes (`trellis gc`)

An index is eligible if its checkout is missing or was replaced, if it hasn't been opened for 30 days, or if it has an older schema. The daemon automatically collects eligible indexes at most once per hour under the guarded rules of [Local topology T06](local-topology.md#t06--rebuild-and-cleanup): it verifies schema, root identity, age, and an exclusive use lock, and skips anything live, busy, hot-journalled, unknown, or unreadable. Durable state is never touched.

To see the derived indexes and the vector cache without deleting anything:

```sh
trellis gc --report
```

To run one guarded pass now and print what was collected and skipped, and why (it runs through the current checkout, or the one in `--workspace`):

```sh
trellis gc --run
```

Deleting a whole derived index invalidates pins for that generation ([Decision 0006](semantic-evidence/decisions/0006-revision-retention-and-index-gc.md)); retained revisions (15-minute supersession grace) are protected only within a live index.

## Daemon memory tuning

Two optional daemon-wide memory settings live in `~/.config/trellis/config.toml` under `[daemon]`. Both are off by default and take effect on the next daemon start:

- `malloc_space_efficient = true` (macOS): returns freed pages to the OS promptly, which cut idle memory by half to three quarters in our measurements. In return, a first index took 12–25% longer, MCP reads 14–16%, and Architecture builds 7–8%.
- `compress_kept_documents = true`: deflates kept Architecture documents between builds to cut idle memory on large checkouts. Use it together with `malloc_space_efficient`; on the default allocator, idle memory may not fall. It costs about 0.1–0.6 s per edit.

See [Local semantic-search model and vector cache](semantic-search-local-cache.md#daemon-allocator-mode-macos) for full settings and measurements.
