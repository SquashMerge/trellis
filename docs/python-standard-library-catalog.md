# Python standard-library catalog

`python-standard-library:v2` is a code-shipped syntax-tier catalog of the **300** module roots in CPython **v3.12.0** `Python/stdlib_module_names.h` ([PR #361 owner review](https://github.com/SquashMerge/trellis/pull/361#issuecomment-6431615903)). Authoritative shipped membership is the exact, case-sensitive, sorted `PYTHON_STDLIB_ROOTS` literal in [`src/references/external.rs`](../src/references/external.rs). Wire versions remain `references:v2` and `rules:v2`.

**What it does not prove:** this catalog is a fixed reference pin, never a check of the host Python version, platform availability, build configuration, installed libraries, member existence, or semantic call bindings.

## Coverage and matching rules

- **Platform-independent root list:** matches CPython's `sys.stdlib_module_names` across all platforms (including platform-specific or build-optional names such as `_winapi`, `posix`, `os`, `email`, `asyncio`, `tomllib`, and `cProfile`). Pure-Python, built-in, frozen, and extension modules are included; CPython test modules are excluded.
- **Root granularity only:** only top-level package names are listed (`email` is an entry; `email.mime` and `email.message` are not). A dotted import maps to a catalog root only after the syntax resolver proves that root; membership never proves any submodule or attribute exists.
- **Local precedence and unknowns:** ambiguous or unproved local roots never fall through to a standard-library label. Unlisted roots stay `unknown`, also when a newer Python has them; distribution declarations still do not prove third-party import-name mappings.

## Pin and source provenance

- **Repository:** [python/cpython](https://github.com/python/cpython)
- **Release tag:** `v3.12.0`
- **Annotated tag object:** `0fb6e700c2f94ae0717ee1be7d4e50b2dd480d14`
- **Commit:** `0fb18b02c8ad56299d6a2910be0bab8ad601ef24`

Trellis copies the pinned header directly and never executes the generator or inspects the host Python. Hashes below are source-review provenance.

| Path | SHA-256 |
| --- | --- |
| [Python/stdlib_module_names.h](https://github.com/python/cpython/blob/0fb18b02c8ad56299d6a2910be0bab8ad601ef24/Python/stdlib_module_names.h) | `6403b75da74a35a8191cdb115237e4b86b2489b3dbd527eb2a288e370330fbf6` |
| [Tools/build/generate_stdlib_module_names.py](https://github.com/python/cpython/blob/0fb18b02c8ad56299d6a2910be0bab8ad601ef24/Tools/build/generate_stdlib_module_names.py) | `08f099c77a6a0bf604c29c1de0614c354e45b7f4abe48f4daba1a4adadf751b8` |
| [Python/sysmodule.c](https://github.com/python/cpython/blob/0fb18b02c8ad56299d6a2910be0bab8ad601ef24/Python/sysmodule.c) | `1c866fd0d93325e0382f0946b32aedc93bdd3f933bef5cc2c7b1bd6ee6959013` |
| [Doc/library/sys.rst](https://github.com/python/cpython/blob/0fb18b02c8ad56299d6a2910be0bab8ad601ef24/Doc/library/sys.rst) | `f81dffff03fcdef48fa58fc2e4bceb741b1473f6a1b2060f05912443fe040ef7` |
