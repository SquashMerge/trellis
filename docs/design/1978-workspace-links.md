# #1978: calls between packages of a Yarn workspace

**Status:** accepted; slices 0–4 are being built. It builds on [#1873](1873-workspace-package-projects.md). The rule text is the amendment [`1978-workspace-links.md`](../amendments/producer-provisioning/1978-workspace-links.md), approved by the owner (2026-12-27). If this file and the amendment differ, the amendment wins.

## What it does

The run's worktree has no `node_modules`, so TypeScript can't resolve `@acme/foo`. Trellis writes a table: which importer sees which member under which name. The driver from #1873 gives TypeScript's own resolver a view in which that member's folder stands at `node_modules/@acme/foo`. Nothing is linked on disk, and names outside the table resolve as today.

**Checked against real, full Yarn installs** of two large public monorepos, at the same commits (made before the last rules, which link fewer names):

| | Imports of member names | Same file | Different file | Refused, though the install resolves it | Unresolved in both |
|---|---|---|---|---|---|
| Monorepo A | 9,864 | 9,711 | **0** | 146 | 7 |
| Monorepo B | 10,602 | 8,012 | **0** | 1,890 | 700 |

This checks the entry file of each import, not the declaration behind re-exports.

**Small real installs for single questions:**
- `dependenciesMeta.<name>.injected: true` changes nothing in Yarn. In 3.8.7, 4.9.2 and 4.19.0, with and without a peer dependency, the member stayed an ordinary link; in 4.9.2 also with the entry in the root manifest. The setting belongs to pnpm (#1996), so there is no rule for it here.
- An alias has a lockfile entry under its own name, for example `"@types/is-number@npm:is-number@7.0.0"`, in 3.8.7, 4.9.2 and 4.19.0, also as an optional dependency. A dependency that `resolutions` redirects has one too, under the redirected range. So L4 and L7 only read the entries' keys. An extra check of all dependency names found nothing more and cost one repository 15 of its 109 links by a false alarm. The danger is real: Yarn 4.9.2 put an alias of a member's name into the package's own `node_modules`, in front of the link in the root.

**Measured with the rules below, before L5a and L7a were added** (scip-typescript only; imports counted once per folder and name):

| | Links to other packages, today → with table | Imports bound / refused | CPU |
|---|---|---|---|
| Monorepo A (needs slice 5) | 1,366 → 135,913 | 4,771 / 8 | 58.6 → 74.2 s |
| Monorepo B | 2,276 → 34,403 | 3,527 / 131 | 41 s with table |

## Rules

**L1. No table for the checkout** unless all of this holds:
- The root `yarn.lock` has schema 6, 8, 9 or 10, and every line fits a strict grammar. Schemas 6, 8 and 10 were tried with real installs, 9 only with public lockfiles.
- `.yarnrc.yml` says `nodeLinker: node-modules`, and `yarnPath`, if set, points into `.yarn/releases/`.
- `packageExtensions` names no member, neither as target nor as an added dependency or peer, and can be read (block style; anything else counts as unreadable). The lockfile already holds what other entries add.
- The root manifest, every captured member manifest and every root `resolutions` key can be read.

**Members without a captured manifest.** Capture takes a nested `package.json` only if there is JavaScript or TypeScript below it. The other members are read from the checkout at plan time, for their settings only: regular files up to 1 MiB each, 16 MiB in all. If one can't be read, the table stays. Then `installConfig.hoistingLimits` counts as set (L6).

Plugins don't stop the table.

**L2. No table for a project** that uses `preserveSymlinks`, or whose effective `baseUrl` or `paths` lead into a `node_modules` folder. Each `paths` entry is first resolved from the effective `baseUrl`, or, without one, from the folder of the config that wrote it (TypeScript's `pathsBasePath`), also through forwarding configs. An entry `../@acme/foo/src/other.ts` in a preset has no `node_modules` in its text, but leads there. Otherwise such a mapping would hit the folder that exists only in this view, or a re-export would fall to the next mapping. A `paths` value that isn't a map of string lists counts as such a mapping, and so does a target such as `./node_*/x`, whose star could complete `node_modules` in an import of a linked name. An import text is linked only if each part is plain: not empty, `.`, `..` or `node_modules`, and without a backslash, a colon, a `$` or a `*`. The package name with a slash after it (`@acme/foo/`) is also allowed; `@acme/foo/sub/` is not linked.

**L3. One owner map** for importers, targets and providers: #1873's, plus project boundaries. A folder with its own lockfile, `.yarnrc.yml` or `workspaces` gets no pairs, and nothing below it does. A nested `package.json` without dependencies is passed over; with dependencies, or unreadable, its files get no pairs. A dependency field counts even if it is empty.

**L4. One package per name.** Every lockfile entry with the name must lead to this one member. A `reduceDependency` plugin showed why: the importer's entry still says `workspace:^`, the immutable install passes, and the app gets the other package. The lockfile's only trace is a second entry under the same name (Yarn 3.8.7 and 4.19.0). An alias such as `"@acme/foo": "npm:other@1"` counts under the name `@acme/foo`.

**L5. Declared names.** The importer (a member, or the root for its own files) lists the name; its manifest and its lockfile entry agree; the range is `workspace:*`, `^` or `~`, or the member's current version, alone or after `^` or `~`. The last form needs `enableTransparentWorkspaces` not to be `false`. A `resolutions` key for the name, or for this importer and the name, blocks the pair. Only `dependencies`, `devDependencies` and `optionalDependencies` declare a name. A name that is only a peer gets no pair, and it counts as mentioned, so L6 doesn't apply either.

**L5a. Unique member.** A member gets no link if another captured package folder has the same name and version, by #1873's rule R8. This is an early filter; it doesn't see what a member re-exports.

**L5b. No wrong target through a shared name.** R8 checks only the packages' output, so the authored phase gets a check of its own, right after it and before the packages:

- **The rule:** if a linked authored project names a declaration and another authored file defines the same full SCIP symbol, Trellis runs again without links, unless the retained authored document of the declaration's own file F contains a definition occurrence for that exact symbol. "Retained" means the first authored document of a file, before the import's limits. A matching package pair, path or module marker proves nothing: scip-typescript can stop early inside a file, for example after a very long expression, and still emit the document.
- F counts however the project came to read it, not only through a link. A linked `same<T>(x: T): T` returns the caller's own type, and that type can be declared in a file the project read by a relative import. Without the link the call had no target; with it, it would have the wrong one.
- "Names" means that the symbol stands in one of the project's documents, as an occurrence or a relationship, and that scip-typescript asked for it there for a declaration in F. This also covers re-exports, constructors and a call inside the other file itself.
- If both files define the symbol, the check passes, and the import must leave the call unproven. **That relies on #1995:** the import can drop one definition, for example at the limit of 10,000 symbols per document, and today the other one then looks unique. #1995 must be in main before slice 4.
- If no other file defines the symbol, the check passes: there is no wrong target.
- **Made-up names** (a SCIP `Meta` part anywhere in the name) don't count here. #1979 never uses such a name to prove a target or to rule one out, in any run. scip-typescript regularly leaves out their definitions, as in `keep({ start: f })`, so counting them would cost whole repositories their links.
- The packages can't bring in F or the other file later: both share a pair, so R8 skips their package.

**L5c. A package that only links make ambiguous.** If a package used links and R8 rejects it, the driver tries it once more without links, with a fresh host and the normal R8 check. Each attempt keeps its documents, the outside files it read, its relied-on paths and its counts to itself until one attempt is chosen. Nothing from the discarded one reaches the retry or a later package.

**Documented limit:** links can still cost a package. If a linked project that is kept reads an outside file through a link, such as TypeScript's own library, a later package with the same name and version is skipped by R8, even if it uses no links itself. There is no second run for that case.

**L6. Names not declared.** Only if the **root** declares the name, the importer's manifest doesn't mention it, and there is no `nmHoistingLimits`, `nmSelfReferences` or `installConfig.hoistingLimits` anywhere. A `resolutions` entry for the name blocks the link for every importer it covers. The planner omits blocked pairs from declaring importers' `declared` lists. For an undeclared name in `rootDeclared`, a parent-specific entry goes in `rootFallbackDenied` for each covered importer, including any importer whose coverage cannot be decided. An entry without a parent blocks the name for everyone. A member that imports itself falls under the same rule.

**L7. The import.** Only an import whose text names the member is linked. An entry of `imports` in `package.json` isn't: with `"#target": ["@acme/bar", "@acme/foo"]`, TypeScript takes the first package it finds, and in the run's copy a missing one would silently pass the choice on. TypeScript's resolver decides. The result counts only if the chosen file was reached through the member and lies in it, and every path it missed before is proven missing. The lockfile must have no `@types` package for the name, an alias included. This applies to every linked name: TypeScript looks for `packages/app/node_modules/@types/acme__foo` before it reaches the member's link in the root, even if the member is written in TypeScript.

**One file in every place.** Yarn can put a member's link in the importer's own `node_modules` or hoist it to a folder above, usually the root. A path that climbs past the link then means another file in each place. So the driver resolves a name once with the link in the importer's folder, once in the root, and once in each member folder between them. The link counts only if all of them give the same file, extension and package id through the member. Otherwise the import is refused. All of them add their missing paths to `reliedOn`. The same places count for a name that only the root declares (L6), because peer dependencies can keep it below the root.

**Paths in the member's manifests.** As a second layer, the driver accepts only forms that can't leave the member, whichever entry TypeScript takes. It refuses the import with `outsideMember` unless every manifest that TypeScript read through the link is strict JSON (TypeScript also reads comments and trailing commas) and has only these forms in `main`, `types`, `typings`, `typesVersions` and `exports`:
- **A path without `*`** is relative, and no step of it is outside the member. `main` and the types entries have no `..` part if the manifest has `typesVersions`, because TypeScript matches them against its keys.
- **A `typesVersions` key with `*`** is `*` alone or ends in `/*`, so the star takes whole parts of the path. Its target has one star at the start of a part, such as `lib/*` or `./dist/*/index.d.ts`. No part is `..`, and before the star there is only an optional `./` and plain parts.
- **An `exports` key and its target** have at most one star each, anywhere in a part, such as `./icons/*.js` and `./dist/icon-*.js`. TypeScript 5.9.3 rejects a `.` or `..` part in what a star in `exports` takes. The other parts are plain, and beside the star there is no text of dots alone.
- No path has a backslash, a colon or a `$`. TypeScript fills wildcards with `String.replace`, where `$` can stand for the text around the star. Every value has the type that TypeScript expects; `null` and `false` are allowed in `exports`.

A manifest that is nested too deeply for TypeScript's parser refuses the import too, also one that TypeScript reads only for the module format of the linked file.

**`typeRoots`** stay in the options, because TypeScript can prefer a declaration from there to a JavaScript file of the member. If they lead to the member in one place only, the places give different results, and the import is refused.

**L7a. Misses below a `node_modules` folder.** One rule: a miss at `node_modules/<name>` is allowed only if `<name>` is the linked package through which this import was resolved. Every other miss of a package there refuses the link, whatever is on disk.
- The allowed miss is needed because a supplied preset (#799, #1873) creates such folders in the run's copy, and TypeScript then also asks there for the member. It is safe because the name is in `single`: the lockfile has only that member under the name, so a copy in a nested place such as `packages/app/node_modules/<name>` would be the same member. The folder must be in the importing file's folder or above it, inside the checkout.
- A missing scope folder, such as `node_modules/@acme` for `@acme/foo`, is allowed in the same places. TypeScript asks for it first and then skips everything in it. For the linked name that is safe, because only this name is looked up there. A path that climbs out of the member could name another package in that folder, and this miss would hide it, so the rule relies on the path forms in L7.
- Missing `node_modules` folders and `@types` places are also allowed, because the lockfile has no `@types` package for the name (L7).
- For folders above the checkout, the contract text states an assumption; Trellis doesn't check them.

**L8. What proves a path missing: capture's own decision.**
- The plan gives the driver hints: ignore files, symlinks, and files that capture leaves out. The driver refuses whatever may be hidden by them.
- **A folder is not a file.** For `x_types.gen`, TypeScript first asks for a folder of that name and then finds `x_types.gen.ts`. The rule for file types that capture leaves out applies only to files.
- For `@scope/pkg/`, TypeScript asks for `.ts`, `.d.ts` and so on inside the member. Capture skips dotfiles, so the driver relies on them being missing, and Trellis looks.
- The driver reports every path it relied on, each as `file` or `folder`. A file with that name proves a folder missing, not the reverse. Before the import, Trellis checks each one with the function capture itself uses, and looks in the checkout for anything capture skipped.
- If one fails, the run is repeated once without the table (see "Links and packages in one run"), and the report says why. So the driver's reading of ignore files can cost time, never a wrong target.
- This check is only for paths outside `node_modules`; L7a decides about the others, in the driver. A checkout often has no `node_modules`, so a look at the disk would prove nothing there. If `reliedOn` holds a path below a `node_modules` folder, the check fails.

**L9. Refused means as today:** no target and no claim that something is excluded.

**L10. Ambient declarations** that a linked package brings in apply, as in a real install. One test.

**L11. Versions.** The table is used only with scip-typescript 0.4.0 and TypeScript 5.9.3. The plan checks both. If either differs, there is no table, the command is today's, and the report says so. The driver checks again.

**L12. Plan and freshness.** The setting `typescript.workspaceLinks` holds the table's hash, the lockfile schema, the settings read from `.yarnrc.yml` and the reasons. Table and driver are generated files. All of it is in `planSha256`. `yarn.lock` and manifests are captured, so changing them makes evidence stale. **`.yarnrc.yml` isn't captured, because it can hold access tokens.** Trellis reads only the listed keys at plan time. A change there, in a nested lockfile or `.yarnrc.yml`, or in a member manifest that isn't captured marks nothing as stale; the next plan sees it. Documented limit. `derived_settings_sha256` in `plan.rs` derives the settings without a resolved TypeScript version, so slice 4 must give it the same table inputs. Otherwise manual and automatic runs disagree.

**Limits kept from today:** a captured `declare module "rel*"` stands in for a package that isn't installed. A member's re-export then names that declaration. A direct import does the same today, so there is no rule for it.

**Limit of every scip-typescript run (#2004):** what TypeScript can't resolve can change what it chooses elsewhere.
- *Overloads.* `app` calls `factory()` through a link; `foo` passes it a value from `relay`, whose range L5 doesn't accept; TypeScript picks the overload `Fallback` instead of `Right`, and `who()` gets the wrong target. Both names are unique, so L5b and #1995 can't see it.
- *Lists of fallbacks.* With `"#t": ["other-npm-pkg", "./src/local.ts"]`, TypeScript takes the local file if the package isn't there.
- *Patterns.* A captured `declare module '*.svg'` wins if the installed package that declares the same pattern is missing.

*Measured* on two large public monorepos, run with links and compared with installed dependencies: of about 116,500 calls with a target in the checkout, none led to a different function. About 1,200 of 640,000 other uses did, because of patterns.

*No rule for it.* A rule such as "a link proves nothing if a refused import could change the choice" can't be checked without a full type check, it would have to apply to every run and not only to links, and in these two projects it would have prevented no wrong call.

**Limits that cost the most:** an older npm version of a member in the lockfile blocks that name (L4), and imports that lead to built files under `dist` stay unresolved, because those files aren't captured.

## Acceptance criteria

1. Yarn schemas 6, 8, 9 and 10: an app's call into another member has that member's function as its target.
2. No target: a mapping into `node_modules`, a re-export through such a mapping, a hoisting limit, and a file that an ignore rule hides (after Trellis's check).
3. The `reduceDependency` fixture that redirects one importer gives no pair.
4. A plugin with `afterAllInstalled` doesn't stop the table; the limit is documented.
5. `packageExtensions`: entries for other packages keep the table; one that names a member, as target or as added dependency, and one that can't be read, stop it. Each reason in L1–L7 has a fixture without a pair, and the report names the reason. Among them: an `@types` package for a member in TypeScript, an alias under the name and under its `@types` name, and a name that is only a peer. An unreadable manifest of a member without JavaScript doesn't stop the table.
6. A mapping whose first target is an unignored, missing folder still binds; an ignored one doesn't.
7. Without a workspace-link table, argv, generated settings, any v1 table, output, and package report stay byte-for-byte the same as under #1873; the Trellis-owned driver may change with Trellis, and `planSha256` binds its bytes. With a table that names nothing imported, the output is also the same bytes (shown on another public Yarn workspace with an earlier guard).
8. Another TypeScript or scip-typescript version: as 7, with the reason.
9. With a supplied preset in the root's `node_modules`, a `.js` file of a declared member binds; with another package of that name in the lockfile it doesn't. A member that shares name and version with another captured folder gets no link, also for imports in the root project.
    `x_types.gen` and `index.web` bind to their `.ts` and `.tsx` files; an ignored folder of that name blocks them. `@scope/pkg/` binds like `@scope/pkg` where TypeScript itself resolves it. An existing file doesn't fail the check of a folder. A relied-on path that fails the check leads to one repeat without the table.
10. A changed setting, lockfile or driver changes `planSha256`.
11. A linked package's ambient declaration applies.
12. A run with a table never uses the resident server, and automatic runs follow the waiting times of #2001.
13. `resolutions` for one parent affects only that parent.
14. **L5b, checked before the import; the expected results are Trellis's answers after it:** an entry re-exports from a nested folder with a manifest of its own, and an unrelated folder with a document has the same name, version and path. The run is repeated without links, and the call gets no target. The same with the generic function from L5b, with a constructor, with a call inside the unrelated file, and with a real file whose document stops before the definition. Without the unrelated folder, the call has the right target.
    Both files define the name: no second run, and the call has no proven target, also if the right file has more than 10,000 symbols and the import drops its definition (needs #1995). An unrelated folder that only shares a name and version causes no second run.
15. L5c: a package that only its links make ambiguous has the same documents as without links, also if the ambiguity comes from an outside file that only the discarded attempt read. If a kept package reads TypeScript's library through a link, a later package named `typescript` with that version is skipped with `identity`; without links it runs.
    Made-up names, in Trellis's answers: a linked `keep({ start: f })` with a twin, and a method in an object literal with a twin, cause no second run, and the made-up name neither gives a target nor rules one out.
16. L2: a preset's `paths` that lead into `node_modules`, directly and through a forwarding config, give no link. A preset's `paths` that lead back into the package don't stop links.
17. Links and packages in one run: the authored bytes equal those of a run with links only. After a rejected attempt with a supplied preset and a sibling package, output and package report equal #1873's byte for byte, and the sibling still has its documents.
18. A project with links that nothing imports is still a full batch run (documented cost).
19. A `tsconfig.json` that belongs to no member isn't in the table. Its presence doesn't make the driver refuse the table, and authored projects still use it if their own configuration references it.
20. `#target` with a list in `imports` gets no link: another member first, an outside package first, and the linked member first. A miss of any other name below a `node_modules` folder refuses the link, also in a checkout without that folder.

## Semantic answer version

Slice 4 uses MCP `toolVersion` **97**, assigned for this merge batch. Workspace links can
change imported call targets, without changing the semantic join, database schema **67**,
or native producer version **native-v23**. This version statement does not amend the
ratified workspace-link contract.

## Slice 0: the table's second version

The driver and its command are those of #1873. Table version 2 has all fields of version 1 and one more, `links`, which is `null` if there are no links. With links and no candidates, the driver still runs. All faults in `links` count as a bad table: exit code 2 before any output. Paths follow version 1's rules, lists are sorted and hold each entry once.

`links` holds at most 65,536 entries. Nested ones count: each importer–name pair (including each fallback denial), each name, each path and each line of an ignore file is one. With more, the plan has no links, and the reason is `limit`. The sorted fallback denials are part of plan identity along with the other fields.

| `links` | Type | Meaning |
|---|---|---|
| `typescript` | text | `5.9.3`; another version is a bad table |
| `declared` | importer → name → member | L5; the importer `""` is the root |
| `single` | name → member | names with one package in the lockfile and no `@types` package (L4, L7), also names that no pair declares |
| `rootDeclared` | name → member | names that L6 allows |
| `rootFallbackDenied` | importer → sorted unique names | parent-specific exclusions from L6, computed by the planner; the driver checks the map before root fallback. An importer outside `members` or a name absent from `rootDeclared` is a bad table, refused before output with a diagnostic |
| `mentions` | importer → names | all names in the importer's manifest, for L6 |
| `boundaries` | paths | folders that are projects of their own (L3) |
| `ignore` | list of folder and lines | captured ignore files, as hints (L8). A line over 1,024 characters matches everything, and so does every line once a run has used 200 million matching steps; that refuses links |
| `symlinks`, `notCaptured` | paths | what capture leaves out, as hints (L8) |

| Report, `links` | Type | Meaning |
|---|---|---|
| `bound` | number | imports resolved through a link; the key is project, importing folder, full import text and resolution mode |
| `refusedTotals` | map of reason to number | complete refusal counts from the kept attempts, using the same import key as `bound` |
| `refused` | list of reason, import text, path, number | at most the first 20 sorted samples; each sample's count uses the same key. An import is either bound or refused in one project, but can be both across projects |
| `projectsWithout` | number | projects that L2 leaves out |
| `reliedOn` | list of path and `file` or `folder` | sorted, each once, none below a `node_modules` folder; Trellis checks all of them (L8). At most 262,144 pairs from the attempts that were kept |
| `withoutLinks` | members | packages tried once more without links (L5c) |
| `rejected` | `identity`, `limit` or `null` | `identity`: L5b failed, and the driver stops before the packages. `limit`: one relied-on pair more than allowed; the driver stops there and leaves `reliedOn` empty. Both end with exit code 0 and a complete report |

The report has version 2 if the table has. Trellis runs again without links after a complete report with `rejected`, or after a complete report whose `reliedOn` fails its check. A fatal error or a bad table isn't repeated.

**`configs` with links.** #1873's table lists only the project configs of members. A `tsconfig.json` that belongs to no member, such as one in the root's `scripts/`, stays out, because the driver refuses the whole table otherwise. This needs a test with such a file.

**Fixtures before slices 1 and 2 split:** a checkout with a `tsconfig.json` outside every member, which isn't in `configs`; a valid version 1 table with unchanged output; version 2 with links and no candidates; version 2 with both; a bad version 2 table, refused before any output; a version 2 report with relied-on paths, refusals and counts; one rejected with `identity` and one with `limit`; a lockfile of schema 9.

## Slices

| | Files | Lines without tests | Needs |
|---|---|---|---|
| **0. Contract** | types and fixtures for table version 2, `package_projects.rs` | ~70 | #1873 in main |
| **1. Table** | new `src/producer/yarn_links.rs` | ~480 | 0 frozen |
| **2. Resolution step**, with L5b and L5c | the driver from #1873 | ~205 | 0 frozen |
| **3. Check of relied-on paths** | a small opening in `capture.rs`; `yarn_links.rs` | ~100 | 1 |
| **4. Wiring** and the second run | `plan.rs`, `run.rs`, `resident_use.rs`, record, report, docs | ~170 | 1–3 and #1995 |
| **5. Root `extends` into a member** | `tsconfig.rs` | ~80 | 1 to build, 4 to merge |

Slices 0–4 are one PR. Slice 5 follows in its own. It needs a test that the second run without links also restores today's choice for the root `extends`. Slices 1 and 2 can be built at the same time. The first benefit comes with 4; a repository whose root config extends a workspace package, such as Monorepo A, also needs 5. **In main first:** #1873, and with it #1979 and #1982, and before slice 4 also #1995 (L5b). #1982 matters here too, because linked calls can lead to members whose functions have no definition in the artifact.

## Cost of an edit

Each edit means a full batch run: 41–74 s of CPU for scip-typescript in the two repositories above, and the import on top. #2001 sets how long automatic runs wait.

A later step could use the resident driver. It needs the same table and resolution step there, a full emission whenever the table or a relied-on path changes, and proof that delta and batch output are equal.
