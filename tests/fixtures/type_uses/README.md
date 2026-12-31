# Uses of declarations that aren't functions (#2116)

`workspace` is an invented checkout with types, enums, constants and fields in Rust, TypeScript
and Python, a Rust module and `impl` block, a getter and a setter, and the places that use them. The Java case is in [`../uses`](../uses/README.md).

The `.scip` files are real output of the pinned producers over `workspace`: rust-analyzer 1.99.1,
scip-typescript 0.4.0 and Pyrefly 1.6.0-dev.2. Only the top-level Index metadata was removed,
because it holds the absolute path. The test supplies metadata for its temporary workspace.

From a copy of `workspace`, with `$out` outside it:

```sh
rustup run 1.99.1 rust-analyzer scip . --output $out/rust.scip
scip-typescript index --output $out/typescript.scip
pyrefly check --config pyproject.toml --report-scip $out/python.scip \
  --report-scip-project-name shop --report-scip-project-version 0 --skip-interpreter-query \
  --output-format omit-errors --summary=none --disable-search-path-heuristics=true --search-path py
```
