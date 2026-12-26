# Trellis product context

Trellis helps a single developer—and the coding agents working in their checkouts—understand a codebase across JavaScript, TypeScript, Rust, Java, and Python without reading every helper by hand.

## Core workflows

- **Coding agents (MCP):** Every checkout and Git worktree gets its own local index, kept up to date by the per-user daemon as files change. Agents query that index over stdio MCP (`trellis_explore`, `trellis_search`, `trellis_show`) configured via `trellis install`—no external coordinator is required (see [MCP tools](docs/mcp-tools.md) and [agent setup](docs/agent-install.md)).
- **Browser viewer:** Open a file in the explorer, pick a method beneath it, and inspect its static sequence diagram, or switch across Architecture, Treemap, Classes, Deviations, and Files. Default detail is one level; deeper evidence does not expand automatically.
- **Herdr pane:** An optional [Herdr mod](herdr-mod/README.md) displays Trellis's Architecture, Sequence, and Deviations views beside coding agents.

## Navigation and visual principles

- **Deterministic navigation:** Inspired by IntelliJ IDEA's [call hierarchy](https://www.jetbrains.com/help/idea/viewing-structure-and-hierarchy-of-the-source-code.html)—keep an anchored root, compact method rows, direct source links, and explicit per-branch expansion. Distinguish callers from callees accurately.
- **Honest static evidence:** A call list is not a sequence diagram. Sequence views preserve measured control flow, mark unknown behavior openly, and never claim to be observed runtime traces. Language-specific extractors feed one language-neutral model.
- **Design and safety:** [DESIGN.md](DESIGN.md) defines the dark SquashMerge brand tokens and workbench frame (the [workbench design packet](docs/design/workbench/README.md) holds the redesign mockup). All fonts and assets load locally; repository text is untrusted; telemetry is off by default; browser token persistence is explicit opt-in and cleared on Disconnect, unchecking Remember, or auth failure.

## Class diagrams and library browsing

- **Class declarations:** Supports Java, Python, JavaScript, TypeScript, and Rust. Class cards display declared members from the pinned snapshot with keyboard-accessible menus and links back to Sequence and cached source; relationship arrows are not drawn until semantic proof is available (see [Class diagrams](docs/class-diagrams.md)).
- **Library catalog:** Automatic local library discovery indexes package declarations, types, signatures, and cached source without building third-party execution graphs. Sequence diagrams stop at external library calls, and syntax candidates are never presented as compiler-resolved dispatch. Rust/Cargo is the first shipped ecosystem (see [Automatic libraries](docs/automatic-libraries.md)).

## Planned, not shipped

A future docked workbench combining native PTY agent terminals, separate ACP conversation/approval tabs, source, and diagrams in one window—while keeping external agents on the exact same stdio MCP tools. See [SPEC.md](SPEC.md) and [terminal-workbench-contract.md](docs/terminal-workbench-contract.md).
