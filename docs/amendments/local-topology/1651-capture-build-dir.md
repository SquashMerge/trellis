# Amendment (#1651): `build/` is captured, subject to ignore rules and bounds

- **Issue:** [#1651](https://github.com/SquashMerge/trellis/issues/1651), [#1653](https://github.com/SquashMerge/trellis/issues/1653)
- **Owner ruling:** stop hard-excluding `build/` in capture; keep `target` and `dist` excluded, and rely on the in-root ignore rules and the capture bounds (owner, 2026-12-11, recorded on [#1651](https://github.com/SquashMerge/trellis/issues/1651))
- **Date:** 2026-12-11
- **Ratification:** Ratified by the supervisor on 2026-12-11 under the owner's amendment-ratification delegation (2026-11-08). It records the owner's explicit 2026-12-11 ruling on #1651 and #1653: capture stops hard-excluding `build/`, and `target` and `dist` stay excluded. Text cleared by Prime at efe6e970 (PR #1652)
- **Amends:** [T05 — Watch, capture, reassembly and publication](../../local-topology.md#t05--watch-capture-reassembly-and-publication)

The native source walker's fixed layout exclusions are `.git`, `node_modules`, `.venv` and
`.trellis` anywhere, and `target` and `dist` outside a Java source layout (`src/main/java`,
`src/test/java`, `src/testFixtures/java`). A directory named `build` is no longer one of them. It
is captured like any other directory, subject to the in-root `.gitignore`/`.ignore` rules and
the existing capture byte and file bounds. Generated `build/` output is almost always ignored,
and the bounds still guard an output tree that isn't.

Why: a project may keep sources under `build/`. Trellis's own `build.rs` `include!`s
`build/extractor_inputs.rs` and `build/semantic_join_inputs.rs`. Excluded from capture, those
files were missing from every producer worktree, so the build script failed to compile there,
recorded no output, and the resident rust-analyzer driver took the whole package for a build
input (#1651).

The watcher classifies paths with the same exclusions, so a change below an unignored `build/`
is a source change, and one below an ignored `build/` is not. A producer's controlled
worktree holds what capture holds, so it gains the captured `build/` files. The architecture
proposal overlay's path filter, which reads no ignore files, drops `build` too.
