# Amendment (#1264): literal dynamic imports resolve

- **Issue:** [#1264](https://github.com/SquashMerge/trellis/issues/1264)
- **Owner ruling:** `import("literal")` always resolves; `require("literal")` resolves only when `require` isn't declared or imported in the file; a no-substitution template literal counts as literal; anything non-literal stays `dynamic_import_unsupported`; the same resolver as static imports (owner ruling 2026-11-20 on SquashMerge/combine's rules request, item 8, filed as [#1264](https://github.com/SquashMerge/trellis/issues/1264))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-12-01 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-11-20 ruling item 8, as amended by the owner on 2026-12-01 to need no native revision bump (resolution is computed at read time).
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means)

A JavaScript or TypeScript `import(...)` or `require(...)` call whose one argument is a
literal specifier resolves as a static import of that specifier does. Its site is still the
call, with relation kind `import`. A call inside another call's argument, as in
`require(require("./x"))`, is a site of its own: the inner literal call resolves, and the
outer call, whose argument is no literal, stays `dynamic_import_unsupported`. A relative
specifier resolves natively, with the same extension, `index`, `paths`, `baseUrl`,
`rootDirs`, `[[specifiers]]` and workspace rules. A bare specifier that no local module matches falls back to the npm label of the nearest
captured `package.json` or the Node catalog, as in
[#1088](https://github.com/SquashMerge/trellis/issues/1088). A relative `import("./x")`
therefore gives the same edge, and the same `$layers` instance, as `import "./x"`.

- **Literal.** The argument is a string literal, or a template literal with no
  substitutions, under the static decoding subset: a specifier with a backslash escape is
  not decoded. Comments between the parentheses are ignored. Anything else is not literal
  and stays `dynamic_import_unsupported`: a substitution, an identifier or other
  expression, a spread, no argument, a second argument (such as `import()` options), and a
  tagged template (`` require`x` ``).
- **`import(...)`** is syntax and can't be shadowed, so a literal one always resolves.
- **`require(...)`** resolves only when `require` is not declared or imported anywhere in
  the file, in any scope. A declaration is a `var`, `let`, `const` or `using` binding
  (including destructuring and loop bindings), a function, generator or class declaration,
  a named function or class expression, a parameter, a `catch` binding, an import binding
  (`import require from`, `{ require }`, `{ x as require }`, `* as require`,
  `import require = ...`), or, in TypeScript, a function signature (`declare function`, an
  overload), an abstract class, an enum or a namespace. A qualified `namespace a.b` binds
  only its leftmost name `a`, and a quoted `declare module "m"` binds no local name.
  Otherwise a literal `require(...)` stays unknown with `javascript_require_declared`. A
  member (`o.require`), a property or a type named `require` declares nothing. A file that
  could only be partly read (syntax errors or the syntax bounds) proves nothing about
  `require`, so its `require(...)` calls stay `dynamic_import_unsupported`, even when its
  readable part declares `require`; its literal `import(...)` calls still resolve.

There is no wire shape change: the `import` site kind and the unresolved row's reason
already exist.
