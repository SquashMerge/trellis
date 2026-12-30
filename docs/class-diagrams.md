# Class diagrams

The **Classes** tab shows indexed type declarations, fields, and methods for Java, Python, JavaScript, TypeScript, and Rust from the pinned snapshot. It never executes repository code, runs build tools, or fetches dependencies.

**Current limit:** Classes shows declarations only. It draws **no inheritance, implementation, or type-reference arrows** in any language and displays **No proven class relationships** ("Class declarations are shown without inferred hierarchy or type targets"). Drawing proven semantic class edges is [open work (#512)](https://github.com/SquashMerge/trellis/issues/512).

## Use the view

- Right-click an indexed `.java`, `.py`, `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.tsx`, `.mts`, `.cts`, or `.rs` file and choose **Show class diagram**, or right-click a method and choose **Show enclosing class diagram**. In **Sequence**, **Class diagram** opens the selected method's class.
- Or open **Diagrams › Classes** (shown when the checkout has production code in a supported language), search a class or qualified name, and choose a result.
- **Controls:**
  - **Show all returned classes** / **Show selected classes** toggles between the focused declaration and other declarations in the bounded response.
  - **Change class** opens search results; **Focus this class** starts a fresh view on that declaration.
  - Click a class card for its menu: **Show members** and **Hide members** unfold and fold fields and methods (the simpler fallback cards have a **Members** button instead); classes stay collapsed with a notice when expanding would exceed the diagram size limit.
  - Click a method with an indexed sequence to open it in **Sequence**; right-click a member for navigation choices ([Navigate from source and class members](member-navigation.md)).
  - **Read class source** opens the cached declaration explicitly (selecting cards or toggling members never reads source).
- **Keyboard:** tap a card (on fallback cards, its header or `…`) for its menu, or press `Shift+F10` / Context Menu on a focused card; menus support arrow keys, `Home`/`End`, and `Escape`. Switching between **Classes** and **Sequence** keeps the current class view until the checkout or index pin changes.

Recorded member type hints appear beside members when available (for example `count: int`). Unmatched type hints remain plain declaration text and do not create extra cards.

## What is catalogued per language

- **Java:** classes, interfaces, enums, records, and annotation types, also nested in another type, with their fields, constructors, and methods.
- **Python:** classes at module level or nested in a class, with their fields and methods. Module names follow checkout-relative paths without guessing runtime import roots. Wildcards, inferred local types, dynamic factories, evaluated aliases, and classes in a function body or a conditional block are not catalogued.
- **JavaScript:** named module-level ES `class` declarations (`class`, `export class`, `export default class`), with direct fields and methods (`static` included). `#private` members are listed but cannot open a sequence. `extends Name` / `extends ns.Name` is recorded as source text (mixin calls record nothing). No JSDoc or type hints; class expressions, prototype assignments, and factories are excluded. Qualified names drop the extension and turn `/` into `.` (`web/shell.js` -> `web.shell.Shell`).
- **TypeScript:** named module-level `class`, `abstract class`, `interface`, and `enum` declarations (including `export`, `declare`, `.tsx`, `.d.ts`), with direct fields, constructor parameter properties, interface properties, enum members, methods, and method signatures. `extends` and `implements` names are recorded as source text without generic arguments. Declarations inside `namespace` or `module` blocks are excluded. Qualified names drop `.d.ts`/`.tsx`/`.ts`/`.mts`/`.cts` and turn `/` into `.`.
- **Rust:** `struct`, `enum`, `union`, and `trait` items (with tuple fields `0`, `1`, …, enum variants with payloads, and trait methods including defaults). Inherent `impl Type` methods across files merge into the type's card in path then source order when `Type` resolves within the file's own `mod`/`use` scope, never by bare name. `use super::*` is followed only into a module of the same file. **Methods can therefore be missing from a card:** an `impl` reached through another glob, a re-export, a type alias, an external type, or a type declared twice under `#[cfg]` is left out. Blanket impls and impls for references, tuples, or trait objects are left out with a notice. Macro-generated items, derived impls, and `#[path]` modules are not shown. `impl Trait for Type` is recorded as `implements` (does not copy trait methods onto the card); `trait A: B` as `extends`; `#[derive(...)]` as `derives`. Qualified names follow Cargo layout (`src/a/b.rs` -> `a::b`; files outside `src/` keep their path prefix).

## Bounds and HTTP API

- **Bounds:** at most **24** declaration cards (`MAX_NODES`), at most **12** explicitly expanded declarations (`MAX_EXPANDED`), a **4 MiB** response cap, and per-file limits on classes and members. Partial results carry visible notices; read cached source for omitted details.
- **Endpoints** (loopback, bearer auth, Host/Origin checks):
  - `GET /api/classes?indexGeneration=GENERATION&indexRevision=N&q=NAME&path=RELATIVE_PATH&offset=0&limit=100` — lists indexed declarations and returns `supportedLanguages` (`["java","python","javascript","rust","typescript"]`). Supply both `indexGeneration` and `indexRevision` together or omit both (legacy `revision` is rejected).
  - `POST /api/class-diagram` with `{seed, expectedRevision, expanded: []}` — returns the focused declaration and up to 12 expanded declarations at the exact `expectedRevision` (`{indexGeneration, indexRevision}`). `edges` is empty; `includeHierarchy` and `includeUnmatched` are accepted without altering the result.

See the [Class diagram contract](class-diagram-contract.md) for the normative schema.
