# Amendment (#1956): names imported from a Python package

- **Issue:** [#1956](https://github.com/SquashMerge/trellis/issues/1956)
- **Owner ruling:** pending; the text below is proposed to the owner
- **Date:** 2026-12-26
- **Ratification:** proposed, pending the owner's approval
- **Amends:** [What a reference means](../../rules.md#what-a-reference-means), [Architecture references and reviewed rules](../../mcp-readonly-pilot-contract.md#architecture-references-and-reviewed-rules-129)

In `from package import name`, Trellis decides for each name on its own which file it leads to, from the captured files and assuming valid Python that is loaded in the normal way.

- **Submodule.** The name leads to the submodule when exactly one captured file is `package/name.py` or `package/name/__init__.py`, and nothing in the package's `__init__.py` could give the name another meaning.
- **`__init__.py`.** The name leads to the package's `__init__.py` when that file binds it at its top level and in no other way, and no captured file is a submodule of that name.
- **Unproven.** Every other name has no target. Its statement is reported as unproven with `python_imported_name_unproved`, and the proved names in the same statement keep their targets.
- **Limit.** Trellis doesn't see files it didn't capture, a package attribute that is replaced while the program runs (by any file and by any means), or a name that is read while a circular import is still loading the package.

This replaces the statement that such imports can lead to `__init__.py` instead of the submodule.

## Details

- **What counts as "another meaning".** Trellis reads every place where a word stands as a name in `__init__.py`. The submodule is proved only if the name stands nowhere, or only in the path of an import, in `from . import name`, or where its value is read. Any other place, and any syntax Trellis doesn't know, makes the name unproven.
- **What counts as binding.** A `def`, a `class`, an assignment to that one name, or an import, outside every block. A binding inside `if` or `try`, or a `del` of the name, makes it unproven.
- **The whole `__init__.py` proves nothing** when Trellis can't read all of it (a syntax error, a file over the bounds or captured without its text, an encoding declaration other than UTF-8), or when it can create names that aren't visible: a star import, one of the words `globals`, `locals`, `vars`, `exec`, `eval`, `setattr`, `__dict__`, `__path__` and `__getattr__`, or `global` with a private `__name`.
- **Names such as `__file__`**, which Python sets on every package, are never proved to be a submodule.
- **Other files.** A plain module `package.py` stays the target of every name imported from it. An `__init__.py` that Python only runs on the way to another module is no target. Star imports and conditional imports in the importing file, and packages without an `__init__.py`, are as before.
- **Semantic evidence.** A binding for the package's path says nothing about the imported names, so it doesn't replace this result. The exception is labelled evidence from an older basis ([#620](../../mcp-readonly-pilot-contract.md#amendment-620-native-first-and-labelled-older-basis-semantic-reads)): it still shows the package's file, with its label, and the statement counts as unproven.

Nothing is stored, so there is no reindex, and `toolVersion` doesn't change.
