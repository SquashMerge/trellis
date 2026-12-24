# Amendment (#1886): an unnamed function expression is an anonymous function

- **Issue:** [#1886](https://github.com/SquashMerge/trellis/issues/1886)
- **Owner ruling:** follows the owner's decision that the call graph goes through closures ([#1855](https://github.com/SquashMerge/trellis/issues/1855), "Decided"), for a form it could not see
- **Date:** 2026-12-24
- **Ratification:** ratified by the supervisor under the owner's delegation, 2026-12-24
- **Amends:** [Conventions and shared types](../../semantic-evidence/contract-v1.md#conventions-and-shared-types), [#1855 Closures and their functions](../mcp-readonly-pilot-contract/1855-graph-through-closures.md#closures-and-their-functions)

A JavaScript or TypeScript `function` expression without a name, `async` and generator forms
included, is a declaration of kind `anonymousFunction`, as an arrow function is. It owns the
calls and control regions in its body (#801). A `function` expression with a name stays a
`function` declaration of that name.

In #1855, this replaces the sentence that such an expression has no declaration. It is a
**closure** there, so every rule for closures applies: `const load = function () { … }` at
file or class level is the nearest named function of its closure. A name inside such an
expression is local to it, so in #1855's known limit about names inside a class or `function`
without a name, only the class remains.

An unnamed class still has no declaration. The declarations in it, and the calls of its field
initializers, belong to the container around it.

**Known limit.** In `const load = function inner() { … }`, the calls belong to `inner`, and
nothing links `inner` to `load`. Callees of `load` are empty and callers stop at `inner`, and
both answers can falsely say `complete`.

Metrics have a row for such a function, and the function or method around it no longer counts
its calls, branches and tokens. That is the existing rule for a represented nested callable,
so the metrics text and `metrics:v1` don't change.
