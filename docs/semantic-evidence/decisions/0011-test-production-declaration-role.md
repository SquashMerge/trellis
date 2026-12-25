# Decision 0011: test and production declaration roles

- **Status:** owner-ratified 2026-10-17 (#168; design input from #169). This decision governs the #168 Factory run.
- **Amends:** `../contract-v1.md` (#22 `Declaration`) and `../../mcp-readonly-pilot-contract.md` (#24 find, declaration and outgoing hints).
- **Compatibility:** none needed (pre-release). Recreate the disposable derived index; do not migrate it.

> **Summary (not part of the contract).** Tags every indexed declaration as either `test` or `production` during extraction so queries do not guess from file paths.
> - In Rust, `#[cfg(test)]`, `#[test]` and test paths mark test code; a feature gate such as `test-support` stays production. Other languages rely mainly on test paths.
> - Changing role rules requires bumping the native extractor version and rebuilding indexes.
> - Later amendments apply; they are linked at the rule or written into the page.
> The rules below win.

## Decision

1. Every measured native `Declaration` has a required `role: "test" | "production"`. The role is outside the declaration key, `syntaxId` and `lookupKey`; their values do not change. Change the producer version and rebuild the disposable index.
2. Rust `#[cfg(feature = "test-support")]` is production. A feature gate is not a test build; there is no third role.
3. Rust `#[cfg(test)]` and `#[cfg(all(test, …))]` mark test code. `#[cfg(any(test, …))]` and `#[cfg(not(test))]` do not. `#[test]` and final-path test attributes such as `#[tokio::test]` also mark test code. An unrelated or negative attribute cannot cancel another positive test marker. Read syntax attributes, not comments, strings, names or expanded macros. A final-path test attribute may take arguments (`#[tokio::test(flavor = "multi_thread")]`), and an inner attribute (`#![cfg(test)]`) marks its enclosing file or module body, including that module's own declaration. **Limit:** extraction measures one document from its own bytes (Decision 0003), so `#[cfg(test)] mod helpers;` does not mark the separate `helpers.rs` file. That body is test code only through a test-convention path such as `tests.rs` or `*_tests.rs`, or an inner `#![cfg(test)]` (#175 review follow-up).
4. Every declaration nested inside a test declaration inherits `test`, including helpers, impls and methods inside a test module. A production sibling does not inherit it.
5. All languages classify declarations in #167 test-convention paths as test. Rust also uses points 3–4. Java recognizes JUnit/TestNG `@Test` and JUnit `@ParameterizedTest`, `@RepeatedTest`, `@TestFactory`, `@TestTemplate` methods (simple or qualified terminal annotation name); classes in test paths such as `src/test/` are test. Python recognizes `test_*` functions (including async) and `Test*` classes in test-convention files; nested declarations inherit test. JavaScript/TypeScript use paths only, with no `describe`/`it` or name inference. This decision does not add live TypeScript indexing.
6. #24 returns `role` on find `Symbol` and the declaration result, as a required `test | production` value distinct from #22 evidence `Role`. Keep the catalog under 256 KiB and passing its 16 KiB headroom test. #167 outgoing hints use stored caller and candidate declaration roles: omit a test candidate for a production caller, including inline Rust test declarations. The path predicate is only a producer classification rule, not an outgoing-hint read rule. `NativeCandidate` gains no field.

   *Amended by [#1376: `trellis_rules_for`, and a 253,952-byte catalog budget](../../amendments/mcp-readonly-pilot-contract/1376-rules-for.md): the headroom test keeps 8 KiB under the 256 KiB cap.*
   *Amended by [#1725: a 512 KiB catalog cap with a named full-catalog headroom](../../amendments/mcp-readonly-pilot-contract/1725-catalog-cap.md): the catalog cap is 512 KiB, and the full catalog keeps a 16 KiB headroom under it.*

7. Implement this ruling through the #168 Factory run. The documentation slice records the contract; producer, index, MCP, catalog, semantic fixtures and verification follow in later slices.

`find.includeTests` (default true), test-filtered `scopeCoverage`, and production-first ranking within a match tier are later work. #120, #129 and #163 production-only metrics/references using role, and #172, are separate follow-ups after #168. Semantic test discovery (runner configuration, `harness = false`) and frameworks beyond those listed are out of scope.

The later [#389 amendment in Decision 0018](0018-semantic-symbol-retrieval.md) ratifies exact-name and production-first lexical ranking, plus the stored-role filter, for `trellis_search_symbols` only. The deferred find and coverage behavior above is unchanged.

## Amendment (#988, owner ruling 2026-11-14): reference-site roles under `cfg(test)`

A reference site's role may be derived at view time. The architecture reference projection, and the rules check that reads it, treat a Rust site whose enclosing stored declaration is production as `test` when the site, or syntax enclosing it, carries an attribute that point 3 accepts as a test marker (`#[cfg(test)]`, a direct `test` operand of `#[cfg(all(test, …))]`, `#[test]` or a final-path test attribute), or is in a block that starts with the inner form. This reaches syntax that is no declaration and so has no stored role: a statement, a block, a match arm, a `use` item, a field, an enum variant, a parameter, a generic parameter, an element of an argument list, array or tuple. It uses the point 3 grammar unchanged: `cfg(any(test, …))`, `cfg(not(test))` and, under point 2, `cfg(feature = "test-support")` do not mark.

Nothing else changes. Declaration roles stay stored and are still classified only by the producer; no stored fact, schema, version or wire shape changes, and no index is recreated for it. Find, search, metrics, the treemap, outgoing hints and the call tools' `callerRole` read stored declaration roles as before, so a call under a `#[cfg(test)]` statement in a production function still reports a production caller.

## Amendment (#988, owner ruling 2026-11-14): workspace-declared test features

Point 2 stands as the default: `#[cfg(feature = "test-support")]` is production, a feature gate is not a test build, and there is no third role. A workspace may declare, in `test_features` of `.trellis/rules.toml`, the Cargo features that gate its test support. The architecture reference projection, and the rules check that reads it, then treat a Rust reference site whose role is production as `test` when it sits under a gate that is exactly `cfg(feature = "<name>")` or `cfg(any(test, feature = "<name>"))` for a declared name, as an outer attribute on the site or on enclosing syntax, or as an inner attribute of its file, module or block ([rules](../../rules.md#amendment-988-test-features)).

This changes reference-site roles at view time only. Stored declaration roles do not change, and neither do find, search, metrics, the treemap, outgoing hints or the call tools' `callerRole`: a seam declaration under a declared feature is still a production declaration there. No stored fact, schema, version or wire shape changes, and nothing is re-indexed when the key changes. Without the key, every answer is as before.
