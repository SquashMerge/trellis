# Amendment (#2005): calls between JavaScript and TypeScript, and `new` of a class

- **Issue:** [#2005](https://github.com/SquashMerge/trellis/issues/2005)
- **Owner ruling:** "yes" to this text (owner, 2026-12-27)
- **Date:** 2026-12-27
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [incoming calls](../../mcp-readonly-pilot-contract.md#incoming-calls-syntax-tier), [#724](../../mcp-readonly-pilot-contract.md#amendment-724-callers-bound-elsewhere-and-bounded-graph-spellings), [#994](../../mcp-readonly-pilot-contract.md#amendment-994-incoming-callers-say-what-their-binding-says), [#1856 Explore](1856-references-no-file.md#explore), [#1966 rows](1966-uses-in-callers.md#rows), [#1972 the three states and the reasons](1972-call-list-status.md#the-reasons), [#660 `semanticStatus`](../../mcp-readonly-pilot-contract.md#amendment-660-semanticstatus-on-evidence-answers), [dispatch](../../semantic-evidence/contract-v1.md#dispatch), [rules: roles and constraints](../../rules.md#roles-and-constraints), [Decision 0020, point 6](../../semantic-evidence/decisions/0020-typescript-language.md#decision), [Decision 0012, points 2, 3 and 4](../../semantic-evidence/decisions/0012-incoming-calls-syntax-tier.md#decision)

**JavaScript and TypeScript are one language for calls.** For a JavaScript or TypeScript declaration, `callers`
searches the files of both languages in its source set for calls by the declaration's name. A resolved call from
one language into the other gets its `dispatch` by the same rules as a call within one language. A fresh, exact binding
with a proved `dispatch` counts here, or is left out and counted as proved to go elsewhere. A call by the name that stays in
the list without a proved `dispatch` is unproven, and makes the list `listed` unless another reason makes it `gaps`. The call graph and sequence
diagrams can follow a proved call, and `rules check` can judge it. The other languages are searched one by one, as before.

- `sameNameDeclarations` counts the declarations of that name in both languages, whatever `paths` or the page is.
  The full `scopeCoverage` keeps a row for each language.
- `referenceCoverage` and the producer's calls (`producerCalls`) cover both languages too.
- `semanticStatus` covers the declaration's language, and the other of the two if it has eligible files in the search,
  even without a call on the page.
- For such a declaration, `noFileSelected` means that `paths` leave no file of either language. No use from another
  language can then be listed.
- A call that is in the list, or left out because its current evidence proves another target, isn't repeated as a
  `use` row. A call by another name, such as `g()` after `import { f as g }`, can still be a `use` row under the
  rules of #1966. A `new` by another name isn't listed if the class has its own constructor.
- A `use` row whose target only declares a function or class (see below) is `pointsHere`, not `boundHere`.

**Trellis doesn't count a call as proved in these cases.** The type checker resolves the call and it keeps its target,
but its `dispatch` is `unknown`:

- The target only declares a function or class: it is in a `.d.ts`, `.d.mts` or `.d.cts` file, is a function or method
  without a body, or is written with `declare` or inside `declare namespace` or `declare global`. In a TypeScript file with the
  text `declare` in it, a declaration that is wholly or partly inside a part that Trellis's parser can't read counts as one too.
  An unreadable part that lies within the declaration but does not cover its whole span, such as one in a function body, does not by itself
  make the declaration declaration-only.
- The call is in a JavaScript file, the target in a TypeScript file, and Trellis has indexed the JavaScript file that belongs to
  it: `.js` for `.ts` or `.tsx`, `.mjs` for `.mts`, `.cjs` for `.cts`. The call may run that file; Trellis doesn't
  decide which one runs. A file that isn't indexed doesn't count, such as a `.jsx` file, an ignored one or one in `dist/`. Calls from
  TypeScript aren't affected.
  *Amended by [#2060: `.jsx` files are indexed](../0020-typescript-language/2060-index-jsx.md).*

In the second case, the JavaScript file counts if it is in the source that the answer is for, or in one that the evidence was made
from: the batch's capture and, for a caller that a delta inherits, also the full base's. So removing it doesn't turn older evidence into
proof, neither while evidence is catching up nor after a delta. If the file was there only for a while and is in none of these
versions, the existing proof can apply again.

Such a binding keeps its declared target, and the call graph and sequence diagrams stop at the call but can show
that target. While evidence is catching up, they can show a pending call without a target instead. `callers` lists the call as
unproven if its name matches, and doesn't count it as proved to go elsewhere. The binding alone can't decide a rule about calls.

Limit: Trellis checks only for the indexed JavaScript file in the same directory, with the same base name and a suffix listed above. If the
type checker picks a TypeScript target and the program runs JavaScript elsewhere, Trellis can count the call as proved to go to the
TypeScript target. Examples: `foo.js` beside `foo/index.ts`, or a package whose `types` name `src/index.ts` and whose `main` names
`lib/index.js`. The call can then be missing from the callers of the JavaScript function, although the status is `complete`, and a rule about
either function can give the wrong answer.

**`new X()` is a call of class `X`.** In JavaScript and TypeScript, that also holds when the type checker resolves
the call to the constructor written in `X`. `callers` of the class counts such a call as proved if its binding
is fresh and exact and its `dispatch` is `constructor`, and a rule whose role selects the class finds it. The constructor has to be
an instance constructor directly in exactly this class. A role that selects the constructor still matches only that declaration.

- A class that inherits its constructor counts for itself, not for its base class.
- A static method named `constructor`, or a variable that holds a class, doesn't stand for the class.
- If the type checker names several candidates, for example with overloads, the call stays unproven.
- `callers` of the constructor itself doesn't find these calls by name yet (#2006). Ask for the callers of the class.
  *Replaced by [#2006: `callers` of a constructor](2006-callers-of-a-constructor.md).*
- Limit: Trellis doesn't recognize a constructor whose name is in quotes, `"constructor"() {}`. A call that creates
  such an object can be missing from a `complete` list, and a rule that forbids calls of the class can say `conforms`.
  *Amended by [#2116: `callers` lists the uses of every declaration](2116-uses-of-every-declaration.md).*

**Existing indexes.** The index schema is now 67, so an older index is built again.

`toolVersion` is **93** (previously 92).
