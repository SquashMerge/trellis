# Amendment (#2006): `callers` of a constructor

- **Issue:** [#2006](https://github.com/SquashMerge/trellis/issues/2006)
- **Owner ruling:** "yes" to this text (owner, 2026-12-27)
- **Date:** 2026-12-27
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [incoming calls](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier), [#724](../../mcp-readonly-pilot-contract.md#amendment-724-callers-bound-elsewhere-and-bounded-graph-spellings), [#994](../../mcp-readonly-pilot-contract.md#amendment-994-incoming-callers-say-what-their-binding-says), [#1684 `referenceCoverage`](1684-producer-references-in-native-gaps.md#reference-coverage), [#1744 callers that point elsewhere](1744-explore-parity.md#callers-and-callees), [#1795 the text check](1795-textual-completeness.md#amendment-1795-a-textual-status-for-incoming-calls), [#1856 Explore](1856-references-no-file.md#explore), [#1946 unproven callers](1946-unproven-bindings.md#amendment-1946-unproven-callers-are-split-by-what-their-bindings-say), [#1966 rows](1966-uses-in-callers.md#rows), [#1966 what stays the same](1966-uses-in-callers.md#what-stays-the-same), [#1972 the three states](1972-call-list-status.md#the-three-words), [#1972 the reasons](1972-call-list-status.md#the-reasons), [#1972 the order of `callers`](1972-call-list-status.md#the-order-of-callers), [#2005 `new X()`](2005-callers-js-ts.md#amendment-2005-calls-between-javascript-and-typescript-and-new-of-a-class), [Decision 0012, points 2 and 3](../../semantic-evidence/decisions/0012-incoming-calls-syntax-tier.md#decision)

This replaces the whole bullet of #2005 on finding the calls of a constructor.

**`callers` of a constructor.** For an instance constructor of a named class in JavaScript or TypeScript, `callers` also
searches for `new` calls by the name of the class that directly contains it, such as `new X()`. `sameNameDeclarations` then
counts the declarations of either name. If Trellis can't tell whether a call by the class's name is a `new` call, it lists the call as
unproven, unless a fresh binding proves that it goes elsewhere. A call is proved only by a fresh, exact binding to this constructor with the `dispatch` `constructor`. These calls
are listed as unproven too:

- a call with a fresh binding that Trellis can match to the class or to another constructor directly in that class. It is
  `pointsHere` and counts in `unprovenBindings.pointsHere`;
- a call named `constructor` that is or could be a `new` call, such as `new this.constructor()`, if its binding names only a property
  or something external. Such a binding doesn't say which class the property holds, so the call is `noTarget`. Here, `noTarget`
  means that the class isn't known. The row can still show the binding to the property.

A method named `constructor` that is static, or is in an object or an interface, is searched like any other method.

These calls can be missing even when the status is `complete`:

- `super(…)`, `new this()`, and JSX such as `<X />`;
- calls without a name that Trellis measures, such as `new (X)()`;
- calls written with a different name, such as `new A()` after `const A = class B { … }`. Trellis doesn't follow variables or
  aliases to add names to the search;
- calls of classes that inherit the constructor. If such a subclass has the same name, a fresh binding that finds the subclass, with the
  `dispatch` `constructor`, makes the call count in `boundElsewhereOmitted`, although it runs this constructor.

**When Trellis can't search for the calls that create an object,** the status is `gaps`, with the reason `constructorCalls`. That is so for:

- an instance constructor in JavaScript or TypeScript whose own class has no name or can't be determined. The name of a
  variable or class around it isn't used;
- `__init__` or `__new__` in a Python class's own scope, because a binding of `X()` to the class doesn't show which of them runs;
- a Java class, record or interface (`new X() { … }`), or a constructor written in Java, also in an enum. Trellis doesn't record the name in `new X()`, and
  doesn't search for `this(…)`, `super(…)` or the initialization of enum constants. If it can't tell what kind of Java type it is, it gives the reason too.

Calls that are found by name, such as `super().__init__()`, are still listed. The reason has no number and stands after
`closureTarget` and before `basisNotPinned`, on every page. It doesn't change `truncated`. If `paths` leave no file to
search, `noFileSelected` takes its place; other reasons stay.

`toolVersion` stays **93**, which no release has yet.
