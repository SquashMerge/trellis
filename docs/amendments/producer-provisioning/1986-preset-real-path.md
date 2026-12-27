# Amendment (#1986): a preset is read at its real path

- **Issue:** [#1986](https://github.com/SquashMerge/trellis/issues/1986)
- **Owner ruling:** none yet; proposed as the fix for [#1986](https://github.com/SquashMerge/trellis/issues/1986)
- **Date:** 2026-12-27
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [scip-typescript project config](../../semantic-evidence/producer-provisioning.md#scip-typescript-project-config)

This changes step 1, "Supply the base config", for configs that the lookup through the checkout's `node_modules` finds. The lookup starts at the path that TypeScript 5.9 uses for the extending config, and each config is generated at that path:

- **Found by package name:** the config's real path, after symlinks. With pnpm, `node_modules/preset` is a link into `node_modules/.pnpm/`. What the preset itself extends is looked up from there, so the version installed beside it is used, not the root's.
- **Found by a relative `extends`:** the path as written, even if it goes through a symlink. `baseUrl` and other relative options depend on it. The config is supplied there even if the same file is also supplied at its real path.

**When the nearest package has no config for the name.** If a package's `exports` gives no config for the requested name, Trellis doesn't look for a file there that isn't exported. It goes on with the next `node_modules` folder outward. When Trellis looks outward for a `node_modules` folder, it doesn't look inside a folder that is itself named `node_modules`, as in TypeScript. If a config was selected but is invalid, or its real path is outside the checkout's `node_modules`, the plan is refused, and no other package is used instead.

**When `node_modules` is a link.** If `node_modules` itself is a link that leads out of the checkout, or to the checkout's own root, it counts as missing. Nothing behind it is read, and the generated config is used (step 2). A link to a folder inside the checkout keeps working. If a package name and a relative path then lead to the same file but need different copies of it, the plan uses the generated config.

**Other configs of the repository.** If the root config extends a package, it can also reach configs that Trellis captured, through relative `extends` or `references`. Only the file that TypeScript reads counts: it tries the written path first. If that path is absent or a folder, and doesn't end in `.json`, it tries again with `.json` added. What those configs extend in `node_modules` by package name is supplied too, under the rules above. For relative `extends`, also in the root config, that holds only for files under the checkout's top-level `node_modules`. A relative path into another `node_modules` folder is left to TypeScript, and Trellis puts no config of its own at that place. An absolute `extends` in a captured config is left to TypeScript, and an absolute project reference is still refused. No entry in a captured config is rewritten.

- **By a relative path under the top-level `node_modules`:** the file is supplied at its written path. If the root reaches it through `extends` alone, a missing file makes the plan use the generated config (step 2), and an invalid file refuses the plan (step 3). If only a referenced project reaches it, a file that can't be supplied is left to TypeScript.
- **By package name, through a symlink:** a small config at the place where TypeScript finds the name extends the config at its real path.
- **By package name, if the checkout has a config for the name, but TypeScript would find another one or none in the worktree:** the plan uses the generated config. This happens if a relative path in any config that is read needs the same place, or if only the package's `package.json` leads to the file.
- **By package name, if Trellis can't supply the config:** if TypeScript finds none in the worktree either, it reports the entry, as before. Otherwise the plan uses the generated config. So an invalid config that a captured config names doesn't refuse the plan, unlike one that the root config names.
- **A referenced project that itself extends a package by name** is still refused.

The limits don't change. A file that is supplied at two paths counts once as read.
