# Amendment (#1872): a rule's calls include those in closures

- **Issue:** [#1872](https://github.com/SquashMerge/trellis/issues/1872)
- **Owner ruling:** The owner approved this text as written, with choices A, B and C and the known limit (recorded on [#1872](https://github.com/SquashMerge/trellis/issues/1872#issuecomment-8045017122)).
- **Date:** 2026-12-24
- **Ratification:** Ratified by the owner on 2026-12-24.
- **Amends:** [Roles and constraints](../../rules.md#roles-and-constraints)

The definition of the nearest named function is
[#1855's](../mcp-readonly-pilot-contract/1855-graph-through-closures.md).
`toolVersion` is **88** (previously 87, #1863).

## Which calls count

- The measured calls of a function, method or constructor are its own and those of every closure whose nearest named function it is, closures in closures included.
- A JavaScript, TypeScript or Python closure that is the whole value of a file- or class-level name (`const load = () => …`) belongs to that name, as #1855 defines it, with its known limits.
- A named function written in a function or in a closure keeps its own calls and those of its closures; they are not the outer function's.
- So one forbidden call in a closure deviates, and one call there without a fresh binding keeps the constraint `unknown` with `call_binding_incomplete`.
- The evidence keeps its shape. A closure's `call` row, and the `semanticBinding` row of a projected binding, have the closure's ID in `syntaxId`, so it differs from the instance's target; `range` is the call's own.
- Layer and access rules judge each call site by its file, so they already see a call in a closure. A rules diff compares two checks, so it reports a call added in a closure as the check does.

## A required call

`require` conforms with one counted call, also when that call is in a closure. This proves that the call is written there, not that it runs, as for a call in a branch.

## One instance for one call

A role does not select a closure whose calls count for another declaration it selects, so one call gives one instance. An exception that names such a closure's `sid` no longer matches.

## No named function

A closure with no named function around it counts for its innermost enclosing `module`, `namespace`, `type` or `implementation`: the executable container that would own the call without the closure (#801).

## Known limit

A constraint judges only the calls that count for the selected declaration. A class does not have its methods' calls. A field, a variable or a Rust `static` owns no calls, so it conforms to a forbidden call although its initializer, or a closure in it, makes that call, unless the closure is its whole value as above. Select the functions, or select by path, to check those calls. [#1882](https://github.com/SquashMerge/trellis/issues/1882) asks whether this should change.
