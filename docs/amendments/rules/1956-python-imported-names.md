# Amendment (#1956): names imported from a Python package

- **Issue:** [#1956](https://github.com/SquashMerge/trellis/issues/1956)
- **Owner ruling:** the change goes into 0.3, and the text below is approved (owner, 2026-12-26)
- **Date:** 2026-12-26
- **Ratification:** ratified by the owner, 2026-12-26
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Architecture references and reviewed rules](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)

In `from package import name` (also in relative forms such as `from . import name`), Trellis decides for each name on its own which file it leads to, from the captured files and assuming valid Python that is loaded in the normal way.

- **Submodule.** The name leads to the submodule when exactly one captured file is `package/name.py` or `package/name/__init__.py`, and nothing in the package's `__init__.py` could give the name another meaning.
- **`__init__.py`.** The name leads to the package's `__init__.py` when that file binds it at its top level and otherwise only reads it, and no captured Python module is `package/name.py` or lies below `package/name/`.
- **Unproven.** Every other name, and every name that Python's renaming of private names inside a class could affect, has no target. Its statement is reported as unproven, and the proved names in the same statement keep their targets.
- **Limit.** Trellis doesn't see files it didn't capture, a package attribute that is replaced while the program runs (by any file and by any means), or a name that is read while a circular import is still loading the package.

This replaces the statement that such imports can lead to `__init__.py` instead of the submodule.

## Details

- **Which names are the same.** Trellis compares the names in the source, in the path as well as the imported ones, as Python does, after Unicode normalization. File names are taken as they are, and only captured Python files count.
- **Private names in classes.** Inside `class C`, Python renames `__name` to `_C__name`. Trellis doesn't follow this, so two kinds of names are unproven:
  - in the importing file, inside a class, an import with a part that starts with `__` and doesn't end with `__`, in its path (then all its names are unproven) or as the imported name, also in a plain `import`, and whatever the path leads to. Current semantic evidence for the path doesn't change that;
  - everywhere, a name of the form `_Class__name` that is imported from a package, because the package can bind it in a class without showing it.
- **Reasons.** An unconditional import of names from a package, or one affected by private names in classes, reports `python_imported_name_unproved`. A conditional one reports `python_conditional_import`. If a statement is unproven for several reasons, it reports the first.
- **What counts as "another meaning".** Trellis reads every place where a word stands as a name in `__init__.py`. The submodule is proved only if the name stands nowhere, or only in these places:
  - in `from . import name`;
  - in the path of an import that doesn't bind it, such as `import package.name`, `from .name import x` or `from . import name as alias`, but not `import name.sub`;
  - where its value is only read.
- **What counts as binding.** One of these, outside every block:
  - a `def` or a `class`;
  - an assignment of a value to that one name, but not `a = name = 1`, `name += 1` or `name: int`;
  - an import that takes the name from elsewhere, but not `from . import name`, one from `__future__`, or a `from` import whose path ends with the name of the package's own folder, because that can be the package itself.

  The name is unproven if it is also bound anywhere else, such as in an `if`, a `try`, a function or a parameter, if it is deleted, or if it also stands in `from . import name` or in the path of an import that might load the submodule. That is any part of the path except the first one of an absolute path: `import name as other` loads a top-level module.
- **The whole `__init__.py` proves nothing** in two cases:
  - Trellis can't read all of it: a syntax error, syntax that Trellis doesn't know, a file over the bounds or captured without its text, an encoding declaration other than UTF-8, or a line that ends in a bare carriage return.
  - It can create names that aren't visible: a star import, or one of the words `globals`, `locals`, `vars`, `exec`, `eval`, `setattr`, `__dict__`, `__path__` and `__getattr__`.
- **Names that start and end with `__`**, such as `__file__`, which Python sets on every package, are never proved to be a submodule.
- **Other files.** A plain module `package.py` stays the target of every name imported from it, apart from private names in classes. An `__init__.py` that Python only runs on the way to another module is no target. In the importing file, star imports, and imports from packages without an `__init__.py` (apart from private names in classes), are as before.
- **Conditional imports.** A conditional import of names from a package, or one affected by private names in classes, is still reported with `python_conditional_import`. New: current semantic evidence for the path no longer replaces that. Other conditional imports are as before.
- **Semantic evidence.** A binding for the path `package` in `from package import name` says nothing about the imported names, so it doesn't replace this result. The exception is labelled evidence from an older basis ([#620](../../mcp-readonly-pilot-contract.md#amendment-620-native-first-and-labelled-older-basis-semantic-reads)): its result, such as the package's file, is still shown with its label, and it doesn't make the answer complete.

Nothing is stored, so there is no reindex, and `toolVersion` doesn't change.
