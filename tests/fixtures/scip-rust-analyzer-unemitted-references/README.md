# References rust-analyzer never emits inside Rust native gaps (#1793)

`documents.scip` is real rust-analyzer 1.99.1 output. From this directory:

```sh
rustup run 1.99.1 rust-analyzer scip "$PWD/workspace" --output index.scip
```

Only the top-level Index metadata field was removed (it contains the absolute
workspace path). The document units are the original bytes, with no edits to
symbols or occurrences. The test supplies metadata for its temporary workspace.

Each of the three uses of `provider::Present` sits in a Rust native reference gap:

- `keep!(Present)`: the bare `Present` does not resolve, and rust-analyzer emits no
  occurrence and no diagnostic for it.
- `format_args!("{Present}")`: the implicit capture resolves to the imported const,
  but rust-analyzer emits no occurrence inside the literal.
- `keep!(crate::provider::Present)`: rust-analyzer emits the reference, at the
  zero-based SCIP range `[12, 27, 34]`.

Capture host: `aarch64-apple-darwin`. This dependency-free fixture uses no sysroot
symbols beyond the `format_args!` macro itself.

| Item | SHA-256 |
| --- | --- |
| Pinned rust-analyzer binary | `c49b740c47bab39f8bb088737d5b53816909f503fd1dfecc3d4ebc6d815e9abf` |
| Original capture | `f590b9f42a28d174e862c00a84cb4abe09a9e9c731ba27676d2a90a9181979da` |
| `documents.scip` | `1ec3e1caf67ae0213bea5814450bf89e3d46392fa3d00320f4588b089f659a0b` |
