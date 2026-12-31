# Amendment (#2116): `callers` lists the uses of every declaration

- **Issue:** [#2116](https://github.com/SquashMerge/trellis/issues/2116)
- **Owner ruling:** *(open)*
- **Date:** 2026-12-31
- **Ratification:** proposed, for the owner's approval
- **Amends:** [#1966 rows](1966-uses-in-callers.md#rows), [#1966 what stays the same](1966-uses-in-callers.md#what-stays-the-same), [#1972 the reasons](1972-call-list-status.md#the-reasons), [#1972 where it is](1972-call-list-status.md#where-it-is), [#2059](2059-variable-uses.md#amendment-2059-callers-of-a-javascript-or-typescript-variable)

**Uses of every declaration.** `callers` now lists `use` rows for every declaration except a closure, in all languages, by the rules of #1966: also for a type, a field, a constant or a module. Until now, only functions, methods, constructors and JavaScript/TypeScript variables had them.

**What can be `complete`.** Only the list of a function, a method, a constructor, or a `const` that holds a function (#2016). For these, `complete` is still only about calls. A getter or setter doesn't count as a method here, because reading or setting a property isn't a call.

Calls alone say too little about anything else, so its list is never `complete`, even if every call in it is proved. Its status and reasons also speak for the uses, and `completeness.scope` says `callsAndUses` instead of `nativeCalls`. It always has one of two new reasons:

- **`usesNotChecked`** makes the list `gaps`. It is there whenever `uses` has `filesNotChecked`, `notFresh` or `notListed`.
- **`unresolvedUses`** makes it `listed`, if nothing else makes it `gaps`. It is there otherwise: a use can be missing because the type checker didn't resolve or report it, or because Trellis couldn't match it to this declaration.

## Details

- **Which declarations.** The `const` has to meet #2016's two conditions on the variable. #2016's checks of its file, for an `export` and for the text `exports`, don't matter here. A getter or setter is a JavaScript or TypeScript method with `get` or `set`. Trellis doesn't recognize other languages' forms, such as Python's `@property`: they count as methods. A closure keeps `closureTarget` and the scope `nativeCalls`.
- **Rows.** `bindingMatch` stays as it is for functions, methods (also getters and setters), constructors and JavaScript/TypeScript variables. For any other declaration it is always `pointsHere`.
- **The reasons** have no number of their own and are on every page. `usesNotChecked` stands after `constructorCalls` and before `basisNotPinned`, `unresolvedUses` after `exportNotFollowed` and before `observedOnly`. If `paths` leave no file to search, `noFileSelected` takes the place of both; the scope stays `callsAndUses`.
- **The marker** `list` has the same `scope` and `status` as `completeness`. It stays on the page's first native or producer call, so a page with only `use` rows has none.
- **Unchanged:** the numbers in `completeness`, its `limits` and `truncated` are still only about calls. `truncated` stays false when only `use` rows follow. The fields of `uses` keep their meaning.
- **Replaced:** #1966's limit to functions, methods and constructors, and its rule that `completeness` describes only native calls; #1972's rules that the status is only about native calls, that `scope` is always `nativeCalls` and that `use` rows are never part of the summary; and #2059's sentence that variables in other languages get no `use` rows and no `meta.uses`. #2059's examples of lists that can still say `complete` now hold only for declarations whose list can be `complete`, so no longer for a class.

`toolVersion` is **101** (previously 100).
