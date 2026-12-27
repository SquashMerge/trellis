# Amendment (#1986): a preset is read at its real path

- **Issue:** [#1986](https://github.com/SquashMerge/trellis/issues/1986)
- **Owner ruling:** none yet; proposed as the fix for [#1986](https://github.com/SquashMerge/trellis/issues/1986)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [scip-typescript project config](../../semantic-evidence/producer-provisioning.md#scip-typescript-project-config)

Step 1, "Supply the base config", says that the lookup starts in "the extending config's directory" and that each config is generated "at its own path". Both now mean the path that TypeScript 5.9 uses for that config:

- **Found by package name:** the config's real path, after symlinks. With pnpm, `node_modules/preset` is a link into `node_modules/.pnpm/`. What the preset itself extends is looked up from there, so the version installed beside it is used, not the root's.
- **Found by a relative `extends`:** the path as written, even if it goes through a symlink. `baseUrl` and other relative options depend on it.

The nearest package that holds a config decides. If that config is invalid, or its real path is outside the checkout's `node_modules`, the plan is refused as before, and no package farther out is used.

The limits, the fallback and the other refusals don't change. Without symlinks, the generated files are the same as before.
