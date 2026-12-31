# Amendment (#2116): `callers` lists the uses of every declaration

- **Issue:** [#2116](https://github.com/SquashMerge/trellis/issues/2116)
- **Owner ruling:** *(open)*
- **Date:** 2026-12-31
- **Ratification:** proposed, for the owner's approval
- **Amends:** [#1966 rows](1966-uses-in-callers.md#rows), [#1966 what stays the same](1966-uses-in-callers.md#what-stays-the-same), [#1790 the marker](1790-list-status-on-first-row.md#the-marker), [#1972 the reasons](1972-call-list-status.md#the-reasons), [#1972 where it is](1972-call-list-status.md#where-it-is), [#2005](2005-callers-js-ts.md#amendment-2005-calls-between-javascript-and-typescript-and-new-of-a-class), [#2059](2059-variable-uses.md#amendment-2059-callers-of-a-javascript-or-typescript-variable)

**Uses of every declaration.** `callers` now lists `use` rows for every declaration except a closure, in all languages, by the rules of #1966: also for a type, a field, a constant or a module. Until now, only functions, methods, constructors and JavaScript/TypeScript variables had them.

**What can be `complete`.** Only the list of a declaration that Trellis can search for by name and that is used by a call: a function, a method, a constructor, or a `const` that holds a function (#2016). For these, `complete` is still only about calls.

Calls found by name say too little about anything else, so its list is never `complete`, even if every call in it is proved. Its status and reasons also speak for the uses, and `completeness.scope` says `callsAndUses` instead of `nativeCalls`. It always has one of two new reasons:

- **`usesNotChecked`** makes the list `gaps`. It is there whenever `uses` has `filesNotChecked`, `notFresh` or `notListed`.
- **`unresolvedUses`** makes it `listed`, if nothing else makes it `gaps`. It is there otherwise: a use can be missing because the type checker didn't resolve or report it, or because Trellis couldn't match it to this declaration.

## Details

- **Not searchable by name:** a function or method for which Trellis stores no name, such as `[Symbol.iterator]() {}`, `"foo-bar"() {}`, `#run() {}` or a nameless `export default function` in a `.d.ts` file.
- **Not used by a call:** a getter or setter, which is a JavaScript or TypeScript method with `get` or `set`. Trellis doesn't recognize similar forms in other languages, such as Python's `@property` or the elements of a Java `@interface`. They count as methods, so their list can say `complete` although uses without a call exist.
- **A `const`** has to meet #2016's two conditions on the variable. #2016's checks of its file, for an `export` and for the text `exports`, don't matter here.
- **A closure** keeps `closureTarget` and the scope `nativeCalls`.
- **`bindingMatch` of `use` rows** stays as it is for functions, methods, constructors and JavaScript/TypeScript variables, also for those whose list can't be `complete`. For any other declaration, it is always `pointsHere`. Rows of calls don't change.
- **The reasons** have no number of their own and are on every page. `usesNotChecked` stands after `constructorCalls` and before `basisNotPinned`, `unresolvedUses` after `exportNotFollowed` and before `observedOnly`. If `paths` leave no file to search, `noFileSelected` takes the place of both; the scope stays `callsAndUses`.
- **The marker** `list` has the same `scope` and `status` as `completeness`. It stays on the page's first native or producer call, so a page with only `use` rows has none.
- **Unchanged:** the numbers in `completeness`, its `limits` and `truncated` are still only about calls. `truncated` stays false when only `use` rows follow. The fields of `uses` keep their meaning.
- **Replaced:**
  - #1966's limit to functions, methods and constructors, and its rule that `completeness` describes only native calls;
  - #1972's rules that the status is only about native calls and that `use` rows are never part of the summary;
  - #1790's and #1972's rule that `scope` is always `nativeCalls`;
  - #2059's sentence that variables in other languages get no `use` rows and no `meta.uses`;
  - what #2005 and #2059 say about a `complete` list of a class: it can't be `complete` anymore. #2005's limit for rules stays. #2059's other examples hold only for lists that can be `complete`.

`toolVersion` is **101** (previously 100).
