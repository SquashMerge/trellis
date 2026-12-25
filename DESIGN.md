# Trellis interface direction

Visual tokens, typography, layout frame, and diagram simplification rules for the Trellis browser app (`web/style.css`, `web/index.html`). Approved from a user-provided UI reference, which is a visual model only and does not imply unimplemented compiler, agent, terminal, or class-relationship features.

## Visual tokens

The SquashMerge dark brand defines all colors and typography in `web/style.css` without adopting oversized layout scales.

### Color palette

| Role | Token | Hex | Usage |
| --- | --- | --- | --- |
| Surface (page) | `--sm-ink` | `#0B0C10` | Page background, text on warm/selection fills |
| Surface (panel) | `--sm-surface` | `#14151D` | Panels and cards |
| Surface (raised) | `--sm-raised` | `#1D1E2A` | Hover states, selected source-line background |
| Line (divider) | `--sm-line` | `#343644` | Decorative dividers, heat band 0 |
| Line (control) | `--sm-control` | `#777A8E` | Meaningful control boundaries (never use for text) |
| Text (primary) | `--sm-white` | `#F7F7FB` | Primary text |
| Text (secondary) | `--sm-muted` | `#B8BAC8` | Secondary labels and metadata |
| Warm (gold) | `--sm-gold` | `#FFC20A` | Caution status, changed diff (`~`), heat band 1 |
| Warm (amber) | `--sm-amber` | `#FFAA10` | Primary action fill (with ink text), heat band 2 |
| Warm (orange) | `--sm-orange` | `#FF7A00` | Heat band 3 |
| Cool (lavender) | `--sm-lavender` | `#ABA5FF` | Links (underlined), focus ring, selected source left bar (`3px`) |
| Cool (purple) | `--sm-purple` | `#7770DC` | Active selection fill (with ink text) |
| Cool (deep purple) | `--sm-deep-purple` | `#5D55C8` | Deep accent |
| Status (success) | `--sm-success` | `#57D6A0` | Success status, added diff (`+`) |
| Status (error) | `--sm-error` | `#FF8E9A` | Error status, removed diff (`−`) |
| Status (info) | `--sm-info` | `#85C7FF` | Informational status |

- **Heat ramp:** `--sm-line` → `--sm-gold` → `--sm-amber` → `--sm-orange` with ink text on warm fills and a legend; reverse the ramp for Maintainability.
- **Accessible encoding:** Always pair status and diff indicators with a word and shape (`+`, `−`, `~`), never color alone. Verify contrast on actual surfaces.
- **Focus:** `:focus-visible` uses a `2px` `--sm-lavender` outline with a `3px` offset.

### Typography, sizing, and brand marks

- **Local fonts (`web/fonts/`, SIL OFL):** `Manrope` for headings, `Inter` for body and UI text, `JetBrains Mono` for identifiers and source. No external font or CDN loads.
- **Compact workbench scale:** Keep compact body text (`13–14px`) and code labels (`12–13px`). Primary action buttons use `44px` minimum height and `8px` radius while surrounding panes stay compact. Keep focus, disabled, and loading states visible.
- **Brand marks:** Full logo lockup (`/brand/trellis-logo-dark-v1.webp`) appears only on Connect with clear space. App headers show the provisional mark (`/brand/trellis-mark-transparent-v1.png`) plus "Trellis by SquashMerge". Do not add a favicon until a reviewed compact mark exists.

## Product frame

- **Single header checkout selector:** The top header holds the checkout picker and observed index/Git state (not repeated in the left rail; see [Viewer shell](docs/viewer-shell.md)).
- **Two sections in one checkout frame:**
  - **Diagrams:** `Architecture`, `Treemap`, `Sequence`, `Classes` (shown only when the checkout has production code in a class-catalog language; until that answer arrives, the tab keeps the checkout's last one), and `Deviations`, plus a collapsible source dock (`Workspace source` and context-only `Library` tabs). Architecture displays authored layer bands and counted structural references (see [Architecture view](docs/architecture-view.md)).
  - **Files:** Pinned indexed-file catalog, all-symbol outline (including noncallables), cached source viewer, honestly labelled syntax-match references, callable mini-sequence, and an optional separate net `HEAD`-to-working-tree Git diff (uncommitted, never replacing cached source; see [Files section](docs/files-view.md)).
- **No implicit work:** Switching sections or checkouts never selects a file, reads source, or starts indexing. Cached files remain reachable even after live disk deletion.
- **Inspectors and navigation:** Diagrams shows either the selected step or pinned file/directory metrics, never both. Classes uses the full canvas without the call inspector. Source lines and class members provide revision-bound navigation menus using measured declarations and resolved targets, never global-name guesses.
- **Visible state:** Workspace, revision, syntax/semantic state, indexing progress, and failures stay discoverable.
- **Responsive panes:** Desktop panes scroll independently; narrow screens expose explorer/inspector controls and contain diagram scroll instead of shrinking desktop layouts into unreadable text.

## Diagram simplification, not semantic loss

- Use short message names, compact control frames, quiet lifelines, and clear selection highlights. Keep continuation guards visibly conditional and hide unused lanes behind **Show all**.
- Keep collapsed-chain entry arrows; a preview shows the first measured call without claiming all calls share that receiver. Summaries must state when they group multiple original elements, and conditions must never be merged by assuming identical text means identical semantics.
- Class diagrams start with the focused declaration and show members within diagram size bounds. **Show all returned classes** reveals other declarations in the response; member types appear as text and the view draws no relationship arrows.
- Distinguish resolved, syntactic, candidate, and unavailable evidence by labels and strokes, not hue alone. Never invent return values, activation durations, confidence scores, runtime traces, Git branch names, provider activity, or terminal sessions. External library calls stay terminal.

## Safety and continuity

- No provider calls on connect, selection, or source inspection. Explicit provider confirmation and budgets, and token opt-in, stay as they are. Treat all repository text as untrusted text (never HTML).
- Keep source scopes separate, clear stale state across checkout/session/revision changes, and keep all assets local under the existing CSP.

## Planned unified workbench (not implemented)

Embedded terminal tabs (real PTY-backed agent tabs alongside separate ACP conversation/tool/approval tabs and optional verified Herdr attachment) are an accepted future direction, **not implemented UI** (see [terminal-workbench-contract.md](docs/terminal-workbench-contract.md)). Do not add placeholder tabs or controls implying those features exist. The [design packet](docs/design/workbench/README.md) is a visual source, not authorization to add unshipped tabs or expose gated capabilities.
