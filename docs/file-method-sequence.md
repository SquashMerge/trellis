# File → method → sequence workflow

Trellis's **Sequence** tab turns any indexed function or method (JavaScript, TypeScript, Rust, Java, or Python) into a source-linked static sequence diagram built from cached indexed source and measured call sites. It never runs your code.

## Open a sequence diagram

- In **Diagrams › Sequence**, pick a method from **Most complex methods** or expand a file in the file tree and select a method beneath it.
- In **Files**, hover or focus an indexed callable in cached source and choose **Sequence**, or click a method in **Classes**.
- Select any call, control frame, or boundary in the diagram to inspect its evidence in the **Inspector**, then open its cached source explicitly.

## Compact defaults and filtering

Sequence separates a compact default display from the full cached evidence; no native extraction, API payload, source snapshot, or resolution claim changes when toggling views:

- **Calls-first default:** shows admitted calls with their branch, alternative, loop, and try/catch scope, concise unknown boundaries, and early-exit context. Notes use compact rows, and continuation guards without an alternative use a labelled conditional rail. Other branches, loops, and alternatives keep their frames; presentation never turns a conditional call into an unconditional one.
- **Hidden incidental calls:** external library calls, name-matched logging calls (such as `logger.info`, `console.log`, Rust `info!`), and semantically verified trivial field accessors are hidden by default. Calls that may return early always stay visible.
- **Show all steps / Show calls:** **Show all steps** restores full labels, frames, standalone writes, bindings, return-value text, deferred nested definitions, and incidental calls. **Show calls** returns to the calls-first view.
- **Method lists:** every indexed function and method stays listed, including accessors and zero-call functions. A zero-call diagram does not mean a method has no behavior (validation, computation, and state mutations can occur without calls).

## Bounds and what Sequence does not prove

- **Static possible paths, not a runtime trace:** source order is lexical, not guaranteed execution or concurrency order. Drawn paths may never run, and dynamic calls may have targets Sequence cannot show.
- **Explicit boundaries:** callbacks and nested function declarations are not calls; unresolved callees, unsupported control constructs, complex loop transfers, and Rust macros remain explicit source-linked boundaries.
- **Server and rendering bounds:** Sequence construction is bounded to **200 steps** (2,000 steps of internal work), **20 participants**, and **depth 24**, with explicit truncation warnings. Diagrams draw at most **200 arrows** after filtering (#663). **Show all steps** cannot recover steps omitted by server bounds.

## See also

- [Rust support](rust-support.md) and [Java and Python support](java-python-support.md)
- [Navigate from source and class members](member-navigation.md)
- [Sequence slice contract](sequence-slice-contract.md) and [Quiet diagram contract](quiet-diagram-contract.md)
