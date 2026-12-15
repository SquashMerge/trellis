# Producer reference inside an opaque Rust macro invocation

`documents.scip` is real rust-analyzer 1.99.1 output. From this directory:

```sh
rustup run 1.99.1 rust-analyzer scip "$PWD/workspace" --output index.scip
```

Only the top-level Index metadata field was removed (it contains the absolute
workspace path). The document units are the original bytes, with no edits to
symbols or occurrences. The test supplies metadata for its temporary workspace.

The zero-based SCIP ranges of the definition, use inside `passthrough!`, and
ordinary call's callee are `[1, 7, 13]`, `[3, 17, 23]`, and `[4, 4, 10]`.

Capture host: `aarch64-unknown-linux-gnu`. rust-analyzer reported an unavailable
standard library source tree; this dependency-free fixture uses no sysroot symbols.

| Item | SHA-256 |
| --- | --- |
| Pinned rust-analyzer binary | `8b04261f15b2967c5bd1b3060e1ddc39c6e29c5f45ae7b389b05e4c0237aa446` |
| Original capture | `3382b8e3f0a72bba89f3632fd46f73e47b81bdf864bed727444a609d8707a3a8` |
| `documents.scip` | `e6e873b58cbeb5d5418c613b2c1270d285a19cc97739b761cf007d20e5a57738` |
