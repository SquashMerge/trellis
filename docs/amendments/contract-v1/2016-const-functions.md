# Amendment (#2016): a call to a `const` that holds a function

- **Issue:** [#2016](https://github.com/SquashMerge/trellis/issues/2016)
- **Owner ruling:** "yes, approve both" to this text (owner, 2026-12-27); the corrected call-list paragraph was approved with "yes, approve the corrected text for 2016" (owner, 2026-12-28)
- **Date:** 2026-12-28
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [Dispatch](../../semantic-evidence/contract-v1.md#dispatch), [Durable anchors](../../semantic-evidence/contract-v1.md#durable-anchors), [Decision 0020](../../semantic-evidence/decisions/0020-typescript-language.md#decision), [#1855 Call lists and Explore](../mcp-readonly-pilot-contract/1855-graph-through-closures.md#call-lists-and-explore), [Sequence participants (#522)](../../sequence-slice-contract.md#participants-expansion-and-incidental-calls-522), [Decision 0021](../../semantic-evidence/decisions/0021-shared-semantic-payloads.md#decision)
- **Version:** `toolVersion` is **95** (previously 94)

**In short.** Trellis can now count a plain JavaScript or TypeScript call as proved (`dispatch: direct`) when its evidence identifies one eligible `const` holding a function, such as `const f = () => …`. That can include a call from another file. If the call goes through an export and code replaces that export, Trellis can still count the call as proved for the original function even though another one runs. Then a list of callers can say `complete` without that call, and a rule can give the wrong answer.

**The rule.** In JavaScript and TypeScript, a measured plain call such as `f()` or `f?.()` can have `dispatch: direct` if its settled binding joins exactly and resolves to one internal target, and that target is a native `variable` declared with `const` that meets both conditions:

- It has a simple identifier and counts as file level under the closure ownership rule in #1855 and #1886, with namespaces excluded. For example, `(function () { const f = () => …; f(); })()` counts: #1886 looks past that unnamed `function`, but not past an arrow function or a variable or field that holds the unnamed function.
- Trellis recognizes the entire initializer as an arrow function or a `function` expression without a name, as in `const f = () => …`, `const f: Handler = async () => …` or `const f = function () { … }`.

The lexical `const` binding cannot be reassigned, and reading it before initialization throws. A call that goes through an export can behave differently, as described below. The other requirements for `direct`, including #2005's declaration-only and JavaScript/TypeScript twin checks, still apply. The rules for `new` do not change (#2006).

**These calls stay unproven under this rule.** An exact resolved binding keeps its declared target but does not gain `direct` dispatch:

- calls to a `let`, a `var`, or a declaration-only `const` such as `declare const f`;
- calls to a `const` with a wrapper, a choice, another name, or a named `function` expression as its initializer;
- calls to a `const` when parentheses, a cast or a comment between `=` and the function prevent Trellis from recognizing the function as the entire initializer;
- calls to other locals, destructured bindings, object properties, class fields or declarations in a namespace; and member calls such as `x.f()`. TypeScript can lower an exported namespace variable to a replaceable property;
- calls from another file if the target file has no file-level `export` statement or declaration. The export need not name this `const`. The check covers a known case where TypeScript treats separate scripts as sharing a global scope and names the other script's declaration, even for a call written next to its own declaration;
- calls from another file if the captured target file contains the literal text `exports` anywhere, including in a comment or string. The same text check also leaves a call in the target file unproven if the variable is declared directly with `export`, as in `export const f`. An export list such as `export { f }` is not that declaration form.

A settled binding with several distinct candidates stays `ambiguous`; an unresolved binding does not gain a target.

**After an edit.** A call from another file cannot keep `direct` under this rule while the target file's bytes at the selected revision differ from the bytes in the capture that supplied the call's binding. This applies during catch-up, rejoin, stored-payload reuse and delta inheritance, even if the variable keeps the same syntax ID. The call can be proved again with eligible evidence from a capture of the new text, or with the earlier evidence if the file returns to the exact captured bytes and the other requirements still hold. This is the target-text rule used for capture-bound direct method calls (#557, #1279).

This limits the existing Dispatch rule for retaining a captured classification. It applies equally to a classification reused through a stored payload under Decision 0021.

**Limit: a replaced export.** The literal `exports` check is a filter. Passing it does not establish that an export is unchanged. Code can replace the export in another file, through a re-export, when a test substitutes a module, or through a spelling the check misses, such as `module["expor\u0074s"]`. A file that imports or requires itself can also call a replaced export, even if the original variable is not declared with `export`. In these cases Trellis can count a call as proved for the original declaration even when the call runs a different function. The actual target's caller list can omit the call and still say `complete`; a rule about calls can also give the wrong answer.

Calls through a module's exports already have this limit for ordinary `function` declarations. A `const` declared with `export` has an additional same-file case: when emitting CommonJS, TypeScript can turn a plain `f()` into a call through `exports.f` even though the source uses the declaration's own name. Replacing that property can change which function this call runs. The corresponding lexical call to an ordinary function declaration does not read its export property.

**What this changes in answers.** For a measured call by the declaration's name with a fresh, exact, proved binding to this variable, `callers` counts the call in `boundSites`. For another declaration of the same name, the search leaves such a call out when the binding proves it goes elsewhere and counts it in `boundElsewhereOmitted`. A `variable` still gets no `use` rows under #1966, so a call by another name, such as `g()` after `import { f as g }`, is not in its `callers` list. The whole-list status still follows #1972.

*Amended by [#2059: `callers` of a JavaScript or TypeScript variable](../mcp-readonly-pilot-contract/2059-variable-uses.md).*

Under the usual limits, Explore's `callees` for the variable lists the calls in its closure, by #1855's rules. The step from the variable to the closure is not itself a call. `trellis query` can follow a proved call to the variable, but it doesn't go on from a variable or a function into the closures inside it. `rules check` can use the proved binding to judge a rule about calls. For a shown call with a fresh, exact, proved binding, Sequence can show the variable as a participant; it does not expand the closure body.

**What the index stores.** A measured JavaScript or TypeScript `variable` declared with `const` includes the written `const` keyword in `Header.modifiers`, in source order. The witness is the keyword of the lexical declaration that immediately contains the declarator. This one witness may be outside the variable's range; in `const a = …, b = …` both declarators use the same token. The variable's range, syntax ID, kind and call ownership are unchanged. This changes native evidence, so the native version increases and older derived indexes are rebuilt.
