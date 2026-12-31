# Amendment (#2060): `.jsx` files are indexed

- **Issue:** [#2060](https://github.com/SquashMerge/trellis/issues/2060)
- **Owner ruling:** "yes" to this text (owner, 2026-12-29)
- **Date:** 2026-12-29
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [Decision 0020, point 1](../../semantic-evidence/decisions/0020-typescript-language.md#decision), [T05 the walker's extensions](../../local-topology.md#t05--watch-capture-reassembly-and-publication), [#1565](../local-topology/1565-walker-typescript-extensions.md#amendment-1565-the-walkers-extensions-include-typescript), [#2005](../mcp-readonly-pilot-contract/2005-callers-js-ts.md#amendment-2005-calls-between-javascript-and-typescript-and-new-of-a-class), [class diagrams](../../class-diagram-contract.md#class-diagram-slice), [routes and calls in the Architecture view](../../architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788), [grammar limits of JavaScript and TypeScript](../../semantic-evidence/contract-v1.md#typescript-amendment-683-decision-0020)

**`.jsx` files are indexed.** Their language is `javascript`, like `.js`, `.mjs` and `.cjs`. This replaces "`.jsx` stays unindexed" in
Decision 0020 and in #1565, the extension list there, and the example of a `.jsx` file in #2005. What holds for `.js` files holds for
them: calls, uses, imports, routes (also of Next.js), rules, class diagrams and type checker evidence.

**Imports.** `./x` and a folder's `index` can also name a `.jsx` file, which ranks like a `.js` file. `./x.jsx` names `x.jsx`, `x.tsx`,
`x.ts` or `x.d.ts`. As before, implementation files in the importer's language come first, then those in the other of the two languages, then
declaration files. Two files of equal rank, such as `x.js` and `x.jsx` for `./x`, are ambiguous.

**A JavaScript file beside a TypeScript one (#2005).** `x.jsx`, like `x.js`, counts as the JavaScript file that belongs to `x.ts` or
`x.tsx`. If it is indexed, a JavaScript call that the type checker resolves into the TypeScript file isn't proved. The type checker
picks the TypeScript file even for an import of `./x.jsx`, but the program may run `x.jsx`.

**Limit.** If two or more of `x.js`, `x.jsx`, `x.ts` and `x.tsx` are side by side, the program may run another one than the type checker
picks. Trellis takes the proof away only from a JavaScript call into a TypeScript file with an indexed `x.js` or `x.jsx` beside it. Any other call can count as proved for the file
that the type checker picks, and be missing from the callers of the file that runs, although the status is `complete`.

**Without type checker evidence.** The type checker reads `.jsx` files only if the project allows JavaScript, for example with `allowJs`.
Otherwise a call in a `.jsx` file by the function's own name is listed as unproven, and the file counts in `filesNotChecked`. As
in a `.js` file, a call by another name or an element such as `<View />` isn't listed then, and the status can still be `complete`.

**Existing indexes.** The index schema is now 68, so an older index is built again.

`toolVersion` is **99** (previously 98).
