# File → method → sequence workflow

Trellis's **Sequence** tab turns any indexed function or method (JavaScript, TypeScript, Rust, Java, or Python) into a source-linked static sequence diagram built from cached indexed source and measured call sites. It never runs your code.

## Open a sequence diagram

- In **Diagrams › Sequence**, pick a method from **Most complex methods** or expand a file in the file tree and select a method beneath it.
- In **Files**, hover or focus an indexed callable in cached source and choose **Sequence**, or click a method in **Classes**.
- Select any call, control frame, or boundary in the diagram to inspect its evidence in the **Inspector**, then open its cached source explicitly.

## Compact defaults and filtering

Sequence opens in one of two compact views. Both leave steps out; **Show all steps** brings them back. Switching views never changes the evidence.

- **Interactions** is the default when the method has [semantic evidence](producers.md) and at least one shown call. It draws only calls with an exact target in another column, with their returns and the loops and branches around them. Calls inside one column and calls without an exact target are not drawn; the status line counts the steps it hides. When no call crosses a column, it draws no diagram and says why.
- **Calls-first** is the default without semantic evidence. It shows admitted calls with their branch, alternative, loop, and try/catch scope, concise unknown boundaries, and early-exit context. Notes use compact rows, and continuation guards without an alternative use a labelled conditional rail. Other branches, loops, and alternatives keep their frames; presentation never turns a conditional call into an unconditional one.
- **Hidden incidental calls:** external library calls, name-matched logging calls (such as `logger.info`, `console.log`, Rust `info!`), and semantically verified trivial field accessors are hidden by default. Calls that may return early always stay visible.
- **Show all steps:** **Show all steps** restores full labels, frames, standalone writes, bindings, return-value text, deferred nested definitions, and incidental calls. **Show interactions** or **Show calls** returns to the compact view.
- **Method lists:** every indexed function and method stays listed, including accessors and zero-call functions. A zero-call diagram does not mean a method has no behavior (validation, computation, and state mutations can occur without calls).

## Bounds and what Sequence does not prove

- **Static possible paths, not a runtime trace:** source order is lexical, not guaranteed execution or concurrency order. Drawn paths may never run, and dynamic calls may have targets Sequence cannot show.
- **Explicit boundaries:** a nested function declaration is not a call. A callback passed to a call gets its own block only when its body holds an interaction or a matched HTTP call; when and how often it runs is unknown. Other callbacks, unresolved callees, unsupported control constructs, complex loop transfers, and Rust macros remain explicit source-linked boundaries.
- **HTTP calls between apps** are matched by method and path. The arrow shows its confidence and is not proof that the request is sent.
- **Bounds:** at most **200 shown steps** (150 of the method itself, 50 kept for the bodies of the functions it calls), 2,000 steps of internal work, **20 participants**, and **depth 24**. Interactions instead draws at most **200 arrows**, counted after filtering (#663). A view that reaches a bound says so, and **Show all steps** cannot bring back what a bound left out.

## See also

- [Rust support](rust-support.md) and [Java and Python support](java-python-support.md)
- [Navigate from source and class members](member-navigation.md)
- [Sequence slice contract](sequence-slice-contract.md) and [Quiet diagram contract](quiet-diagram-contract.md)
