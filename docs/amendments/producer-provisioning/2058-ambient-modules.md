# Amendment (#2058): `declare module` blocks with the generated config

- **Issue:** [#2058](https://github.com/SquashMerge/trellis/issues/2058)
- **Owner ruling:** pending on this text (proposed 2026-12-29)
- **Date:** 2026-12-29
- **Ratification:** proposed, for the owner's approval of this text
- **Amends:** [Project settings](../../semantic-evidence/producer-provisioning.md#project-settings), [workspace links (#1978)](1978-workspace-links.md#amendment-1978-workspace-links)
- **Version:** `toolVersion` is **99** (previously 98)

> **`declare module` blocks with the generated config (#2058).** With Trellis's generated `tsconfig.json`, one TypeScript project holds the whole checkout. A block `declare module 'x'` in one package would then apply to all packages and could hide the real file. So Trellis decides for each import whose text is exactly `x`:
>
> | Blocks for `x` | TypeScript finds a file for `x` | It finds none |
> |---|---|---|
> | only in the importing file's package | unresolved | the block |
> | only in other packages | the file | unresolved |
> | in both | unresolved | unresolved |
>
> A file's package is the nearest folder with a `package.json`, starting at the file's own folder and going up to the checkout's root. If there is none, it is the root. So a block in a shared types folder no longer applies to other packages. Blocks count if they are in files that aren't modules themselves and `x` isn't a relative path. An import is any `import`, `export … from`, `import()` or JavaScript `require`, also for types only, and a `declare module 'x'` that adds to a module.
>
> A call through an unresolved import stays unproven, so a list of callers that contains it isn't `complete`. A list of callees isn't either, with the known exception of a call through a variable: in `const f = require('x'); f()`, it counts as a call of the variable `f`.
>
> **Limits.** Trellis doesn't check which blocks a package's own config includes:
> - If that config includes a block of another package, TypeScript would use the block there. Trellis uses the file, or nothing.
> - If that config leaves out a block of its own package, such as a mock for tests, the block can still be a wrong target when TypeScript finds no file.
>
> Patterns such as `*.svg`, `app/*` or `*` work as before. A pattern of another package can therefore still be a wrong target for an import that finds no file and has no block with its exact name. As under #1978, an unresolved import can also make TypeScript choose another overload (#2004).
>
> **Where it applies.** Only to projects that use the generated config, in full and in resident runs, and only with scip-typescript 0.4.0 and TypeScript 5.9.3. Other versions, and projects with their own config, work as before. For the generated config, this amends two rules of #1978: that TypeScript decides which file an import gets, and that a run without links is the same as under #1873.
