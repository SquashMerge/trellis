# Trellis for Herdr

A [Herdr app](https://herdr.dev) mod that displays Trellis beside coding agents in three tabs matching the web app:

- **Architecture:** Authored layer bands, Color by and Aggregation selectors, per-app switcher and columns, HTTP interface cards and cross-app arrows, deviation counts, heat legend, inspector, and native layer rows.
- **Sequence:** Static call sequence for a method with native step rows; clicking a proven call re-centers on that callee.
- **Deviations:** Deviations tree with edge chips. Clicking the review chip, an app deviation count, or a deviating arrow opens it filtered; clicking a row opens its caller in Sequence (or shows its location when none exists—this pane has no source viewer).

All three views follow the focused agent or the file selected in `trellis-files`, talking to the Trellis daemon on the shown space's machine. For internals and next steps, see [DESIGN-NOTES.md](DESIGN-NOTES.md).

## Requirements

- Herdr app with mods under `~/.config/herdr-app/mods/` (or `$HERDR_APP_HOME/mods/`).
- Node `24` and `npm` on the build machine only.
- **Local spaces:** A Trellis daemon serving loopback (`http://127.0.0.1:8877`) with its token at `~/.config/trellis/serve.token`:

  ```sh
  trellis serve --token-file ~/.config/trellis/serve.token
  ```

- **Remote Herdr machines (for example a Mac mini viewed from a laptop):** `trellis` with `trellis api` on that machine's `PATH`. The mod invokes `trellis api` over Herdr `exec`, so `trellis serve` and a token file are not needed there. If an older daemon returns `daemon_outdated`, run `trellis daemon stop` and restart it.

## Install on the machine that builds

Install `esbuild` (`0.28.2`, pinned in `package-lock.json`), bundle `dist/main.js`, install `mods/trellis` (with `setup-viewer.sh`) and `layouts/trellis.json`, and validate the mod:

```sh
cd herdr-mod
npm ci
node build.mjs --install
herdr-app check ~/.config/herdr-app/mods/trellis
```

`node build.mjs --install` installs `layout/trellis.json` (a clone of Herdr's `main` layout placing `trellis-files` in the Files slot beside the Trellis pane) and backs up any differing existing `layouts/trellis.json` as `trellis.json.bak`.

### Install the companion `trellis-files` panel

Herdr's shipped `files` mod is read-only, so clone it and apply `trellis-files/publish-selection.patch`:

```sh
herdr-app do mod.clone '{"name":"files","as":"trellis-files"}'
patch -d ~/.config/herdr-app/mods/trellis-files -p1 < trellis-files/publish-selection.patch
herdr-app check ~/.config/herdr-app/mods/trellis-files
```

The patch publishes one shared value (`trellis.selectedFile` = `{root, path, on}` when a file is shown, or `null`). Open it directly with `herdr-app do pane.split '{"direction":"right","mod":"trellis-files"}'` or switch to the `trellis` layout with `herdr-app do layout.switch '{"name":"trellis"}'`. When the Trellis pane starts in a layout whose Files slot is `trellis-files`, `src/panels.js` adds `"files"` to `"workspace.panels"` so the tab bar button appears (see [DESIGN-NOTES.md](DESIGN-NOTES.md#reaching-trellis-files)).

## Install on a laptop that views this Mac mini

Herdr runs mods on the viewing laptop, so copy the built mods and layout from the build machine (`MINI` = the SSH host name shown under Machines in Herdr):

```sh
ssh MINI 'cat ~/.config/herdr-app/mods/trellis/setup-viewer.sh' | sh -s MINI
```

`setup-viewer.sh` (POSIX `sh`, safe to rerun; needs no Node, npm, or repo on the laptop):

1. Streams `mods/trellis`, `mods/trellis-files`, and `layouts/trellis.json` in one `tar` over SSH (excluding `.render`, `*.d.ts`, `jsconfig.json`).
2. Installs into `~/.config/herdr-app` (`$HERDR_APP_HOME`), preserving any differing `layouts/trellis.json` as `trellis.json.bak`.
3. Runs `herdr-app check` on both mods if `herdr-app` is on `PATH`.
4. Switches to the `trellis` layout and opens the Files side panel.

It writes nothing else, and copies no token: the mod reads the mini's daemon through `trellis api` there. It stops with a message when SSH fails or the mini lacks a piece.

To update the laptop later, run `node build.mjs --install` on the build machine and rerun the same one-line SSH command.

## Open the pane and configure props

```sh
herdr-app do pane.split '{"direction":"right","mod":"trellis"}'
```

Optional `props` (example: `{"direction":"right","mod":"trellis","props":{"url":"http://127.0.0.1:9000"}}`):

| Prop | Default | Meaning |
| --- | --- | --- |
| `url` | `http://127.0.0.1:8877` | Daemon URL (local `fetch` transport only); only loopback (`127.0.0.1`, `localhost`, `[::1]`) is accepted. |
| `tokenFile` | `~/.config/trellis/serve.token` | Serve bearer token file (local `fetch` transport only). |
| `checkout` | none | 64-hex `rootKey` to open at startup when nothing is focused or selected yet (checked before last-used `localStorage`). |
| `machine` | shown space's machine | Herdr machine whose daemon to query; `""` forces this computer. |
| `transport` | `fetch` locally, `exec` remotely | `"exec"` uses `trellis api --gzip` locally too (no token; `25 s` CLI socket timeout, `30 s` `exec` backstop). |

### Checkout selection rules

The pane follows the focused agent without a dropdown; a **Following / Pinned** toggle in the header pauses or resumes follow:

- **Focus an agent or terminal:** switches to the deepest daemon-listed checkout containing `focused().cwd`.
- **Focus a mod pane (Trellis or Files):** keeps the last agent/terminal checkout.
- **Select a file in `trellis-files`:** switches to that file's checkout (even while **Pinned**, since it is an explicit choice); otherwise whichever happened last wins.
- **Unlisted folder:** displays a note naming the folder and never guesses a nearby checkout.
- **Startup (nothing focused or selected):** opens `props.checkout`, or else the checkout stored in `localStorage`, if the daemon still lists it.

Only checkouts targeted by an agent, `trellis-files`, or that startup choice are queried (reading status triggers indexing if needed).

## Update

- **Build machine:** pull the repo and rerun `node build.mjs --install` (saving `main.js` hot-reloads open panes).
- **Viewing laptop:** rerun the SSH command under [Install on a laptop that views this Mac mini](#install-on-a-laptop-that-views-this-mac-mini).
- **`trellis-files`:** Herdr does not update cloned mods; after a Herdr update changes `files`, remove `~/.config/herdr-app/mods/trellis-files`, re-clone, and reapply the patch (or re-make the three-line change in `show()`).

## Verify and test

Run the unit and integration tests from the repository root (no Herdr install needed; also run by `./tools/verify --lane checks`):

```sh
node --import ./herdr-mod/test/register.mjs --test \
  herdr-mod/test/mod.test.mjs herdr-mod/test/view.test.mjs \
  herdr-mod/test/parity.test.mjs herdr-mod/test/setup.test.mjs
```

- **In Herdr:** run `herdr-app check ~/.config/herdr-app/mods/trellis`, `herdr-app status`, and inspect visually with `herdr-app shot <file>`.
- **Live-daemon Node harness:** `node test/harness.mjs --url <daemon> --token-file <file> [--cwd <dir>] [--select <path>] [--click layer-<name>] [--press E|L] [--transport exec] [--width 900]` runs `src/main.js` against a live daemon and prints the rendered text and drawing (checks data flow, not pixels).
- `npm ci` / `node build.mjs` are outside `./tools/verify` because `npm ci` downloads `esbuild`.

## Module layout

- `src/main.js` — pane lifecycle, header, status, and error views; installs methods from `src/checkout.js`, `src/agent-show.js` (`trellis_show`), `src/architecture-view.js`, `src/deviations.js`, and `src/sequence-view.js`, sharing bounds and helpers in `src/common.js`.
- `src/client.js` — daemon HTTP/`trellis api` client wrapping `web/index-pin.js` and `web/dto-core.js`.
- `src/diagram.js` & `src/architecture-ui.js` — Architecture rendering (bundling `web/architecture-pele.js`, `web/architecture-routing.js`, `web/pele-svg.js`, `web/metric-heat.js`, `web/architecture-display.js`, `web/architecture-apps.js`, `web/deviations-model.js`, vendored Pele, color tokens from `web/style.css`, and `#architecture-color`/`#architecture-aggregate` choices from `web/index.html`).
- `src/sequence.js` & `src/dom.js` — Sequence rendering (bundling `web/sequence-pele.js`, `web/sequence-model.js`, `web/source-witness.js`, `web/pele-svg.js`) over a minimal SVG DOM.
- `src/panels.js`, `layout/trellis.json`, `trellis-files/publish-selection.patch`, `setup-viewer.sh` — Herdr layout, Files panel integration, and viewer install script.
