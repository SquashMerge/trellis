# Amendment (#2059): `callers` of a JavaScript or TypeScript variable

- **Issue:** [#2059](https://github.com/SquashMerge/trellis/issues/2059)
- **Owner ruling:** requested, for this text
- **Date:** 2026-12-29
- **Ratification:** proposed, not to be merged before the owner approves this text
- **Amends:** [#1966 rows](1966-uses-in-callers.md#rows), [#1972 the reasons](1972-call-list-status.md#the-reasons), [#2016](../contract-v1/2016-const-functions.md#amendment-2016-a-call-to-a-const-that-holds-a-function)

**Uses of a variable.** `callers` now also lists `use` rows for any JavaScript or TypeScript
declaration of kind `variable`, by the rules of #1966. Examples are `const f = () => …` and
`const V = wrap(() => …)`. This replaces #2016's sentence that a `variable` gets none. A row says that
the name at this place means this variable, not that the variable holds a function. Variables in other
languages still get no `use` rows and no `meta.uses`. A destructured name, as in
`const { a, b } = x`, is no declaration in Trellis, so its callers can't be asked for. scip-typescript
doesn't say what the shorthand `{ V }` means where `V` is an imported variable, so that use isn't listed.

**`boundHere`.** A `use` row of a variable is `boundHere` only if its evidence is `fresh` and #2016's
conditions on the variable and its file hold: for a use in another file, those for calls from another
file. Otherwise it is `pointsHere`. #2016's limit about replaced exports applies here too.

For `use` rows of functions and variables alike: a use in a JavaScript file of a declaration in a
TypeScript file is `pointsHere` if #2005 counts the JavaScript file that belongs to the TypeScript
one, because the program may run that file.

**New reason `exportNotFollowed`.** It makes a list of `callers` `listed` if nothing makes it `gaps`.
It means that a JavaScript or TypeScript file exports its own top-level declaration in another value,
for example with `export default wrap(V)` or `module.exports = { run: V }`. Users of that value may not
be listed. A plain `export default V` doesn't count, because the type checker follows it. Nor does an
export by the declaration's own name, such as `module.exports = { V }`: calls through it still have
that name. The reason needs no type checker evidence, has no number, and stands after
`unverifiedInclude` and before `observedOnly`, on every page. It doesn't change `truncated`. If
`paths` leave no file to search, `noFileSelected` takes its place.

Trellis looks only at the text of the declaration's own file, and doesn't recognize every such export.
It also doesn't look for `import('./v')` in other files. So a list can still say `complete` although
such users exist.

`toolVersion` is **99** (previously 98).
