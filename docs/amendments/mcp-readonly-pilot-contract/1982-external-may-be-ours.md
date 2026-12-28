# Amendment (#1982): an external name that may be the checkout's own

- **Issue:** [#1982](https://github.com/SquashMerge/trellis/issues/1982)
- **Owner ruling:** "yes" to this text (owner, 2026-12-27)
- **Date:** 2026-12-27
- **Ratification:** ratified under the owner's ruling above, after both reviewers approved this text
- **Amends:** [#994](../../mcp-readonly-pilot-contract.md#amendment-994-incoming-callers-say-what-their-binding-says), [#1638](1638-incoming-omits-points-elsewhere.md#amendment-1638-incoming-calls-leave-out-pointselsewhere-callers-by-default), [#1674: the summary](1674-answer-completeness.md#the-summary), [#1946](1946-unproven-bindings.md#amendment-1946-unproven-callers-are-split-by-what-their-bindings-say), [#1972: the three words](1972-call-list-status.md#the-three-words), [#1972: the order of `callers`](1972-call-list-status.md#the-order-of-callers), [Roles and constraints](../../rules.md#roles-and-constraints)

Semantic evidence can use a name that it doesn't define, for example when a `tsconfig.json` leaves the file
out. Trellis can store such a name as external. A measured call with such a name could then be missing from the
function's `callers` although the status was `complete`, and a rule that forbids the call could say
`conforms`.

**The rule.** An external name that may mean a declaration in the index doesn't prove that a call goes
elsewhere. Trellis checks this when it answers, against the index of that answer. In a rules diff, each
side has its own. The stored evidence doesn't change.

- **`callers`** still searches by the function's name in the searched files. It now keeps such a call. The
  call has `bindingMatch: noTarget`, is among the calls without a known target, and says `unresolved`, not
  `external`. It counts in `unprovenSites` and `unprovenBindings.noTarget`, not in
  `pointsElsewhereOmitted`. That alone makes the status `listed`; other reasons can make it `gaps`. If the
  call's binding isn't current, it counts in `unprovenBindings.stale` instead, and the call can say
  `staleTarget`.
- **Rules** treat the call as uncertain. A `forbid` that would conform is `unknown` with
  `call_binding_incomplete`; a proven forbidden call still `deviates`. For a `require`, the reason can
  change from `required_call_absent` to `call_binding_incomplete`; a proven call still `conforms`.

`toolVersion` is **94** (previously 93).

**Which declarations Trellis compares.** Those in the whole index, also outside the request's `paths`, that
have the last part of the external name or the name written at the call. If the external name is a class or
a constructor, its last part is the class name. scip-typescript's `<get>text` and `<set>text` count as
`text`. For `callers`, the name at the call is the function's own name. So a call that may mean one method
is kept for every function of that name, whether or not one overrides the other.

**When one fits.** Both columns must hold. The outermost name of `Foo.bar` is `Foo`, and its own name is `bar`.
For a top-level function, they are the same.

| Name from | Where it is | What it is called |
|---|---|---|
| scip-typescript | The package has a name, and it is the one in the declaration's nearest `package.json` or in the nearest one with a name. | The own names are the same, and the declaration's outermost name is in the external name. In a `.d.ts`, `.d.mts` or `.d.cts` file, the outermost name can differ. For a top-level class or function, that needs a call by the declaration's name and the same kind. |
| | It is another package, but one file path is the end of the other, by whole parts. Or it has no package, but the file names match without their endings (`worker.d.ts`, `worker.ts`). | Both names are the same. The declaration can lack namespaces from the start of the external name, such as `global`, or `A.B` for `namespace A.B.C`. |
| rust-analyzer | The crate is the package in the declaration's nearest `Cargo.toml`. | For a method declared in a trait, the trait's name is the same. For a method declared in an `impl`, the `impl`'s own type is the same or can't be compared, as for an alias. |
| scip-java | The file declares the same package, or both have none. | The outermost type is the same. |
| Pyrefly | The module is the file's module below its source root. Or it is the end of the file's path, with at least two parts; one is enough if the package is the project itself. | The outermost names are the same. |

- **No package name** never counts as the same package.
- **`default` and names that scip-typescript makes up** fit only through a package with the same name, but
  then even if no declaration is found.
- **Python** source roots are those from `pyproject.toml` that Trellis already uses, and `src/`.
  `pkg/__init__.py` is the module `pkg`. The project itself is `trellis-workspace`, or the name in the root
  `pyproject.toml` or `setup.cfg`.
- **Built-in libraries.** Rust's never fit. Python's fit only if the project itself is called
  `python-stdlib`. TypeScript's `lib.*.d.ts` files fit only by path and names.
- **If a manifest can't be read**, the package is unknown. Then one path must be the end of the other, by
  whole parts, and both names must be the same. A TypeScript name without a package still goes by the file
  name. Rust goes by the module path, and a name at the crate root fits only `lib.rs` or `main.rs`. For
  Python, the module must be the end of the file's path; one part is enough. If a Java `package` line can't
  be read, the outermost type must match, and so must the folder if the external name has a package.
- **If Trellis can't take a name apart**, or a limit cuts the comparison short, the name counts as fitting.

This compares names and proves nothing, so `callers` can list library calls, also from a dependency with the
same package name. If the checkout has its own `org.hamcrest.MatcherAssert`, for example, it can list the
measured `assertThat` calls in the searched files whose external name has that package and type.

**Limits.** In these cases `callers` can still say `complete`, and a rule `conforms`, although a call is
missing:

- Python code imports through a symlink, or a nested manifest is one.
- `pyproject.toml` renames a folder, as in `package-dir = { "mylib" = "src/core" }`.
- The evidence came from `producer pickup` or `semantic import`, and since then a crate, a Java package, a
  Python module or the outermost declaration was renamed, or a TypeScript file moved and its package was
  renamed.
- The call goes to a build output whose package has another name than the manifest says.
- The build output has no package name, and its `.d.ts` gives the class or the file another name. Example:
  `dist/package.json` says only `"type": "module"`, and `dist/lib.d.ts` describes the body of `class Local` in
  `src/lib.ts` as `class Public`. Then a call of `Public.run` can be omitted from the `callers` of `Local.run`.
- A Python module of one part is below an unknown source root, and Trellis doesn't know the project name
  in the evidence.
- A manifest can't be read, and the external name has another path than the file, as in build output.
- The call uses another name, such as `import { plain as renamed }`, and has no target
  ([#1987](https://github.com/SquashMerge/trellis/issues/1987)).
- The limits for [derived Rust code](../contract-v1/1817-undeclared-module-paths.md) and for calls through
  a library's interface stay.

`callees`, graphs, Sequence, references and type relationships still use the stored name
([#1989](https://github.com/SquashMerge/trellis/issues/1989)). So `callees` can be `complete` with a
wrong external target, Sequence can hide such a call, and an access rule can judge an inherited call
wrongly.
