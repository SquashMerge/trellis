# Language and framework coverage

Trellis can index your source, use a language indexer to resolve symbols, and recognize some framework wiring. These are separate capabilities. For example, Trellis can read an Angular app’s TypeScript and follow its TypeScript project references without tracing an Angular template or a GraphQL query to its backend.

This page describes the revision you are reading. The default branch can be ahead of your installed binary; for a release, use the matching tag or its [release notes](README.md#release-notes-and-historical-archive).

**On this page:** [Languages](#languages) · [Frameworks and HTTP boundaries](#frameworks-and-http-boundaries) · [Check your checkout](#check-your-checkout) · [Gaps and benchmarks](#gaps-and-benchmarks)

## Languages

**Native indexing** reads source without running the application or its build. It supplies declarations, measured call sites, structural references, metrics, and static sequences. **Semantic evidence** is optional: a compatible producer can resolve some references and call targets once its output has been imported and is current.

| Language | Indexed source files | Optional semantic producer |
| --- | --- | --- |
| JavaScript | `.js`, `.mjs`, `.cjs` | `scip-typescript` |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` | `scip-typescript` |
| Rust | `.rs` | `rust-analyzer` |
| Java | `.java` | `scip-java` |
| Python | `.py` | `pyrefly` |

The extension list is case-sensitive. `.jsx` is not indexed, even when the surrounding framework is recognized. Files over 2 MiB are skipped by default. For exact producer versions, prerequisites, and installation, use the [producer guide](producers.md#pinned-producers-and-prerequisites). Native indexing does not run repository code; some opt-in [trusted producer runs](producers.md#trust-profiles) do. For example, trusted Java indexing can run Gradle or Maven in your checkout and replace build outputs.

Two limits matter even with a producer: [Rust macro evidence](known-limitations.md#rust-macros) is not the same in batch, resident mode, and Sequence; [Python calls with multiple possible targets](known-limitations.md#python-calls-with-more-than-one-target) can have only one target in the imported evidence. See [Rust support](rust-support.md) and [Java and Python support](java-python-support.md) for language-specific boundaries.

## Frameworks and HTTP boundaries

Trellis reads the registration patterns below from source when it has at least two detected or [authored app candidates](architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788), or when a resource rule needs HTTP evidence: a `[[centralize]]` rule or an access rule that selects an endpoint. Explore lists production routes and production client sites. Resource rules can also read test calls, but those are kept separate and do not appear in the endpoint inventory. In a one-app checkout without such a rule, an empty endpoint list can mean extraction did not run.

Trellis matches recognized clients and routes by method and path. Ties among the best-ranked extracted routes remain unresolved. Sequence can show a boundary hop when the client and handler are assigned to different apps. These are **structural matches**, not proof that a request was sent or that a deployment routed it there. Code that constructs a route, mount, or client target at runtime may not match.

### Server routes

| Stack | What Trellis looks for | Fixture tests |
| --- | --- | --- |
| Express, Fastify, Koa | Route registrations and supported mounts on recognized apps or routers. A declared router with no readable mount does not count. | [JS/TS routes](../src/interfaces/js_tests.rs) |
| Next.js | `pages/api` default handlers (`ANY`) and supported HTTP method exports in `app/**/route.*`, under a package that declares `next`. Route files are `.js`, `.mjs`, `.cjs`, `.ts`, or `.tsx`. | [Next.js route conventions](../src/interfaces/js_tests.rs) |
| Flask, FastAPI | Route decorators and readable blueprint/router mounts, including supported prefixes. | [Flask and FastAPI routes](../src/interfaces/python_tests.rs) |
| Django | `path` and supported `re_path` patterns under a readable `ROOT_URLCONF`, including resolvable `include` mounts. Routes are listed as `ANY`; Trellis does not infer which HTTP verbs the view accepts. | [Django URL routing](../src/interfaces/python_tests.rs) |
| aiohttp | Supported handler registrations on a recognized app router and supported `RouteTableDef` forms. Sub-app/domain mounts are not followed. | [aiohttp registrations](../src/interfaces/python_tests.rs) |
| Spring MVC | HTTP mapping annotations on recognized controllers, including readable class prefixes and method paths. This is not Spring GraphQL, proxy, or bean-wiring coverage. | [Spring MVC mappings](../src/interfaces/java_tests.rs) |
| JAX-RS | Resource `@Path` and supported HTTP method annotations (`javax.ws.rs` or `jakarta.ws.rs`), with a readable application prefix when declared. | [JAX-RS routes](../src/interfaces/java_tests.rs) |
| axum, actix-web | Recognized axum `.route` registrations and supported actix-web route attributes and builder registrations. For axum, prefixes from `.nest` aren't added to the route yet ([#1985](https://github.com/SquashMerge/trellis/issues/1985)). Not arbitrary dispatch or configuration callbacks. | [Rust route extraction](../src/interfaces/routes.rs) |

### HTTP clients

| Language | Recognized forms | Fixture tests |
| --- | --- | --- |
| JavaScript / TypeScript | `fetch("/health")`, axios, and supported request wrappers, including [wrappers configured in `.trellis/rules.toml`](architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788). | [Client extraction and matching](../src/interfaces/js_tests.rs) |
| Python | `requests.get`, `httpx.get`, and other supported calls with readable methods and paths. | [Python client matches](../src/interfaces/python_tests.rs) |
| Java | JDK `HttpRequest.newBuilder` and supported Spring `RestTemplate` / `WebClient` calls. | [Java client matches](../src/interfaces/java_tests.rs) |
| Rust | `reqwest::get` and supported `ureq` and `hyper` request forms. | [`reqwest_calls_match_actix_routes`](../src/interfaces/calls.rs), [Rust client sites](../src/interfaces/rust_client_tests.rs) |

An endpoint may show a handler span rather than a named function. A client or server site with no match is not proof that the endpoint is unused or unreachable. For the matching rules and constraints, see the [HTTP interface contract](architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788) and the [matched and one-sided MCP fixture](../tests/mcp/apps.rs).

### Angular project coverage

`scip-typescript` follows references in the root `tsconfig.json`, including Angular-style `tsconfig.app.json` and `tsconfig.spec.json`. Trellis widens entry-only project configurations so more source can be considered and reports low coverage rather than assuming every file was indexed. This is **TypeScript project coverage**, not an Angular template or dependency-injection graph. See [producer project settings](producers.md#project-settings-and-overrides) and the [project-plan fixture](../tests/producer/producer_plan.rs).

## Check your checkout

1. From the checkout, run `trellis producer doctor` to check the producer and prerequisites. **Ready** means the producer can be used; it does not mean an index was imported or is fresh. Follow the [producer setup](quickstart.md#5-add-semantic-evidence) if you need semantic bindings.
2. Call [`trellis_explore`](mcp-tools.md#trellis_explore) with `{"schemaVersion":1,"kind":"workspace","target":"."}` to see detected languages, apps, and the state of semantic evidence. For `index_not_ready` or `building` on a cold checkout, follow the [retry guidance](mcp-tools.md#errors-and-what-to-do-next). To inspect semantic evidence from the terminal, use `trellis status`; it is not an app inventory. The [status guide](quickstart.md#7-read-the-results) explains the coverage and freshness labels.
3. To list production HTTP evidence, use `{"schemaVersion":1,"kind":"workspace","target":".","aspects":["endpoints"],"detail":"full"}`. In the `endpoints` section of `data.sections`, check `meta.endpoints.query.extracted`: `false` means extraction did not run. Look here for `ANY` routes (for example Django or Next.js `pages/api`); a direct method-and-template lookup does not select `ANY` rows. The list defaults to 20 endpoint rows per page. Until the section's `page.nextOffset` is `null`, send the same request with that value as `offset` and the answer's `basis` as `expectedBasis`. A workspace row shows at most five `callSites`; compare the sample with `callSiteCount` to see whether more were found.
4. For a route recorded with a concrete method, call Explore with that method and exact route template, for example:

   ```json
   {"schemaVersion":1,"kind":"endpoint","target":"GET /items/{id}","aspects":["endpoints"]}
   ```

   The exact lookup shows the handler if known and at most 50 `callSites`. If `callSiteCount` exceeds the sample, request only the `callers` aspect for that endpoint to list its matched sites; follow that section's `page.nextOffset` with the same `expectedBasis` paging procedure. These are only the sites Trellis matched, not all possible runtime callers.

   For ordinary symbol queries, [native call-list status](mcp-tools.md#how-a-list-of-calls-stands) explains `complete`, `listed`, `gaps`, and `reasons`. Those are not HTTP match statuses. Even `complete` with zero symbol callers [does not prove the symbol is unused](known-limitations.md#what-complete-leaves-out).

If you use the browser, start with [Architecture, Sequence, or Files](quickstart.md#3-what-each-view-shows). See [platform and installation requirements](quickstart.md#1-install) separately from source-language support.

## Gaps and benchmarks

- **Not covered by HTTP matching:** GraphQL field → resolver ([#1974](https://github.com/SquashMerge/trellis/issues/1974)), gRPC stub → registered method ([#1975](https://github.com/SquashMerge/trellis/issues/1975)), and application messages between queues, topics, or event handlers ([#859](https://github.com/SquashMerge/trellis/issues/859)). A visible `POST /graphql` or webhook route only covers the HTTP leg; it does not establish field dispatch or an external webhook subscription.
- **Fixture-backed is not benchmarked.** A passing fixture establishes the behavior it exercises, not a framework-wide compatibility guarantee, faster indexing, or improved agent accuracy. [Agent benchmarks](https://github.com/SquashMerge/trellis/issues/1377) are a separate measure; this page makes no framework-level speed or accuracy claims.

When adding a capability here, name the source pattern, prerequisites, a consequential limit, and the test that exercises it. Keep proposed adapters in the backlog until that behavior lands.
