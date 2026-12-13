# Class diagrams

Class diagrams use the indexed Java, Python, JavaScript, TypeScript and Rust snapshot. They do not load or execute the inspected
application, run package tools, fetch dependencies, or send source to a provider.

## Use the view

- Right-click an indexed `.java`, `.py`, `.js`, `.mjs`, `.cjs`, `.ts`, `.tsx`, `.mts`, `.cts` or `.rs` file and choose **Show class diagram**.
- Right-click a method and choose **Show enclosing class diagram**, or use its **Class diagram** button.
- Alternatively open **Classes**, search a class or qualified name, and choose a result.
- The view starts with the focused declaration. **Show all returned classes** shows any other
  declarations in the bounded response; **Show selected classes** returns to the selected view.
  **Change class** reveals search results. **Focus this class** opens a fresh view for that declaration.
- Fields and methods show by default. A class stays collapsed, with a notice, when showing it would
  pass the diagram's size limit. Use the class menu or the fallback card's **Members** button to
  show or hide them. Click a method with an indexed sequence to open it. Right-click a member to
  see available navigation actions. See [source and member navigation](member-navigation.md).
- Use **Read class source** for the cached declaration. Selecting a class, toggling members, opening
  menus and switching which returned declarations are shown do not open class source.

Tap a class card's header to open its menu, or use the `…` button on a fallback card.
A focused class supports Shift+F10 / the Context Menu key.
Menus support arrow keys, Home/End and Escape. Diagrams scroll inside the canvas on narrow screens.
Switching between Classes and Sequence retains the current class view until the workspace/index changes.

## What the diagram shows

Each card shows an indexed declaration and its declared fields and methods. The renderer draws no
relationship lines or arrows, including inheritance and type references. Below the cards, open
**No proven class relationships** to read: “Class declarations are shown without inferred hierarchy
or type targets.”

Recorded member type hints appear alongside the member when members are shown, for example `count: int`.
An unmatched type hint stays as declaration text and does not open a target class. Unmatched hints are
not shown as separate cards or listed in the ledger.

## Which declarations are included

Python module names follow workspace-relative source paths, without guessing runtime import roots.
Wildcards, inferred local types, dynamic factories, evaluated aliases, function-body/conditional/anonymous
classes and third-party catalogs are not resolved.

JavaScript boxes come from named ES `class` declarations at module level, including `export class`
and `export default class`. Cards show direct fields and methods, `static` ones included, in source
order. `#private` members are listed but cannot open a sequence, because they are not measured
declarations. `extends Name` or `extends ns.Name` is recorded in the catalog as source text; other
heritage expressions, such as a mixin call, record nothing. Plain JavaScript declares no field, parameter
or return types, and JSDoc is not read, so members have no type hints. Class expressions,
prototype assignment, factories and object-literal "classes" are not shown. A JavaScript qualified
name is the workspace-relative path without its extension, with `/` written as `.`, then the class
name (`web/shell.js` → `web.shell.Shell`); bundler and package resolution are not modelled.

TypeScript boxes come from named `class`, `abstract class`, `interface` and `enum` declarations at
module level, including `export` and `declare` forms and those in `.tsx` and `.d.ts` files.
The catalog records `extends` and `implements` names and `interface ... extends` names as source text,
omitting generic arguments of heritage names. Cards show direct fields (including constructor
parameter properties, interface properties and enum members), methods and method signatures. Field
types and method return types appear as member hints when recorded. Classes inside
`namespace` and `module` blocks are not catalogued. A TypeScript qualified name is the workspace-relative path without its `.d.ts`,
`.tsx`, `.ts`, `.mts` or `.cts` suffix, with `/` written as `.`, then the name (`web/model.ts` → `web.model.Model`); module and
path-mapping resolution are not modelled.

Rust boxes are `struct`, `enum`, `union` and `trait` items (the annotation shows `rust · struct`,
`rust · trait` and so on). Structs list named fields, or `0`, `1`, … for tuple fields, with their
declared types; enums list their variants, with the payload as the type hint. A trait lists its
methods, default methods included. Methods of every inherent `impl Type` block, in any file, are
merged into that type's box, in path then source order; each keeps its own path and range.
The catalog records `impl Trait for Type` as `implements`, `trait A: B` as `extends`, and
`#[derive(...)]` names as `derives`. `impl Trait for Type` does not add the trait's methods to the
card. The catalog also records `field`, `parameter` and `returns` hints from field and signature
types, excluding generic parameters and `Self`.

An `impl` block's type is matched only through the file's own `mod` and `use` scopes, never by
bare name across the workspace: `impl Account` binds to an `Account` declared in the same module
or imported by `use`, `impl crate::model::Account` to that path. A `use super::*` glob is followed
only into a module of the same file; other globs, re-exports, type aliases, external types and
cfg-duplicated declarations leave the impl unattributed. Blanket impls (`impl<T: X> Y for T`) and
impls for references, tuples or trait objects are not attributed and add a notice. Macro-generated
items, derived impls and `#[path]`-mounted modules are not shown. Qualified names follow the
conventional Cargo layout: `src/a/b.rs` is `a::b`, `src/lib.rs` and `src/main.rs` are the crate
root, and a crate outside the workspace root, a `src/bin` target or a file outside `src/` (tests,
examples, `build.rs`) is prefixed with its directory or file path (`tests/it.rs::Fixture`).

## Bounds and continuity

The view shows at most 24 declaration cards.
Fields/methods, source traversal, registry text, detail text, references and response sizes are bounded.
Partial results have visible notices. Read the class source for omitted declaration details.

Class projections are stored atomically with the source snapshot. Schema 3 adds projection tables and
preserves cached source and durable views/notes. Old snapshots show **Index workspace** guidance until
explicitly reindexed; class requests never scan live source. Workspace/session/revision guards invalidate
old menus, callbacks, diagrams and pending source reads. Provider packets and their authorization budgets
are unchanged. Class layout itself is not saved as a durable view in this slice.

## API

- `GET /api/classes?indexGeneration=GENERATION&indexRevision=N&q=NAME&path=RELATIVE_PATH&offset=0&limit=100`
  lists indexed declarations; omit `path` for workspace search. Supply both index pin fields
  together, using the values from the snapshot, or omit both. The legacy `revision` query
  parameter is not accepted.
- `POST /api/class-diagram` with `{seed, expectedRevision, expanded: []}` returns the focused
  declaration and up to 12 explicitly requested additional declarations. `expectedRevision` is
  the index pin (`indexGeneration` and `indexRevision`).
  `seed` may be a class or a method with an indexed enclosing class. The `edges` array is empty;
  the accepted `includeHierarchy` and `includeUnmatched` flags do not alter the result.

`GET /api/classes` also returns `supportedLanguages`, the source languages the catalog extracts
(`["java","python","javascript","rust","typescript"]`). A client shows class views for a checkout that has indexed
files in one of them, and each returned class carries its own `language`.

Both endpoints require existing bearer/Host/Origin guards. Responses carry their snapshot revision,
warnings, truncation and `requireIndex` state. Unsupported or invalid requests fail explicitly.
