# #1873: evidence for workspace packages that the root config leaves out

**Status:** design reviewed. The rule text is the amendment [`1873-package-projects.md`](../amendments/producer-provisioning/1873-package-projects.md), pending the owner's approval. If this file and the amendment differ, the amendment wins.

## What it does

A scip-typescript run first does what it does today. After that, the same process runs the own `tsconfig.json` of each workspace package. A package supplies **only its own files, and only those that no authored project had as a root file**.

"Authored" below means the chosen root project and everything its `references` reach.

**Measured on TanStack Query** (205 members, 204 tried, scip-typescript only):

| Root config | Documents | CPU | Memory | Packages |
|---|---|---|---|---|
| Its own, only `*.config.*` | 3 → 2,076 | 1.2 → 56.7 s | 0.2 → 1.0 GB | 166 added files, 3 had nothing to add, 35 skipped |
| A test config that includes `**/*` | 2,349 → 2,377 | 21.7 → 31.6 s | 1.1 → 1.1 GB | 28 added one file each, 141 had nothing to add, 35 skipped |

- **Separate caches** cost half as much again: 37.7 s with a shared cache, 56.7 s without, with the same documents.
- **Where the root covers nearly everything**, trying costs about 10 s here, 28 extra files included. The larger price is the fast path: such a repository runs in batch from then on (R12).
- Of the 35 skipped, 11 extend an npm preset that wasn't installed in the measured copy. The other 24 are SvelteKit and Nuxt packages, most of which need generated configs.
- In the second row, the authored part of the output is byte for byte the stock command's output.

