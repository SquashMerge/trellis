# Amendment (#2059): `callers` of a JavaScript or TypeScript variable

- **Issue:** [#2059](https://github.com/SquashMerge/trellis/issues/2059)
- **Owner ruling:** "Yes" to this text (owner, 2026-12-30)
- **Date:** 2026-12-29
- **Ratification:** ratified under the owner's ruling above
- **Amends:** [#1966 rows](1966-uses-in-callers.md#rows), [#1972 the reasons](1972-call-list-status.md#the-reasons), [#2016](../contract-v1/2016-const-functions.md#amendment-2016-a-call-to-a-const-that-holds-a-function)

**Uses of a variable.** `callers` now also lists `use` rows for any JavaScript or TypeScript
declaration of kind `variable`, by the rules of #1966. Examples are `const f = () => …` and
`const V = wrap(() => …)`. This replaces #2016's sentence that a `variable` gets none. A row says that
the name at this place means this variable, not that the variable holds a function. Variables in other
languages still get no `use` rows and no `meta.uses`. A destructured name, as in
`const { a, b } = x`, is no declaration in Trellis, so its callers can't be asked for. scip-typescript
doesn't say what the shorthand `{ V }` means where `V` is an imported variable, so that use isn't listed.

*Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*

**`boundHere`.** A `use` row of a variable is `boundHere` only if its evidence is `fresh` and #2016's
conditions on the variable and its file hold: for a use in another file, those for calls from another
file. Otherwise it is `pointsHere`, also if the variable is only declared, as with `declare const`, or
if its file is too large to check for these conditions. #2016's limit about replaced exports applies
here too.

For every `use` row, not only a variable's: a use in a JavaScript file of a declaration in a
TypeScript file is `pointsHere` if #2005 counts the JavaScript file that belongs to the TypeScript
one, because the program may run that file.

**New reason `exportNotFollowed`.** It makes a list of `callers` `listed` if nothing makes it `gaps`.
It means that a JavaScript or TypeScript file exports its own top-level declaration in a form that
Trellis doesn't follow: with `export default …`, TypeScript's `export = …`, `module.exports = …`,
`module.exports.x = …` or `exports.x = …`, for example `export default wrap(V)` or
`module.exports = { run: V }`. Users of that export may not be listed. A plain `export default V`
doesn't count, nor does an export by the declaration's own name, such as `module.exports = { V }`.
It doesn't count either if the name is only called there, or stands inside a function or a class, as in
`export default lazy(() => V)`. The reason is also given if the file is too large to check for this.
The reason needs no type checker evidence, has no number, and stands after `unverifiedInclude` and
before `observedOnly`, on every page. It doesn't change `truncated`. If `paths` leave no file to
search, `noFileSelected` takes its place.

**Limits.** A list can still say `complete` although users are missing, for example:

- if the declaration goes on through another name, as in `export const B = memo(V)`. That place can be
  listed, but the uses of `B` aren't;
- if an export by the same name is used without a call, as in `handlers.V` or `<Icons.V />`;
- with `ns.default()`, a default-exported class, or `import('./v')` in another file.

`toolVersion` is **99** (previously 98).
