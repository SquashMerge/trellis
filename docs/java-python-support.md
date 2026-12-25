# Java and Python support

Trellis indexes `.java` and `.py` files natively with tree-sitter adapters, supporting the same file -> method -> static sequence -> cached source workflow as JavaScript, TypeScript, and Rust. Native indexing never runs Gradle, Maven, annotation processors, Python imports, decorators, or build scripts.

Native extraction provides **syntax evidence** only (calls remain unresolved). To resolve call targets, add the pinned `scip-java` or `pyrefly` producer ([Semantic producers](producers.md)).

## What native extraction includes

- **Java:** classes, interfaces, enums, records, constructors, methods, and lambdas.
- **Python:** classes, functions, methods, async functions, and lambdas.
- **Shared facts:** source-linked call sites (distinct IDs even for nested calls sharing a start byte), lexical control regions, UTF-8 byte ranges, recovered-syntax diagnostics, cancellation, and atomic snapshot publication.
- **Static sequences:** evaluation-order-aware calls, conditions, short-circuit expressions, loops (`for`, enhanced `for` and `while` in Java; `for` and `while` in Python), Python `try` and `with` bodies, and explicit exits.

No implicit constructors, generated getters, Lombok methods, or return arrows are fabricated. Without semantic evidence, lexical class ownership is not compiler type or dispatch resolution, and **Show all steps** never expands unresolved or third-party calls.

## Conservative boundaries

- **Java:** `try` statements (whole, with or without resources), `switch`/patterns, `synchronized`, `do`/labeled/`assert` statements, `break`/`continue`/`yield`, method references, array construction, and basic `for`-loops with `continue` remain explicit boundaries. Annotations, Lombok, class initialization, implicit exceptions, and generated methods are not inferred. Full Java 25 syntax is not universally claimed.
- **Python:** comprehensions, generator/`yield` control flow, `except`/`else`/`finally` clauses, a `with` block's enter and exit, `match`, `async for`, loop `else`, augmented/chained assignment, non-simple annotated targets, splatted arguments, chained comparisons, and f-strings remain explicit boundaries. A `try` body may stop at any step, and a `with` exit may suppress an exception, so later steps stay possible. Valued local annotations preserve RHS -> target -> write order without evaluating the annotation. Decorators, default arguments, and class-body execution are separate from the selected callable body; async and generator diagrams describe possible execution when awaited or iterated, not at call time.
- **Sequence bounds:** **200 steps** (2,000 internal work steps), **20 participants**, and **depth 24**, with explicit truncation/unknown notices. Unknown transfers and cutoffs never make following steps unconditional.

## Capture, ignore rules, and scope

- **Symlinks and ignored trees:** symlinks and ignored build/environment directories are skipped during capture ([amendment #1601](amendments/local-topology/1601-source-symlinks-skipped.md)).
- **Java source directories named `target` or `dist`:** conventional Java packages named `target` or `dist` under `src/main/java`, `src/test/java`, and `src/testFixtures/java` remain indexable (normal ignore rules and artifact ancestors still apply). Hidden directories and other `target`/`dist` directories stay excluded. A `build` directory is captured unless excluded by ignore rules (such as `.gitignore`, #1651).
- **Config inputs:** supported root manifests and build files (`pom.xml`, `build.gradle`, `build.gradle.kts`, `settings.gradle`, `settings.gradle.kts`, `gradle.properties`, `pyproject.toml`, `requirements.txt`, `setup.cfg`, lockfiles, etc.) are hashed as data; nested/transitive compiler configs and virtual environments are not attested by native capture alone.
- **Library catalog:** [automatic local library discovery](automatic-libraries.md) currently supports Rust/Cargo only, not Maven, Gradle, or pip.

## Quick example

Open a Java or Python repository in the web app, with the private token file outside the checkout. The daemon indexes the repository by itself and follows later file changes; opening it never runs the application:

```sh
mkdir -m 700 -p "$HOME/.trellis-private"
trellis serve --workspace /absolute/path/to/repository \
  --token-file "$HOME/.trellis-private/token" --bind 127.0.0.1:8879
```

## See also

- [Semantic producers (`scip-java`, `pyrefly`)](producers.md)
- [Known limitations: Python union/rebound calls and trusted Java builds](known-limitations.md#python-calls-with-more-than-one-target)
- [Java standard-library catalog](java-standard-library-catalog.md) and [Python standard-library catalog](python-standard-library-catalog.md)
- [Java and Python parsing slice contract](java-python-contract.md)