**Out of scope:** names of other packages (#1978), delta runs with package projects, presets that are themselves workspace packages, and today's limit of 64 authored references.

## Rules

**R1. Members.** A member is a folder that the workspace declaration names (#773's patterns) and for which capture holds a `package.json`, readable or not. A pattern match without a captured manifest isn't a member. A file belongs to the nearest member above it, else to the root. This boundary stays when the member's manifest or config can't be used. The name lookup of #773 doesn't change. If the workspace declaration can't be read, no package is tried, and the report says so. Paths are compared as real files, not as text.

If a captured `package.json` exceeds the capture limit and the plan cannot establish that the authored projects do not read it, Trellis keeps the existing `capture_unavailable` refusal.

**R2. Which packages are eligible.** Every member whose own captured `tsconfig.json` isn't an authored project. The check is for that config, not for the folder: if the root references only `packages/a/tsconfig.build.json`, `packages/a` is still eligible. No package is eligible if the root project is the generated one: by default, by `--ts-project generated`, or because the root's preset is missing (#799). A root `jsconfig.json` counts as an authored project. There is no shortcut for a root config that looks complete.

**R3. The trigger is the real file set.** TypeScript reads the package's config. It adds a file if the file belongs to the package, no authored project had it as a root file, and the package hasn't added it already through another of its projects. A file that a *different package* includes isn't taken by that: only its owner adds it. A root file of an authored project stays with that project, even if it gave no document there.

**R4. Order.**
1. The authored phase runs the stock command on the original worktree, with its usual options.
2. Then the supplied presets and generated package configs are copied in, all at once. They come from the plan and may replace only the package configs that the plan names.
3. Then each package runs, in path order. It shares no compiler cache with the authored phase, another package or its own references.

**The project root is always the checkout root,** for each package project and for each reference inside a package, never the folder of the config or of the package. scip-typescript names things by it: with another root, `packages/a/src` and `packages/a/test` would both be nameless and share their names.

**R5. References of a package.** The driver works the edges out itself, but only from configs that the table lists. In this order:
1. A reference to a *known other* member isn't followed, even if that member's config is missing. That member has its own project, or none.
2. A reference to a `tsconfig.json` or `tsconfig.<name>.json` of the same package, captured and listed, is followed once, before the config that names it.
3. Every other reference skips the package with `reference`: to a folder in no package, outside the checkout, or to a config of the same package that isn't listed.

Authored references keep today's order and refusals.

**R6. Entry files (#1511).** A package project that lists `files` is widened like an authored one. A package that inherits from a widened config keeps the files it had before widening. Generated copies exist only in the package phase.

**R7. npm `extends`.** Trellis looks a preset up from the folder of the config that names it, outward to the checkout root, with #799's rules. Two packages can get two versions.
- **Package name:** the origin is the real path, as in TypeScript. **Relative path:** the origin stays as written, even through a symlink, because `baseUrl` depends on it.
- The real file must lie in a `node_modules` folder of the package or of a folder above it in the checkout. If the nearest preset is present but invalid or outside, no farther one is used.
- **Base configs outside the package.** Relative `extends` are followed through every captured config, for example `../../tsconfig.base.json`. If such a config names a preset, the preset is found from there. A base config that isn't captured skips the package with `config`.
- **How a preset gets in.** No captured config is rewritten for it. The preset's files go to their real place under `node_modules`, with package names in their own `extends` made relative, as in #799. Where TypeScript looks for the name, a small forwarding config is added if the file isn't there itself: `node_modules/preset/tsconfig.json` with `{"extends": "../.pnpm/…/tsconfig.json"}`, or `preset/node.json` for `preset/node`. Presets are added only after the authored phase, so that phase never sees them.
- If two files would need the same place with different content, the package is skipped with `preset`. A preset that is missing or invalid skips it too. For the root config, a missing one falls back to the generated config and an invalid one refuses the plan; that stays.

The same correction for the root config is #1986 and lands first.

**R8. Names that aren't unique.** scip-typescript names a function by package name, version and path in the package. If two folders share name and version, a call into one can get the function of the other. So each package's finished output is checked as a whole before it is written. **If a definition, a use or a relationship in it has a name from a shared identity, the whole package is skipped with `identity`.** The authored output is never touched.

- **A package folder** is the folder from which scip-typescript takes the name of a file. It looks upward from the file for a `package.json` and stops at the root of that program's project. If it finds none by then, the project root is the package folder, and it is nameless. `packages/a/src` and `packages/a/test` have the same package folder, `packages/a`. An authored child project without a manifest is nameless, even if a folder above it has a name.
- **An identity is shared** if two package folders of captured files have it, or one of those and the package folder of a file outside the run's copy that a program has read.
- **One rule for the identity:** scip-typescript's own `Packages.js`. The driver calls it; it isn't rebuilt. So a missing or non-text version is `HEAD`, and a missing or non-text name, an unreadable manifest or a project root without a manifest is the nameless package, `. .`. An *empty* name or version isn't missing: `"version": ""` stays empty and doesn't become `HEAD`, and an empty name keeps its version. For the comparison, an empty field equals `.`, because Trellis reads both the same way.
- **Which captured files count:** all JavaScript and TypeScript files, also those that give no document. The package folders are computed with the checkout root and with each authored reference as project root.
- **Files outside the copy** are, for example, TypeScript's own library, an `@types` package in a `node_modules` folder above the run's folder, or a file that an absolute `paths` entry reaches. The driver takes them from each program's file list, for the authored phase too. The stock command and its output don't change for this. A file counts from the moment a project has read it: for the package that is running and for all later ones, even if the package that read it was skipped. An earlier package isn't checked again.
- **A library file that shares its identity with no captured file's package folder skips nothing.**
- **Uses count** even when they really mean the emitted file. That can lose a package.

In TanStack Query no two captured folders share an identity, so the rule costs nothing there. Over 14 public repositories, 9 of them with a root config, it costs 2 of 278 packages; one of the two was counted from the import texts, without a run.

**R9. Made-up names.** Names that scip-typescript makes up itself, such as `Box0`, never prove a target and never rule one out, with or without packages (#1979). So trying packages needs no rule of its own for them. The authored documents stay the same byte for byte, but answers can change, because more code is visible.

**R10. Outcomes.**

| Case | Result |
|---|---|
| scip-typescript gives documents although an authored config is invalid | Kept as today, with its messages; the packages run |
| No documents, and an authored config is invalid; or the authored phase refuses or crashes | Fails as today, no package runs |
| The authored phase is valid but empty | Succeeds if at least one package supplies a document |
| A package's config, reference or preset can't be used, or its names aren't unique | Package skipped with its reason |
| An error anywhere in a package, also one inside a file that scip-typescript only logs | Package skipped; nothing of it is written |
| Writing, memory, time or artifact size | The run fails; the previous evidence stays |

A package's documents, file list and counts are committed together after its last project. The report counts committed documents, never planned files.

**R11. Limits.**
- **Packages:** the eligible packages (R2), sorted by the UTF-8 bytes of their path. The plan takes the first 256 and only then checks what it must skip. No later package moves up. The others are reported with `limit`. Members that aren't eligible keep their files (R1) but take no place.
- **Configs:** 256 different project configs per run, own configs and followed references. The plan owns this limit. It follows the references too, since it needs the presets, and counts each config once, also when the package fails. A package that would go over is skipped. The plan then gives the driver a number, `configsLeft`: 256 minus the configs of packages that the plan has skipped. The driver never opens those, so nothing is counted twice. The driver counts its own configs against that number.
- **Presets:** per package #799's limits (16 files, 256 paths looked at, 256 KiB a file); captured base configs don't count. All files copied in come to at most 16 MiB, generated package configs included.

A package that would exceed any of these limits is left out whole, always with the reason `limit`. The config limit is checked before a new config is opened, references in the order they are listed. The largest run measured had 204 packages.

**R12. Plan, freshness, batch.**
- The setting `typescript.packageProjects` lists the packages to try and those already skipped. Members, candidates, supplied bytes, generated configs and the driver's hash are in `planSha256`. The settings and inputs that an approval covers don't change; the driver appears only in the full plan (#660).
- **When the bytes are fixed:** a manual run makes the plan again and compares the hash. A preset edited between `plan` and `run` gives `plan_changed`. Once the hash is accepted, the run uses the prepared bytes, and later edits have no effect.
- Captured configs and manifests make evidence stale as today. A change only in an installed preset doesn't, and starts no automatic run; the next plan sees it.
- A run that tries a package is a batch run, manual or automatic, even if no package adds anything. If the plan already skips every package, or can't read the workspace declaration, the run is today's, without the driver; the report still names the skipped packages or the declaration.
- An automatic run may use the driver under an existing approval: the producer, its version and its trust don't change (#660).

## Slice 0: one contract between plan and driver

Both sides are built against this. The fixture files are in `tests/fixtures/scip-typescript-packages/contract/`: `table-valid.json` with `preset.json`, `table-rejected.json` (a candidate that is no member), and `report.json`, the exact report of the valid table on the tree in `tree.json` (path to content).

- **Command:** `node <heap> <driver> <launcher> <table> <report> index --output <file> --no-progress-bar`, in the worktree. That folder is the project root of every package project and reference (R4).
- **Paths** are relative to the checkout, with `/`, normalized, without `..`. Lists are sorted by UTF-8 bytes and name each path once.
- **`version: 1`** is required in both files.

| Table, version 1 | Type | Meaning |
|---|---|---|
| `producer` | text | scip-typescript version, `0.4.0` |
| `members` | paths | every workspace package; decides ownership |
| `candidates` | paths | packages to run, in this order; at most 256; each is a member with a listed `tsconfig.json` |
| `configs` | paths | captured `tsconfig.json` and `tsconfig.<name>.json` files of the members; the driver follows references only to these and adds none |
| `replaces` | paths | those of `configs` that an overlay file may overwrite, for the generated copies of R6 |
| `overlay` | list of `from`, `to`, `sha256` | `from` relative to the table's folder; `to` lies in a `node_modules` folder or in `replaces`, each only once |
| `configsLeft` | number, 0–256 | how many different configs the driver may read |

| Report, version 1 | Type | Meaning |
|---|---|---|
| `authored` | `documents`, `empty` or `invalid` | `documents` whenever the authored phase gave documents, even if a child config is invalid; without documents, `empty` if all configs are valid, else `invalid` |
| `tried`, `configs`, `nothingToAdd` | numbers | only what the driver tried and read; `tried` is the length of `ran` plus `nothingToAdd` plus the length of `skipped`, and 0 if `authored` is `invalid` |
| `ran` | list of path, number of documents | only what was written |
| `skipped` | list of path, reason, detail | all the driver skipped, at most 256, up to 200 characters each |

- **Who reports what:** the driver reports its own skips. Trellis adds the plan's skips, sorts by path, gives the total for each reason and names the first 20.
- **Bad table: exit code 2**, before scip-typescript runs, with only a message, no report and no output. That covers a file that can't be read or isn't JSON, a missing field or one of the wrong type, an unknown version, a list that isn't sorted or names a path twice, a candidate that is no member or has no listed config, a wrong `replaces`, and an overlay entry with another hash, a target that isn't allowed or one that is there twice.
- **Good table, driver finished:** exit code 0 with a complete report and documents, or exit code 1 with a complete report and no documents.
- **Fatal error,** such as a write error: also exit code 1, but without a usable report. An output file may already exist, with documents in it. The driver writes the report last, to a temporary name, and then renames it. So with exit code 1, a report means "finished, no documents"; without one, the run failed. Trellis uses the output only with exit code 0 and a report.
- **No driver** if no candidate is left; the plan's skips are still reported.
- **Generation:** mode batch.

The driver needs scip-typescript 0.4.0 exactly. With another version, the plan tries no package, the command is today's, and the report says so.

## Slices

| | Files | Lines without tests | Needs |
|---|---|---|---|
| **0. Contract** | types and fixture files for table and report, in new `src/producer/package_projects.rs`; `tests/fixtures/scip-typescript-packages/` | ~80 | – |
| **1. Driver** | new `src/producer/drivers/scip-typescript-packages.cjs`, `build.rs` for its hash; `node --check` for it in `tools/verify` and `tests/factory-config.test.cjs` | ~220 | 0 |
| **2. Plan** | `package_projects.rs`, `tsconfig.rs`, a new function in `src/references/js_workspace.rs` | ~400 | 0, **#1986 in main** |
| **3. Wiring** | `plan.rs`, `profiles.rs`, `resident_use.rs`, `run.rs`, record, report | ~180 | 1, 2, **#1981 and #1982 in main, criterion 17 green** |
| **4. Contract and docs** | the amendment, its pointer under Project settings, and `known-limitations.md`: workspaces, overlapping projects, npm presets, resident deltas | – | the owner's yes |

1 and 2 can be built at the same time. The first measurable benefit comes with 3. The owner approves the text and the limits before 3 merges. Expect about 800 lines of tests.

**Why #1982 comes first.** Slice 3 turns the feature on. If package A imports a skipped package B by relative path, B's function has no definition in the artifact, and the call can count as external. Its read-time check covers that; the case is number 17 below.

**#1978** starts after 3 has merged. It uses the same driver and members, with a new table version.

## Acceptance criteria

"Admitted" means read through Trellis's answers after the import, not only in the raw output. ✓ marks what a prototype of the driver already shows in raw scip-typescript output.

*Ownership and order*
1. ✓ Two packages include the same file with different targets: the owner adds it, with the owner's target, in both orders. Two projects of one package include the same file: one document. Admitted. The package phase adds no path twice, checked before duplicates are removed; after the import, each path has one document.
2. ✓ A package with a broken, missing or unavailable config leaves its files without documents; no other package supplies them.
3. ✓ `packages/a` references `./src` and `./test`, both without a manifest and with an `index.ts` that defines the same name: all names carry the identity of `packages/a`, and each call has its own target.
    ✓ Nested members, own references (also in a circle, and shared by two configs) and references to another member, to no package, outside the checkout, and missing.
4. ✓ Different JSX settings: complete documents with A first, with B first, and when the root project reads the file first.

*Authored phase*

5. ✓ The authored documents are byte for byte those of the stock command, with packages added after them, also with authored references and with a file that two authored projects give twice (#1511).
6. ✓ A preset for a package would win over an authored `paths` entry: the authored call keeps its target.
7. ✓ An invalid root config fails as today. A valid root with an invalid child keeps its documents, and packages are added; the same without documents fails. An empty valid root succeeds with a package and fails without one. A `jsconfig.json` root works through its generated config.
8. ✓ With nothing to try, argv, generated files and output are those of main after #1986; only the plan's report may differ.

*Trigger*

9. ✓ A root config with `**/*` but without `allowJs`, and one whose `outDir` is a package: the missing files are added.
10. ✓ A package that the root excludes is added. One outside the workspace declaration isn't.

*Failures*

11. ✓ A child project succeeds, then a file of the package fails: nothing of the package is written, and the count is right.
12. A write error, a full disk and the artifact limit fail the run, not the package.

*Names and presets*

13. In an admitted answer, a made-up name such as `Box0` neither gives a target nor rules one out, with or without package projects. The fixture has a name that means different classes in two projects.
14. ✓ Skipped with `identity`, and outgoing and incoming calls have no wrong target. Admitted:
    - two packages with the same name and version, and two without a name;
    - **the other direction:** the authored root gives A, B is its twin, and package C, with a unique name, calls B by relative path;
    - a checkout without a root manifest and a package without a name;
    - a missing version and the version `HEAD`; an empty name and version, and no name at all;
    - an authored reference in a folder without a manifest and a package without a name;
    - one package with several nameless manifests inside.

    ✓ Files outside the copy, each with a package that uses them and with the authored root using them: TypeScript's library (a captured folder `typescript` 5.9.3 with its own `lib/lib.dom.d.ts`, and a call to `fetch`), an `@types` package above the run's folder, and an absolute `paths` entry. Also a package in which only a later project reads the library.

    ✓ Controls that skip nothing: the same library call when the captured folder has another version, an `@types` package that no captured folder matches, and a captured `typescript` 5.9.3 when no program reads the library.

    ✓ Controls for empty fields: `"version": ""` and no version don't share a name; an empty name with version `1.0.0` and a missing name don't either.

    ✓ An authored child project without a manifest in a folder of a named package, and another package without a name: skipped. Once #2003 is fixed, this case becomes an admitted one.

    ✓ A shared identity that a package neither defines nor uses costs nothing.
15. ✓ Each package gets its own version of a preset. ✓ A captured base config outside the package names the preset, also with pnpm's layout and with a subpath. ✓ A base config that isn't captured skips with `config`.
    Without the prototype: a missing and a conflicting preset, each limit with `limit`; package name against relative path through a symlink; nearest preset invalid.
16. A package inherits from a widened root config: its file set and its relative options are those TypeScript gives without the widening.
17. Package A calls a skipped package B by relative path: `callers` of B's function doesn't say `complete`, and `forbid calls` doesn't say `conforms`. Admitted.

*Plan and runs*

18. With 257 eligible packages, one of the first 256 skipped in planning: package 257 is still skipped with `limit`. A config that the plan has counted for a skipped package lowers `configsLeft`; ✓ the config limit, with a failed package counted and a shared config counted once; a plan in which every package is skipped reports them and runs without the driver; 21 skipped packages show 20 and the right totals.
19. A preset edited between `plan` and `run` gives `plan_changed`, and the next plan has another hash. One edited after the hash was accepted changes nothing. An edit to a preset alone starts no automatic run. The approval inputs of #660 stay the same.
20. An automatic run after an edit uses the driver in batch, and the report says why.
21. npm, Yarn and pnpm declarations; an unreadable one tries nothing and says so.
22. A write error after documents were written: exit code 1, no report. ✓ The valid table gives exactly `report.json`. Every fault listed under "Bad table" gives exit code 2, no report and no output.
