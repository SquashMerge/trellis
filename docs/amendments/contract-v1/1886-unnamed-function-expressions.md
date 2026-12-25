# Amendment (#1886): an unnamed function expression is an anonymous function

- **Issue:** [#1886](https://github.com/SquashMerge/trellis/issues/1886)
- **Owner ruling:** follows the owner's decision that the call graph goes through closures ([#1855](https://github.com/SquashMerge/trellis/issues/1855), "Decided"), for a form it could not see
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [Conventions and shared types](../../semantic-evidence/contract-v1.md#conventions-and-shared-types), [Durable anchors](../../semantic-evidence/contract-v1.md#durable-anchors), [#1855 Closures and their functions](../mcp-readonly-pilot-contract/1855-graph-through-closures.md#closures-and-their-functions), [#593 Stable declaration lookup keys](../../mcp-readonly-pilot-contract.md#amendment-593-stable-declaration-lookup-keys), [#1584 Applicability and defaults](../mcp-readonly-pilot-contract/1584-explore.md#applicability-and-defaults), [#785 Classified reference evidence](../../rules.md#classified-reference-evidence-785), [Files outline](../../files-view.md#cached-file-catalog-and-all-symbol-outline)

`toolVersion` is **89** (previously 88, #1872).

From native-v22, a JavaScript or TypeScript `function` expression without a name, `async` and
generator forms included, is a declaration of kind `anonymousFunction`, as an arrow function
is. It owns the calls and control regions in its body (#801). The function of
`export default function () {}` is one too. A `function` expression with a name stays a
`function` declaration of that name.

The header of an unnamed `function` expression has its written `function` keyword in
`modifiers`; an arrow function's doesn't.

In #1855, this replaces the sentence that such an expression has no declaration. It is a
**closure** there, so every rule for closures applies: `const load = function () { … }` at
file or class level is the nearest named function of its closure.

Such an expression doesn't stop a name in it from counting as a file-level name: `load` in
`(function () { const load = () => … })()` does. Anything else around the name that hides it
still does: a named function, an arrow function, or a variable or field whose value the
expression is in.

An unnamed class still has no declaration. The declarations in it, and the calls of its field
initializers, belong to the container around it.

## What stays as it was

What names, lists or finds the code in an unnamed `function` expression looks past it:

- **Lookup keys (#593).** An unnamed `function` expression is left out of a lookup key, so every
  name in it keeps the key it had. An arrow function still leaves the names in it without a key
  (#1894).
- **Explore's top-level declarations (#1584).** Those of a directory, layer or app include what is
  directly in an unnamed `function` expression around top-level code, and not the expression
  itself. The list of a single file has a row for the expression, like any declaration.
- **Files outline.** It lists the types and callables in such an expression where the expression
  is.
- **Callers.** The `caller` of an HTTP request and of a rule's evidence, for a call in such an
  expression, is that of a call written directly around it. `trellis_incoming_calls` names the
  expression as it does any closure: `callerDisplayKey` is the expression's, and in compact
  rows `callerLookupKey` is the key of its nearest named function (#1852).
- **Reference sites (#785).** The `owner` and `ownerSyntaxId` of a site, and the declaration that
  a grouped rules explanation counts it for, skip such an expression. The producer rows of
  the call and reference lists keep the measured `ownerSyntaxId`, which is the expression's.

An arrow function still leaves the names in it without a key and out of the lists and the
outline, and the calls in it without a `caller`.

`displayKey`, a label and never a target, does change. It names every unnamed ancestor, so a
function `init` in an unnamed `function` around `a.js`'s top-level code goes from `a.js#init` to
`a.js#anonymousFunction@0.init`.

## Limits

**Known limits.** In `const load = function inner() { … }`, the calls belong to `inner`, and
nothing links `inner` to `load`. Callees of `load` are empty and callers stop at `inner`, and
both answers can falsely say `complete`.

A closure that is a class field's value inside a function belongs to that function, not to the
field. So a caller graph through it leaves out calls of the field, and can still say `complete`.
In `const api = function () { class B { load = () => target(); } return new B(); }`, callers of
`target` lead to `api` and not to those who call `b.load()`.

A name in an unnamed function that no other name is around counts as a file-level name, as it
did before. So in `export default function () { const load = () => target(); return load; }`,
in a function assigned to a prototype and in a top-level callback, callers of `target` can end
at `load` with `partial: false`, though other code can call the function that `load` holds.

Metrics have a row for such a function, and the function or method around it no longer counts
its calls, branches and tokens. That is the existing rule for a represented nested callable,
so the metrics text and `metrics:v1` don't change.
