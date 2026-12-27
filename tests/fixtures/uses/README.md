# Uses of a function that its callers by name leave out (#1966)

`workspace` is an invented checkout. In each language, one function is called, passed as a
value, imported and, where the language has it, called by an import's other name, re-exported
or named in a type. Comments that name the function are there to show that they are never
listed.

The `.scip` files are real output of the pinned producers over `workspace`: scip-java
0.0.0-SNAPSHOT, Pyrefly 1.6.0-dev.2, scip-typescript 0.4.0 and rust-analyzer 1.99.1. Only the
top-level Index metadata was removed, because it holds the absolute path. The documents are the
original bytes. The test supplies metadata for its temporary workspace.

From `workspace`, with `$out` outside it:

```sh
rustup run 1.99.1 rust-analyzer scip . --output $out/rust.scip
scip-typescript index --output $out/typescript.scip
pyrefly check --config pyproject.toml --report-scip $out/python.scip \
  --report-scip-project-name shop --report-scip-project-version 0 --skip-interpreter-query \
  --output-format omit-errors --summary=none --disable-search-path-heuristics=true --search-path .
```

scip-java ran without a build tool. Its compiler plugin, `scip-plugin.jar` in the `scip-java`
binary, ran in `javac`, and `scip-java aggregate` joined the files it wrote:

```sh
javac -J--add-exports=jdk.compiler/com.sun.tools.javac.{code,tree,api,file,util,comp,model,processing}=ALL-UNNAMED \
  -processorpath scip-plugin.jar "-Xplugin:scip -sourceroot:$PWD -targetroot:$out/java" \
  -d $out/classes java/shop/*.java
scip-java aggregate --output=$out/java.scip $out/java
```
