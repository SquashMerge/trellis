# Architecture view

> **Amending this contract:** a new amendment goes in its own file under
> [`docs/amendments/`](amendments/README.md), linked from the rule it changes (#1388).
> Amendments made before #1388 stay where they are.

> **Summary (not part of the contract).** Contract for the browser Architecture and Deviations tabs and HTTP interface detection. To write rules, see [Architecture rules guide](rules-guide.md).
> - The daemon computes each revision and rules file in the background. Reads wait briefly, then answer `building`; some path-scoped MCP and CLI reads compute their own. Counts match `trellis rules check`.
> - Browser edits to `.trellis/rules.toml` need a confirmed diff preview and fail if the file changed meanwhile.
> - Later amendments apply; they are linked at the rule or written into the page.
> - Text below that names an older MCP tool, such as `trellis_rules_check`, `trellis_references` or `trellis_endpoints`: those tools are removed in 0.3 ([#1744](amendments/mcp-readonly-pilot-contract/1744-remove-legacy-catalog.md)). The rows, verdicts and failures defined there still apply to `trellis_explore` and the CLI.
> The rules below win.

**Contents**
- [Layers and evidence](#layers-and-evidence)
- [Amendment (#783): apps in the Architecture view](#amendment-783-apps-in-the-architecture-view)
- [The app switcher in Treemap, Classes and the Files tree (#852)](#the-app-switcher-in-treemap-classes-and-the-files-tree-852)
- [Apps and HTTP interfaces: data and extraction (#784, #788)](#apps-and-http-interfaces-data-and-extraction-784-788)
- [Module chips and counts (#424)](#module-chips-and-counts-424)
- [Deviations tree (#786)](#deviations-tree-786)
- [One computation per revision (#556)](#one-computation-per-revision-556)
- [Summary and detail reads (#448)](#summary-and-detail-reads-448)
- [Review and authoring](#review-and-authoring)
- [Metrics](#metrics)
- [Revision and rendering boundaries](#revision-and-rendering-boundaries)

Architecture is a tab in Diagrams for reviewing dependencies and authoring reviewed
exceptions in the checkout. It shows authored layer bands and directed module references:
**structural references · syntax evidence**, plus call and type bindings of each
language's selected semantic producer where one is imported
([#523](rules.md#semantic-bindings-523)): fresh ones, and possibly stale ones labelled
`possiblyStale` until a producer re-run replaces them (#936, owner ruling 2026-11-12). A native module is one
indexed file with its full `(sourceSetId, language, path, sid)` identity. Paths are labels,
not inferred package names or identities; module chips (below) only group them for display.

## Layers and evidence

The fixed checkout file [`.trellis/rules.toml`](rules.md) supplies all layer names,
membership and order. Smaller integer orders appear above larger ones. Equal orders are
separate peers. Shared layers sit beside the ordered stack and remain separate. Empty
layers stay visible. Unassigned modules are explicitly **Unassigned / unknown** outside
the stack; Trellis does not guess membership.

Missing rules or a configuration without layers shows setup help for the existing
`trellis_propose_rules` MCP prompt. The browser does not call a model. Authoring
requires an existing valid rules file. Editing or removing authored exceptions does not
require layers or current matching instances; new layer-pair exceptions require
positively witnessed production deviations.
Invalid or ambiguous rules show the located `invalid_rules` diagnostic, including the
fixed path, line and column, without a partial diagram.

Layer edges count reference **sites**, not module pairs or rule-check instances.
Production references are solid. Test references are dashed and toggleable. Site
roles ([rules](rules.md#production-and-test-evidence)) determine this split: `cfg(test)` is test, while `cfg(feature="test-support")`
remains production under Decision 0011 unless the rules file names the feature in
[`test_features`](rules.md#amendment-988-test-features). The **Test-only edges** overlay does not change production reference totals,
policy or metric role selection. The separate **Include tests and fixtures in metrics** checkbox changes heat
without changing which reference edges are shown.

Downward references, including skipped orders, conform. Upward references deviate.
Cross-peer and shared-to-ordered references deviate by default; the independent
`layer_policy` overrides may allow them. Incoming references to shared conform.
Reviewed exceptions retain their underlying verdict and reason. Upward counts carry
the word **deviation** as well as error color; peer/shared deviations are not called
upward references. Same-layer sites remain in evidence totals rather than module arrows.
Unassigned endpoints and unresolved sites remain explicit unknown evidence.
(#783: a checkout with two or more apps draws one layer stack per app; see
[Amendment (#783)](#amendment-783-apps-in-the-architecture-view).)

## Amendment (#783): apps in the Architecture view

**Status: owner-ratified 2026-11-07 (#783).** The rules side is
[rules.md Amendment (#783)](rules.md#amendment-783-apps-and-per-app-layers): app detection,
the `app` and shared `apps` layer keys, order compared only within an app, and the
`cross_app` verdict. This section says what the view and its reads must keep true. The
switcher and the drawing are [#789](https://github.com/SquashMerge/trellis/issues/789) and
[#790](https://github.com/SquashMerge/trellis/issues/790). The data is
[#784](https://github.com/SquashMerge/trellis/issues/784).

- **Apps are detected or authored, never guessed.** (#794: an app can also be authored in
  `.trellis/rules.toml`; see [rules.md Amendment (#794)](rules.md#amendment-794-authored-apps).
  The proposal prompt may draft authored apps for review; the browser never does.) The
  summary lists the apps,
  each with its name, its kind, its manifest path, its roots and its entries. A detected app's
  kind is `cargo`, `npm`, `python`, `maven` or `gradle`; an authored app has no kind or
  manifest path (see
  [Apps and HTTP interfaces](#apps-and-http-interfaces-data-and-extraction-784-788)). It also
  gives each layer its app: `layers[].app` for an ordered layer, the served
  apps for a shared layer. #784 fixes the exact fields. The view never draws a layer or an
  app that `rules.toml` and the manifests don't define. It has no function-level layers:
  layers stay whole files.
- **One stack per app.** An app's view draws that app's ordered layers, including its hidden
  ones, by their own `order`. It also draws the shared layers that serve the app. With zero
  or one app, the view is the single stack above, with the same per-destination `↑` badges
  (see the #789 badge amendment under the band headers).
- **An app with no layers yet** lists its files as unassigned, under that app, and shows
  the `trellis_propose_rules` setup help.
- **Tooling, test harnesses and fixtures are hidden layers of their app, not apps** (#524).
  They wait in that app's hidden-layer note and its toggle. There is no app chip for them.
- **Unassigned files are listed per app,** by the most specific containing app root, plus
  a "no app" group. They are never dropped. The checkout-wide unassigned count is unchanged.
- **No cross-app arrows inside a stack.** A reference between layers that share no app is
  not drawn as a layer arrow or counted as a deviation. It is an `unknown` `$layers`
  instance with reason `cross_app`, counted with the other unknowns and listed in the review
  list. Interface edges between apps wait for
  [#686](https://github.com/SquashMerge/trellis/issues/686). (#1131: an app that declares
  `may_use` of another app's layers has those pairs judged, `conforms` or `deviates`, and
  counted under `noApp`; they still draw no layer arrow. See
  [rules.md Amendment (#1131)](rules.md#amendment-1131-import-specifier-mappings-and-declared-cross-app-use).)
- **Counts equal the CLI per app.** A band's counts are sums over that app's `$layers`
  instances on the same pin and rules hash. A cross-app pair is a deviation only when a
  declared `may_use` judges it (#1131), and such a deviation counts under `noApp`, not under
  either app: the apps' deviation totals plus `noApp.counts.deviates` make
  `rules.counts.deviates`. A deviation involving a shared layer counts under each app that the
  pair's layers have in common.
- **Exceptions are unchanged:** one file pair, previewed and applied through the existing
  routes.

## The app switcher in Treemap, Classes and the Files tree (#852)

[#852](https://github.com/SquashMerge/trellis/issues/852) gives Treemap, Classes and the Files
tree the switcher Architecture has: All apps, then one choice per app name, in the same order and
words. There is one choice for the page. Choosing in any view, Architecture included, changes it in
all of them. It is kept in memory only, and a new checkout starts at All apps.

- **One assignment.** The apps and each file's app come from the Architecture summary at the
  shown pin and rules: each module's `app`, which is the assignment the rules check uses (through
  the file's layer, else the most specific containing root). A path the summary has no module
  for, such as an unindexed file or a folder, is assigned by the roots alone. The views read the
  same cached summary as Architecture. With no ready summary that has two or more apps (no rules
  file, rejected rules, a single app, or while it builds), there is no switcher and every view
  shows the whole checkout. A summary for an older pin, session, checkout or rules epoch never
  draws a switcher. As in Architecture, a summary without the chosen app ends the choice, and the
  choice does not come back when the app does.
- **All apps** shows each view as it was before #852.
- **One app** filters each view to that app's files. Treemap draws them, and its summary says
  `in this app`. A new choice starts at the whole checkout; a new assignment for the same choice
  keeps the directory. Opening a file from Architecture into Treemap switches to the file's own
  app, or to All apps when the file is in no app. The Files tree (the directory tree, the indexed
  list and filter matches) lists the app's files and the folders that hold them, lie in its roots
  or lead to them. Classes lists the app's classes for a name search, passing over at most ten
  pages of other apps' classes per search. A file's own class list and a drawn diagram are not
  filtered.
- **Unassigned files are listed, never dropped.** A file with no layer belongs to its root's app,
  so it is listed under that app. A file in no app is listed under All apps. Every filtered view
  counts what it leaves out and says that All apps shows it.

## Apps and HTTP interfaces: data and extraction (#784, #788)

**Status: proposed (owner-delegated, run 803).** This section says what the summary and
detail reads carry for apps ([#784](https://github.com/SquashMerge/trellis/issues/784)) and
for HTTP interface evidence ([#788](https://github.com/SquashMerge/trellis/issues/788)). The
drawing is #789 and #790. App detection and the counting rule are in
[rules.md implementation notes (#784)](rules.md#implementation-notes-784); the evidence
meaning is the [contract-v1 #788 amendment](semantic-evidence/contract-v1.md). Detected app
kinds are `cargo`, `npm`, `python`, `maven` and `gradle` (owner rulings 2026-11-08 and
2026-11-10); `python` apps are detected from `pyproject.toml`
([#807](https://github.com/SquashMerge/trellis/issues/807)), and `maven` and `gradle` apps from
runnable `pom.xml` and Gradle build modules ([#854](https://github.com/SquashMerge/trellis/issues/854)).

**Summary fields.**

- `apps[]`: one entry per detected manifest, in manifest-path order, each with its `name`,
  `kind`, `manifest`, `roots`, `entries`, `counts` (production `$layers` and other rule
  instances given to the app, equal to the CLI's `apps[].counts`), `languages`, `fileCount`,
  `unassignedFileCount` and `source: "manifest"`. `fileCount` and `unassignedFileCount` count
  the modules whose app is this one. `languages` lists their languages, leaving out modules in
  an authored `display = "hidden"` layer, such as fixtures (#909). (#794: authored apps come first, by name, with
  `source: "override"`, `kind` and `manifest` null, `entries` empty and `roots` as authored,
  possibly several; a detected app an authored root shadows is not listed. The browser labels
  an authored app "Authored in .trellis/rules.toml" where a detected one says "Detected from
  <manifest> (<kind>)", and lists every root. See
  [rules.md Amendment (#794)](rules.md#amendment-794-authored-apps).)
- `modules[].app`: the app name of the module's file, or null.
- `layers[].app` and `layers[].apps`: the authored values, or null.
- `noApp`: `{counts, unassignedFileCount}`. It is null only in the summary head, before the
  rules are ready. With no detected app it holds every count. The two numbers count different
  things:
  - `counts` counts production **rule instances** that belong to no app. They are `cross_app`
    pairs and pairs a declared `may_use` judges (#1131), pairs between layers that share more than one app, rows attributed by a file that
    is in no single-app layer and outside every app root, and every instance when no app is
    detected.
  - `unassignedFileCount` counts **files** with no layer that lie outside every app root.
  - With every app's counts, `counts` sums to `rules.counts`, field by field.
- `interfaces[]`: one entry per ordered pair of apps `(client, server)` with at least one
  matched call, ordered by the client's inventory index, then the server's. With fewer than
  two apps it is empty. Each entry is:

  ```text
  {client,server,kind:"http",
   ends:[{clientLayer:string|null,serverLayer:string|null,routes:UInt,callSites:UInt}],
   wrappers:{callees:["api","request","api.request","owner.request","fetch","axios",...],
             prefix:{client:"/api/",server:"/api/checkouts/{root}/"}},
   counts:{matchedRoutes,callSites,serverOnly,clientOnly,
           confidence:{exact,template,wrapperInferred,unresolved}}}
  ```

  `wrappers.callees` lists the built-in wrappers, then `fetch` and `axios`, then every
  wrapper configured in `.trellis/rules.toml` (#855).
  `client` and `server` are app names. An end's app is the app of its file and layer under
  the `bucket` rule's file attribution. `ends[]` groups matched pairs by the layer of the call
  site and the layer of the handler (null sorts last): `routes` counts distinct routes and
  `callSites` counts call sites. `counts.confidence` counts call sites, matched and
  client-only. `serverOnly` is the number of the server's routes that no call matched, and
  `clientOnly` the number of the client's unmatched calls.
- Summary `edges` omit `cross_app` instances. They stay in `rules.counts.unknown`. Edges also
  omit the pairs between apps that a declared `may_use` judges (#1131); they count in
  `rules.counts` and `noApp.counts` by their verdict.
- A single-app checkout whose app root is a subdirectory, and which has unassigned files
  outside that root, reports part of its per-app output under `noApp`: `apps[0].counts`
  equals `rules.counts` only when no row's own file is unassigned and outside the app's root.

**Detail reads.**

- `kind=instances` gains an `app` filter. It matches the name of the instance's app (the
  `bucket` rule), and an app name that several apps share matches each of them.
- `kind=interfaces` pages the interface rows. Its filters are `client`, `server` and `list`
  (`matched`, `serverOnly` or `clientOnly`); any other value fails `invalid_request`. A reader
  passes `client` and `server` with every `list`. Paging, the pin and the `rulesHash` work
  as for the other kinds. The three item shapes are:

  ```text
  {client,server,list:"matched",
   entry:{method,pathTemplate,confidence,handler:H,callSites:[C]}}
  {client,server,list:"serverOnly",entry:{method,pathTemplate,handler:H}}
  {client,server,list:"clientOnly",
   entry:{method:string|null,pathTemplate:string|null,confidence:"unresolved",callSite:C}}
  H = {kind:"declaration"|"closure"|"dispatchArm",syntaxId:string|null,
       stableLookupKey:string|null,path,lines:{start,end},variant:string|null,
       layer:string|null}
  C = {document:{sourceSetId,language,path},range:{start,end},lines:{start,end},
       callId:string|null,caller:Caller|null,confidence,layer:string|null}
  ```

  `H.layer` is the layer that owns the handler's file and `C.layer` the layer that owns the
  call site's file; both are null when the file is unassigned. `lines` are 1-based and
  inclusive. `caller` is the measured caller of the call, as in rule evidence.
- Where two apps share a name, they are one group in the browser: one chip and one `app`
  filter value, with every manifest path listed.

**Extraction (#788).** Interface evidence is structural and read from the same admitted
snapshot as the rules. It is extracted only when two or more apps are detected (#794:
detected and authored apps together), with or without a rules file (#851: without one,
every detected manifest is an app, for MCP `trellis_endpoints`). Documents
with an evidence gap are skipped. Work is bounded; over the bound the read fails
`bounded_work`. Routes and calls are read only from indexed source files: `.rs`, `.java`, `.py`, `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.tsx`, `.mts` and `.cts`, in
lower case.
*Amended by [#2060: `.jsx` files are indexed](amendments/0020-typescript-language/2060-index-jsx.md).*
*Amended by [#1273: endpoint sites for resource rules](amendments/architecture-view/1273-endpoint-sites-for-rules.md): a resource rule also opens extraction, with test calls kept apart from the production calls.*

- **Server routes.** Rust axum `<expr>.route("/literal", <method-router>)` registrations
  with exactly two arguments. A method router is `get`, `post`, `put`, `delete`, `patch`,
  `head` or `options` applied to a handler, optionally path-qualified and chained; each
  (method, handler) pair is one route. `:name` is read as `{name}` and `*name` as `{*name}`.
  Routes are one per method and path template; the first by path and position wins.
  `.nest(..)` and `.merge(..)` are not followed yet
  ([#1985](https://github.com/SquashMerge/trellis/issues/1985)). An otherwise
  recognized route on a router nested under `/api` is listed without `/api`, so its path is
  wrong. `.merge(..)` adds no prefix, so it changes no path by itself.
- **Dispatch table.** A `match` on a two-element tuple inside `impl T { fn f(..) }`, with an
  arm of the form `(Method::M, "literal")`, is a dispatch table. The arm's variant `V` is the
  first `Self::V` or `T::V` in it, and arms nested inside the `_` arm give `<literal>/{*}`.
  An axum literal ending in `{*name}` whose named handler `F` calls `T::f(..)` is replaced
  by the table's routes: the literal's prefix plus the arm's suffix, with the arm's method
  (kept only if the registration includes it). Such routes are marked as coming from the
  table, which makes their matches `template`.
- **actix-web routes (#858).** Read in Rust documents that mention `actix_web` or `web::`:
  - a route attribute on a function: `#[get("/p")]` (any method above, optionally
    `actix_web::`-qualified) or `#[route("/p", method = "GET", method = "POST")]`; the handler
    is the function;
  - `<App or Scope>.route("/p", R)` and `web::resource("/p").route(R)`, where `R` is
    `web::<method>().to(h)`, `web::method(Method::M).to(h)` or
    `web::route().method(Method::M).to(h)`, with other links such as `.guard(..)` between.
    An `R` without a readable method (`web::route().to(h)`, `resource.to(h)`) is not a route;
  - prefixes: a registration inside the arguments of a call on a `web::scope("/p")` chain is
    under `/p`, and scopes nest. A function with a route attribute is under the prefix of
    each `.service(f)` (or `.service(path::f)`) that names it, in any document, matched by
    name; with no such registration it is at its own path. A scope whose prefix is not a
    literal hides the routes under it. A registration counts only on a proven chain: one that
    starts at `App::new()` (always the root), at an inline `web::scope(..)` or at
    `web::resource(..)`. Any other receiver, such as a variable bound to a scope, is mounted
    at an unknown prefix, so nothing registers under it or in its arguments.
    `.configure(..)` is not followed, and nothing in its callback registers.
  - the expansion of attributed routes under their prefixes is charged to the work bound
    before it is built.
  - `{name:regex}` is read as `{name}`; a last segment `{name:.*}`, `{name:.+}` or
    `{name}*` as `{*name}`; an unbalanced brace makes the path unreadable and the
    registration is not a route. Handler identity, exclusions and the one route per method
    and template rule are as for axum.
- **Python server routes (#856).** Read from production Python documents. Objects, mounts
  and views are followed only through bindings that resolve; anything else registers
  nothing, never a route at the root.
  - **Bindings.** A name is read only when it is bound exactly once in its document: no other
    assignment, `+=`, import or alias, parameter, `for` or comprehension target, `with .. as`,
    `except .. as`, walrus, `global`, `class`, `def`, `match` pattern or deletion of that name
    anywhere in the document. A module-level `from m import *` hides every name bound before
    it, and one inside a function or class hides every name of the document. A string
    constant is such a name bound by a module-level assignment. An object or view imported
    from another module must be bound in that module's own scope, not inside a function.
  - **Objects.** A Flask app is a name bound to `Flask(..)`, a blueprint to `Blueprint(..)`
    (with its `url_prefix`), a FastAPI app to `FastAPI(..)` and a router to `APIRouter(..)`
    (with its `prefix`), each class imported from `flask` or `fastapi` (`from flask import
    Flask` or `import flask`, then `flask.Flask`). Every Flask and FastAPI app is a root; a
    blueprint or router is reached only through registrations from a root.
  - **Routes.** On a Flask app or blueprint, `@o.route(rule, methods=[..])` (no `methods` is
    `GET`) and `@o.get/post/put/delete/patch(rule)`. On a FastAPI app or router,
    `@o.get/post/put/delete/patch/head/options(path)` and `@o.api_route(path, methods=[..])`.
    The handler is the decorated function. A `methods` value that is not a list, tuple or set
    of readable method names, or that a `**` splat may supply, registers nothing.
  - **Mounts.** Flask `parent.register_blueprint(bp, url_prefix=..)`: the registration's
    `url_prefix` replaces the blueprint's own, and a nested blueprint's prefix is joined to its
    parent's with one `/`. FastAPI `parent.include_router(router, prefix=..)`: the include
    prefix, then the router's own prefix, are prepended as written. Mounts are followed across
    documents through `import m`, `import a.b as m` and `from m import n` bindings: a relative
    import from the document's package, an absolute one from the one directory above the
    document that holds the module (two or more such directories are ambiguous, and resolve
    nothing), at most 16 deep. A prefix or object that cannot be read, or that a `**` splat may
    supply, mounts nothing. Only candidate documents are read: a module that mentions no
    framework word and is not a package `__init__.py` (such as a plain re-export module) is
    not parsed, so a mount that passes through it is omitted, never guessed.
  - **aiohttp (#952).** An application is a name bound to `web.Application(..)`, and a route
    table a name bound to `web.RouteTableDef()`. Both, and the `web.get(..)` forms below, are
    read through `aiohttp.web`: a `web` import or its alias, `aiohttp.web.X`, or a name
    imported from `aiohttp.web`. A router is `app.router` or a name bound to it. Routes come
    from:
    - `router.add_get/post/put/patch/delete/head(path, handler)`;
    - `router.add_route(method, path, handler)`, where `method` is a readable string: one of
      `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD` or `OPTIONS`, in any case. `TRACE` and
      `*` register nothing;
    - `app.add_routes([web.get(path, handler), ..])`, a list written in the call, with the same
      six methods as `add_get` and the others;
    - `@routes.get/post/put/patch/delete/head(path)` on a route table, even when no
      `add_routes` for that table is seen.

    Paths are read as for FastAPI: `{name}` and `{name:regex}` are `{name}`, one segment even
    for `{name:.*}`, and `{name:path}` as the whole last segment is `{*name}`. A brace inside
    the regex makes the path unreadable. Not read: `web.route`, `web.view`, `web.static`,
    `@routes.route`, `@routes.view`, `add_view`, `add_static` and `add_resource`.

    Sub-applications are not followed. An application that `add_subapp` or `add_domain`
    names, directly or as `module.app`, is left out with its routes. So is a route
    table when every `add_routes` seen for it, as `add_routes(routes)` or
    `add_routes([*routes])`, is on such an application. When the application or the table can't
    be resolved, as in `add_subapp("/api", make_app())`, its routes can be listed without the
    prefix, so their paths are wrong
    ([#1993](https://github.com/SquashMerge/trellis/issues/1993)).
  - **Django.** A module-level `ROOT_URLCONF = "pkg.urls"` in any document names a root
    urlconf; without one no Django pattern is a route. A urlconf's `urlpatterns` is its one
    module-level list or tuple, extended by module-level `+=` of lists. `path(route, view)` and
    `re_path(regex, view)` from `django.urls` are routes that answer `ANY`. `include(..)` of a
    module string, an imported module, a pattern list or an inline list mounts its patterns
    under the route, whose text is prepended as written; an include that cannot be resolved
    mounts nothing. The handler is the function the view resolves to, else the view's span.
  - **Normalisation.** Flask and Django `<name>` and `<converter:name>` (Flask's
    `<converter(args):name>` too) are `{name}`; FastAPI `{name}` and `{name:converter}` are
    `{name}`. The `path` converter is `{*name}` as the whole last segment, else `{name}`. A
    `re_path` regex must start with `^`; a final unescaped `$` is dropped, `(?P<name>..)` is
    `{name}` (`{*name}` for `.*` or `.+`) and an escaped punctuation character is itself. A
    `{name}` group body must provably never match `/`: literal characters other than `/`,
    `\d`, `\w`, `\s`, escaped punctuation other than `/`, and classes that exclude `/` (a
    positive class with no `/`, no range spanning it and no `\D`, `\W` or `\S`, or a negated
    class that names `/`), each optionally quantified. Inside a class only `\d`, `\w`, `\s`,
    their negations, `\n`, `\t`, `\r`, `\f`, `\v` and escaped punctuation are read; a
    numeric, hex, octal, unicode, named or unknown escape may denote `/`. Any other regex syntax (such as `.`
    inside a body, or `[^x]+`), an optional or repeated group, a brace in a Flask or Django
    route, or an unbalanced or unnamed placeholder makes the route unreadable. A `re_path`
    whose regex ends in an unescaped `$` matches only an empty remainder, so an `include`
    behind it mounts nothing.
  - **Bounds.** Every production Python document is scanned for candidate words, and each
    candidate is parsed and walked, all charged to the work bound. Each object's routes under
    each prefix it is mounted at, and each Django list under each include, are charged
    before they are built.
  - **Duplicates.** Python routes are one per method, template and registering document.
- **Spring MVC routes (#857).** Spring and JAX-RS routes are read in production Java
  documents that mention `Mapping`, `Controller` or `ws.rs`. Other production Java documents
  are read for the types these resolve to, such as supertypes. A controller is a class, not abstract, annotated `@RestController` or `@Controller` from
  Spring (imported singly or on demand, or written qualified); any other class or interface,
  such as a Feign client, registers nothing. Its routes come from `@GetMapping`,
  `@PostMapping`, `@PutMapping`, `@DeleteMapping`, `@PatchMapping` (the method of the name)
  and `@RequestMapping` (each `RequestMethod.M` of `method`, or `ANY` when `method` is
  absent; `M` is one of `GET`, `POST`, `PUT`, `DELETE`, `PATCH`, `HEAD` and `OPTIONS`, and
  `TRACE` is not read, so a `TRACE` mapping registers nothing). Each path of the unnamed value, `value` or `path` (one string or an array; none
  is the empty path) is joined to each path of the class prefix, for every method; the
  expansion is charged to the work bound before it is built. The class prefix is the first
  class-level `@RequestMapping` in Spring's search order: the class, its interfaces, then
  its superclass, each with its own supertypes. A method's mapping is the first one found
  for its signature in the same order, and the handler is the first declaration with a
  body. A signature is the method name and each parameter type in one canonical
  qualified form, however it is written: a package-qualified name as written; a type the
  document declares once, by its package and enclosing types; a single-type import; a type
  of the same package in its own file; or a known `java.lang` type. Overloads on distinct
  types with one simple name stay distinct, and `Id`, `a.Id` and an imported `a.Id` are one
  type. A parameter type that is not proven (declared twice in the document, qualified
  starting with a type name, a non-public type of another file, a type variable, or a name
  an on-demand import may supply) equals only itself; where such a signature and a
  different one of another type in the order share a name and parameter count, the method
  is unknown and registers nothing. Nothing is invented: a mapping, class prefix or method that cannot be read (a
  value that is not a string literal, a visible constant or a `+` of them; `value` and
  `path` together; a class-level `method`; a `method` other than `RequestMethod.M`; two
  mapping annotations), a composed or meta-annotation, or a mapping that a supertype which
  does not resolve could decide first, registers nothing, and nothing falls back to the
  root. A composed annotation is an annotation type of the snapshot (resolved as below)
  that carries a Spring mapping, itself or through another such type; written on a method
  or class, it decides that method or prefix as unknown, so no ancestor's mapping or prefix
  is inherited in its place. An annotation that resolves to nothing in the snapshot, such
  as `@Override`, is not a mapping. A supertype resolves only to one type of the snapshot: declared once in the same
  document, else named by a single-type import, else in the same package, in a file
  `<package path>/<Name>.java`; an on-demand import or a nested qualified name does not
  resolve. `Object` is `java.lang.Object`, which carries no mapping, only when no type of
  that name is declared in the document, imported singly or in the same package; a user
  `Object` resolves like any other type. Patterns follow Spring's `PathPattern`: `{name}` and
  `{name:regex}` match one segment and are `{name}` (a regex such as `.+` never spans
  segments), only a last `{*name}` is `{*name}`, and a `*`, `**` or `?` wildcard or an
  unbalanced brace makes the path unreadable.
- **JAX-RS routes (#857).** Read in the same documents, from `javax.ws.rs` or
  `jakarta.ws.rs`. A resource is a class, not abstract, with its own `@Path`. A resource method has exactly one
  of `@GET`, `@POST`, `@PUT`, `@DELETE`, `@PATCH`, `@HEAD` or `@OPTIONS`, with an optional
  `@Path`; a method with JAX-RS annotations but no single method annotation (a sub-resource
  locator, a custom `@HttpMethod`) is not a route. A method with no JAX-RS annotation of its
  own, nor on its parameters, inherits the first resolved superclass method, then interface
  method, that has one, as above. A JAX-RS annotation of its own is one of the JAX-RS
  package's annotations (`@Path`, a method annotation, `@Produces`, `@Consumes`, a
  `@*Param`, `@DefaultValue`, `@Encoded` and the like) or a composed annotation of the
  snapshot carrying `@HttpMethod`, `@Path` or a method annotation; a composed one makes the
  method unknown. The snapshot's one `@ApplicationPath` (a trailing `/*`
  dropped) prefixes every JAX-RS route; two different ones, or one that cannot be read,
  leave every JAX-RS mount unknown, and no JAX-RS route is registered. A last segment
  `{name:.*}` or `{name:.+}` is `{*name}` (a JAX-RS variable's pattern may span segments);
  `{name}` and other `{name:regex}` are `{name}`; `*` and `?` outside a variable are literal
  characters; `{*name}` is not a JAX-RS variable and makes the path unreadable. A servlet mapping outside the source, like a Spring context path, is
  not read. Routes are one per method, template and controller document.
- **Handler identity.** `handler.kind` is `declaration` when the handler names exactly one
  same-document function (the function's span), `closure` otherwise (the span of the handler
  expression), or `dispatchArm` for a table route answered by an arm that does not call
  exactly one same-document function (the arm's span). The answering arm is the first arm
  outside `f` that names `T::V` and does not use `unreachable!`, `panic!`, `todo!` or
  `unimplemented!`. If no arm answers, the handler is the declaration `F`. `variant` is the
  table variant `V` for every table route and null otherwise.
- **`syntaxId` and `stableLookupKey`.** They come from the innermost named callable that
  contains the handler (or the named function, for `declaration`), with keys from the
  declaration lookup keys. They are null when no named callable exists.
- **Client calls.** JavaScript and TypeScript calls to the built-in wrappers (there is no
  rules-file key for these; #855 adds `fetch`, axios and `[[interfaces.wrappers]]`, below):

  | Callee | Path | Method | Default |
  | --- | --- | --- | --- |
  | `api` | argument 0 | argument 1, a string literal | `GET` |
  | `request` | argument 0 | `method` in the object literal at argument 2 | `GET` |
  | `api.request` or `owner.request` | argument 0 | `method` in the object literal at argument 1 | `GET` |

  A string literal gives the path. A template literal gives its fragments with `{}` in place
  of each `${...}`. An escape sequence or any other expression makes the path unreadable. A
  readable path that does not start with `/` is not a client call. The path is cut at `?` or
  `#` and split on `/`; a segment containing `{}` is a substitution segment; a trailing empty
  segment is dropped. A method is unreadable when it is not a literal, when the options object
  has a top-level spread and no `method`, or when it is not one of `GET`, `POST`, `PUT`,
  `DELETE`, `PATCH`, `HEAD` or `OPTIONS` (after uppercasing). An unreadable path or method
  never matches and is `unresolved`.
- **JavaScript and TypeScript server routes (#855).** They are read from production
  documents.
  - **App objects.** A route is reached from an app object through its mounts. An app object
    is a `const`, `let` or `var` binding made by `express()`, `fastify()` (or `Fastify()`) or
    `new Koa()`, where the callee is imported or required from the `express`, `fastify` or `koa`
    package. Routers are bindings made by `express.Router()` (or a `Router` imported from
    `express`) or `new Router()` from `@koa/router` or `koa-router`. A router that no app object
    reaches registers nothing.
  - **Registrations.** On an express app or router, `x.get/post/put/delete/patch/head/options`
    and `x.all`, and the chain `x.route(path).get(h).post(h)`. On fastify, the same methods and
    `x.route({method, url, handler})`, where `method` is a string or an array of strings. On a
    Koa router, the same methods, `del`, and the named form `router.get(name, path, h)`. The
    path is argument 0. It is a string, a template literal or a `+` of them, with `const`
    bindings and imported constants resolved. The handler is the last argument, or the
    `handler` of a fastify options object. `all` registers the method `ANY`.
  - **Mounts.** express `use([path,] ...routers)`. Koa `use([path,] router.routes())`, a
    router's `prefix` option, and `router.prefix(path)`. fastify
    `register(plugin, {prefix})`, where the plugin's first parameter is the child object. A
    plugin wrapped in `fastify-plugin` shares its parent's scope, so `prefix` does not apply to
    it (Fastify Routes reference, "Route Prefixing and fastify-plugin"), unless it is wrapped
    with `encapsulate: true`. Wrapper options that cannot be read register nothing. Passing an app or router to a function, such as
    `routes(app)` or `require('./routes')(app)`, makes that parameter the same object. Mounts
    are followed across relative imports and `require`, through `module.exports`,
    `exports.name` and ESM exports, at most 16 deep.
  - **Unreadable paths and patterns.** A path or prefix that cannot be read, or that uses
    pattern syntax (`?`, `+`, `(`, `[`, `{`), registers nothing under it. A `use` whose first
    argument has no readable value (an unbound name, a call, a conditional) mounts nothing.
  - **Object members.** An options object is read in write order. A spread, a computed key,
    or an accessor or method of the key's name may set that key to anything, so the key is
    unreadable until a later explicit member sets it. This applies to `prefix`, `url`,
    `path`, `method`, `handler`, `baseURL` and `encapsulate`.
  - **Normalisation.** `:name` is read as `{name}`, `*name` as `{*name}` and a bare `*` as
    `{*}`. The mount prefix and the path are joined with one `/` and no trailing `/`.
  - **Handlers.** A handler that names a function declaration, or a variable bound to a
    function, is that `declaration`, even across an import. Any other handler is a
    `closure`: its own span, inside the named callable around it.
  - **Next.js.** A `package.json` that depends on `next` (in `dependencies`,
    `devDependencies` or `peerDependencies`) makes its directory a Next.js root. Under it, or
    under its `src/`, two kinds of `.js`, `.jsx`, `.mjs`, `.cjs`, `.ts` or `.tsx` file are routes
    (`.d.ts` files are not):
    - `pages/api/**`, whose default export answers `ANY`;
    - `app/**/route.*`, whose exported `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD` and
      `OPTIONS` (function or variable declarations, or `export { h as GET }` without
      `from`) each answer their method.

    In the path, `[id]` is `{id}` and `[...rest]` is `{*rest}`. `[[...rest]]` gives two
    routes, one without the segment and one with `{*rest}`. Route groups `(g)` and slots
    `@s` are dropped. A segment starting with `_` or `(.` excludes the file, and so does a
    pages-router file named `_*`. `index` is its directory.
  - **Duplicates.** JavaScript routes are one per method, template and registering file.
- **JavaScript and TypeScript clients (#855).** Besides the wrappers above:
  - `fetch(path, options)`, including `window.fetch`, `globalThis.fetch` and `self.fetch`.
    The method is the `method` of the options object, as for `request`.
  - axios: `axios(config)`, `axios(url, config)`, `axios.request(config)`,
    `axios.get/delete/head/options(url, config)` and `axios.post/put/patch(url, data,
    config)` (and the `Form` variants). The same calls work on a binding made by
    `axios.create(config)`. The URL is the argument or the config's `url`. The method is the
    call's own, or the config's `method`, or `GET`. A `baseURL` in the call's config or the
    instance's config is joined before the URL. A joined match is `wrapperInferred`. An
    absolute URL or `baseURL` is not a client call, and an unreadable `baseURL` makes the path
    unreadable, as does a config member that may set it (see Object members). A verb method's
    own method wins over the config's. When any document mentions axios, an identifier call or
    an axios method name is read through its binding, across imports, whatever the calling
    file says.
  - **Constants.** Paths read `const` bindings, imported constants, template literals and
    `+`, with `{}` for any part that cannot be read.
  - **The wrapper's own call.** A `fetch` or axios call inside a named callable that has a
    wrapper's name (such as `api`) is the wrapper's own implementation, not a call.
  - **Configured wrappers.** `.trellis/rules.toml` may configure wrappers (owner ruling
    2026-11-10):

    ```toml
    [[interfaces.wrappers]]
    callee = "apiFetch"   # required: an identifier or object.property
    method = "options"    # "options" (default) or "argument"
    at = 1                # 1 to 8, default 1
    prefix = "/api"       # optional rooted literal the wrapper adds to every path
    root = "web"          # optional directory the wrapper applies under; default "."
    # app = "web"         # or: the app whose files the wrapper applies to (not with root)
    ```

    - **`method` and `at`.** With `"options"`, the method is `method` in the object
      literal at argument `at`. With `"argument"`, it is a string at argument `at`.
    - **`prefix`.** It has no query, fragment or pattern. A match through it is
      `wrapperInferred`.
    - **`root`.** It follows the `[apps]` root rules (#794). The wrapper applies to files under
      that directory.
    - **`app`.** It names an app of the effective inventory (owner ruling 2026-11-10). The
      wrapper applies to the files that rule evaluation assigns to that app: the one app of the
      file's layer, else the app whose root contains it. `root` and `app` are exclusive. An
      unknown or shared app name is a located rules error when the apps are resolved.
    - **Precedence.** For one callee, an `app` scope wins over any root scope, including a
      deeper one. A deeper root wins over a shallower one, and an unscoped wrapper (`.`) comes
      last.
    - **Matching.** A configured wrapper is matched only as assembled, never through the
      built-in `/api/` rule. It replaces a built-in wrapper with the same callee.
    - **Errors.** Each invalid entry is a located `invalid_rules` error, like any other rules
      error: an unknown key, a bad value, both `root` and `app`, the same callee twice for one
      scope, or more than 64 entries. `wrappers.callees` shows what took effect. A `package.json` configures no
      wrapper.
- **reqwest calls (#858).** Read in Rust documents that mention `reqwest`:
  `reqwest::get(url)` and `reqwest::blocking::get(url)` (`GET`); `c.get(url)`, `.post`,
  `.put`, `.delete`, `.patch` and `.head` (the method of the name); and
  `c.request(Method::M, url)` (method unreadable unless `Method::M` or a path ending in
  `Method::M`). The receiver `c` must be unambiguously a `reqwest` client, never by its name; a missed call
  is acceptable, a false one is not (#910). It is one of:
  - a chain from `Client::new()`, or from `Client::builder()`, builder methods, `.build()`
    and then `?`, `.unwrap()` or `.expect(..)`, each optionally followed by `.clone()`;
  - `self.<field>` inside a top-level `impl` (inherent or trait, generic arguments aside)
    of the top-level struct that declares the field, where that is the one field of its name
    in the document, it has the client type, the struct's name is declared once and
    imported nowhere in the document, and the document has no glob import at its top
    level (a glob inside a nested module, such as `#[cfg(test)] mod tests { use super::*; }`,
    cannot change what the top-level names resolve to);
  - a name bound exactly once in its function, before the call, by a parameter or `let`
    written with the client type. Any other binding of the name in the function (a
    rebinding, `let` without a type, destructuring or shorthand field, `match` arm or guard
    pattern, closure parameter, `for`, `if let`, import, or a named item such as a block's
    `const`), or any glob import in the function, makes it ambiguous.

  The client type is `reqwest::Client` or `reqwest::blocking::Client`, seen through `&`, or a
  name (`Client`, or the alias of `Client as Http`) imported from `reqwest` at the top level
  of the document that nothing else in the document declares: no other import, item (`mod`,
  `struct`, `type` and so on) or name in a generic parameter list, and no glob import
  below the top level. Nested modules, type
  aliases, generics and types from other documents are not read. The URL, looked through
  `&`, is a string literal without escapes, a visible constant, or a `format!` whose
  substitutions are read where they are a string literal or a visible constant with no
  format specification (`{x}`, `{}`, `{0}`), and are `{}` otherwise: a fill, width,
  precision or mode such as `{x:0>3}` or `{:?}` is always `{}`. A visible constant is a
  `const` or `static` string at the top level of the document, its name declared nowhere
  else in it (no other `const` or `static`, and no `use` import or alias, parameter,
  closure parameter, `let`, `match`, `if let`/`while let` or `for` pattern that binds it),
  read from a call outside every inline `mod`. A glob import (`use a::*`) anywhere below the
  top level may bind any name, so it makes every constant of the document unreadable; a
  top-level glob does not, since the top-level item shadows it; any other identifier is
  unreadable. Each substituted value is charged to the work bound before it is copied. The
  path is what follows the host of an `http://` or `https://` URL (`/` when there is none), or the text itself when it starts
  with `/`; a URL that starts with a substitution, or anything else, is unreadable and
  `unresolved`. The path is cut at `?` or `#` and split as above.
  *Amended by [#1274: Rust HTTP clients as endpoint client sites](amendments/architecture-view/1274-rust-http-clients.md): `ureq` and `hyper` builders are read too, as are `TRACE` and exact uppercase string methods; a call is a resource rule site only when its crate is conservatively proved to be an external package of the calling crate (edition 2018 or later, nothing in the crate spelling the name where it could bind it, no glob import around the call but an inline module's `use super::*`), and `trellis_endpoints` is unchanged.*
- **Python clients (#856).** Read in production Python documents that mention `requests` or
  `httpx`:
  - `requests.get/post/put/delete/patch/head/options(url)` and `requests.request(method,
    url)`, the same functions on `httpx`, and `httpx.stream(method, url)`, called through the
    module (`import requests`, `import httpx as h`) or a function imported from it (`from
    requests import post`);
  - the same methods on a client: `requests.Session()` (or `session()`), `httpx.Client(..)`
    or `httpx.AsyncClient(..)`, written inline or bound once by an assignment or by `with`
    (or `async with`) `.. as c`. `self.session` and other attributes are not read.
  - **Method.** The function's own, or for `request` and `stream` a readable string argument
    (`method` or argument 0) after uppercasing; else unreadable.
  - **URL.** `url` or its argument position. A string literal (no escapes, no bytes), a visible
    constant (see Bindings above), an f-string, `+` and implicit concatenation, `%` with a
    tuple, a single value or a dictionary, and `.format(..)`, with `{}` for any part that
    cannot be read. An f-string substitution, a `%s` or a `.format` field is read only without
    a conversion, format specification, flag, width or `=` (`{x:03}`, `{x!r}`, `%5s` are
    always `{}`). A `*args` or `**kwargs` may supply any argument or key not written, and a
    dictionary splat or unreadable key hides the keys written before it. Each substituted
    value is charged to the work bound before it is copied, and cancellation is checked for
    each substitution.
  - **Path.** An `http://` or `https://` URL gives its path as for reqwest. A relative URL
    needs the client's absolute `base_url` (httpx), readable in full, and is joined to the
    base's path with one `/`; when the base has a path, the match is `wrapperInferred`. A relative URL
    without a base, or with an unreadable base (including one a `**` splat may supply), is
    unreadable and `unresolved`.
- **Java calls (#857).** Read in production Java documents that mention `java.net.http`,
  `RestTemplate`, `RestOperations` or `WebClient`:
  - `HttpRequest.newBuilder(..)` chains that end in `.build()`: the method is the last of
    `GET()`, `POST(..)`, `PUT(..)`, `DELETE()`, `HEAD()` or `method("M", ..)` (`GET` when
    none, unreadable for any other `method`); the URL is the last `.uri(..)`, else the
    `newBuilder` argument, through `URI.create(s)` or `new URI(s)`.
  - `RestTemplate` (or `RestOperations`) `getForObject`, `getForEntity`, `headForHeaders`,
    `postForObject`, `postForEntity`, `postForLocation`, `put`, `patchForObject`, `delete`
    and `optionsForAllow` (the method of the name), and `exchange` and `execute` (method
    `HttpMethod.M` at argument 1, else unreadable); the URL is argument 0.
  - `WebClient` `get()`, `post()`, `put()`, `delete()`, `patch()`, `head()`, `options()`
    and `method(HttpMethod.M)`; the URL is the argument of the `.uri(..)` that follows, and
    a call without one, or with a lambda, has an unreadable path.
  - A receiver is a client when every declaration of its name in the document (field,
    local, parameter, `this.name`) types it as one, by an import or a qualified name, or it
    is built inline: `new RestTemplate(..)`, `WebClient.create(..)`, or a
    `new RestTemplateBuilder()` or `WebClient.builder()` chain ending in `.build()`. Its base
    URL is the last `rootUri(s)` or `baseUrl(s)` of that chain (none without one), when every
    value the document gives the name agrees on it. A parameter, an injected field with no
    value, an injected builder without a base link, or values that disagree leave the base
    unknown. A `uriTemplateHandler(..)` or `uriBuilderFactory(..)` anywhere in the chain,
    before or after the base link, overrides it and leaves the base unknown.
  - A qualifier such as `HttpRequest`, `URI`, `WebClient`, `HttpMethod`, `RequestMethod` or
    the `String` of `String.format` is the library type only when it resolves as a type
    (imported, or written qualified; `String` is `java.lang.String` only when no type of that
    name is declared, singly imported or in the same package) and no value of that name is
    bound anywhere in the document: a field or enum constant, a record component, a local,
    a method, constructor, lambda or catch parameter, a pattern variable, a `for` or
    try-with-resources variable, or a single static import. A local or nested type of that
    name is a declared type and hides it too.
  - The URL text is a string literal without escapes, a visible constant, a `+` of them,
    `String.format(..)` or `"..".formatted(..)`; anything else is a substitution. A plain
    `%s` takes its argument; any other conversion, or a `%s` with an index, flag, width or
    precision, is a substitution. A visible constant is a `static final String` field (or
    an interface field) initialised with a plain literal, declared once in the document, of
    a type whose body encloses the use with no type in between that has a supertype (an
    anonymous class always has one), and bound by nothing else in the document: no local,
    parameter, catch, resource, `for`, lambda or pattern variable, enum constant, other
    field or single static import. A class's own constant is not visible in its own class
    annotations. Each part is charged to the work bound before it is copied. For the Spring
    clients a `{name}` URI template variable of a string URL is a substitution. A
    `java.net.URI` argument (`URI.create(s)`, `new URI(s)`) is sent as it is, without the
    client's base URL, so a rooted `URI` under a known or unknown base is unreadable.
  - An `http://` or `https://` URL is its own path, as for reqwest. A rooted path is as
    written with no base (or a base with an empty path), joined under the base URL's path
    with `ClientPrefix` joined (so its match is `wrapperInferred`), and unreadable when the
    base is unknown. Anything else is unreadable and `unresolved`.
- **Local JavaScript wrappers (#943).** Propagate paths through exactly one source-resolved,
  same-document `const` arrow declared before its call, with parenthesized plain identifier
  parameters and a returned built-in/configured request wrapper or fetch call. Each site's
  plain string literal arguments substitute by parameter identity; missing or other arguments
  contribute `{}`. Template-literal arguments, including herdr's architecture, details and
  methods suffixes, remain unresolved. TypeScript parameter nodes and bare-parameter arrows
  are currently rejected. Reject aliases, duplicate/shadowed bindings, writes, spread/default/
  rest/pattern parameters, outer argument spreads, nested callables, declarations, catch,
  alternate returns, eval and parse errors. No cross-document or second-level propagation.
  Global fetch roots must be unbound; a named wrapper transport may instead have one preceding
  same-document `const` binding in an enclosing scope. All other uses of either transport or
  wrapper name must be direct calls. This deliberately rejects unrelated same-name bindings
  and non-call receiver uses such as `window.x`. Inner spreads, unreadable options and supplied
  parameters forwarded outside the path (including shorthand properties) leave the method
  unreadable and cannot match either verb. Root paths before adding configured prefixes;
  dynamic-leading, relative and absolute-URL arguments cannot manufacture rooted paths.
  Index identifier uses once per document and memoize declaration/body/transport verdicts
  by declarator position; charge traversal and repeated substitution bytes before copying.
  Keep existing direct/body evidence. Every propagated match is `wrapperInferred`, even if
  the wrapper adds no prefix, under the proposed
  [confidence amendment](amendments/contract-v1/943-local-wrapper-arguments.md).
- **Segment matching.** Methods must be equal, or the route is `ANY`. A literal segment must equal a literal
  segment. A server `{name}` matches exactly one segment, and `{*name}` matches the rest.
  A client substitution segment matches only a server `{name}` or `{*name}`. If nothing
  matches as written, the call is matched again as assembled by the wrapper's prefix:
  `/api/` becomes `/api/checkouts/{root}/`, with `{root}` a substitution segment. That rule
  applies to the built-in wrappers only, never to a configured wrapper, `fetch` or
  axios, or to a Rust, Python or Java call.
  Among the matches the one with the most literal segments wins. Between equal counts, a route that names the method wins over an `ANY`
  route. Any other tie is no match.
- **Confidence.** `wrapperInferred` when the prefix was needed. Otherwise `template` when the
  call used a client substitution, or the route has a server `{name}` or `{*name}`, came
  from the dispatch table or is `ANY`. Otherwise `exact`. A call with no match is `unresolved`. A route
  takes its best call site: `exact`, then `template`, then `wrapperInferred`. The values are
  defined in the contract-v1 amendment.
- **Exclusions.** Documents whose file module has the `test` role, routes and calls whose
  innermost declaration has the `test` role, items under a `test-support` feature attribute,
  and routes that serve static assets (a handler that contains `include_str!` or
  `include_bytes!`) are not extracted.
- **Evidence, never proof.** Interfaces are never an input to `$layers`. A pair of layers in
  different apps stays `unknown` with reason `cross_app`, and the view makes no claim that one
  app calls another. Absence of a match proves nothing.

### Sequence hops across apps (#853)

A Sequence stays within its seed's app except at a matched interface. A client call that this
evidence matches to a route of another app is drawn as a labelled boundary hop into an «app»
lane for the handler's app: `POST /api/sequence · exact · structural match, not proof`. The
confidence always shows. An unresolved call stays a boundary, and a match within one app is
not a hop. **Open handler sequence** continues into the handler on demand. The Sequence reads
the interface evidence of its own revision from the owner's published core and never waits
for it; until it exists the status line says the interfaces are not measured yet. The DTO and
drawing are specified in [sequence-slice-contract.md](sequence-slice-contract.md#http-interface-hops-across-apps-853).

A hop inside a callback passed to a call (`browseRequest(async () => api("/api/sequence"))`) is
drawn too: the callback's body is shown as a `callback` block under that call when it holds a
hop or a cross-column call, and stays a boundary otherwise (#888,
[contract](sequence-slice-contract.md#callbacks-that-hold-an-interaction-or-a-hop-888)).

## Module chips and counts (#424)

The view always draws the full stack: every ordered layer, with the shared layers beside
it (#449). Only authored `display = "hidden"` layers and unhinted test or fixture layers
wait in the hidden-layer note. Deviations are highlighted and allowed arrows (conforming or
excepted) are dimmed; no layer or arrow is dropped to focus on deviations.

Layout (#525): each render fits as many chip columns as the canvas width holds, then sizes
the chips so the drawing fills the panel width without passing it (only a layout narrower
than its minimum scrolls inside the canvas). Titles, band headers and chips **wrap** at
separators (space, `·`, `_`, `-`, `/`, `.`) instead of being cut short; only a pathological
name longer than twelve wrapped lines is clipped, and the accessible name always keeps the
whole text. A band's count chips wrap onto further header lines when they do not fit one.
Arrow routing (#637): Pele lays out the bands and chips only; the view routes the arrows.
A **gutter** opens under each band row, and arrows run orthogonally through the gutters, so
no arrow segment crosses a band or a module chip: an arrow leaves and reaches a band only at
its border. Arrows between adjacent rows cross one gutter (straight where the bands overlap),
peer arrows dip into the gutter under their row, and arrows to or from the nearest shared box
run along a gutter to its side. A **long upward** arrow (one that skips a band row) runs in a
side channel left of the stack; a long downward arrow, or one to or from a farther shared box,
runs in a channel right of the stack (and a strip under the drawing to reach the box). Each count tag
sits in a gutter's tag rows on its own arrow, clear of bands, chips and other tags, never on a
band border. Arrow **width** grows with the arrow's reference-site count on a log scale, from
1.5 drawing units at one site to 7 at 1,000 or more, so one large edge does not swamp the
rest; colour keeps its meaning, the tag and the inspector keep the exact count, and the arrow
key under the drawing shows the width at 1, 10, 100 and ≥1000 sites. The channels count
toward the fitted width. This is layout only: records, counts and identities are unchanged.

All apps layout (#790, #850; owner decision 2026-11-09, amended by #949/#950, owner ruling 2026-11-12). With two or more apps, All apps draws
one column per app, side by side in **interface order**, each at least 352px with each gutter
between them as wide as its lanes need. **Never stack; scroll** (#949/#950, owner ruling
2026-11-12): with two to four apps the columns always sit side by side, and the canvas scrolls
horizontally when it is narrower than them. They stack only at the narrow-screen drawer width
(900px and under, where the Explorer and Inspector become drawers); five or more apps sit side
by side only when they all fit, else stack. The Herdr pane has no drawer, so it never stacks two to
four apps and scrolls them sideways. Interface order
(#949/#950, owner ruling 2026-11-12) starts from manifest order and places each server app
between its clients: the client with the most matched routes on its left, the next on its
right, and the rest after them; ties keep manifest order. Servers are taken in manifest order,
an app already placed beside an earlier server stays where it is, and apps with no interface
keep their manifest order. A gutter is `max(48, lanes × 6 + 2 × 8 + 8)` px, where `lanes` is the
number of interface ends it will draw as lines, counted from the drawable ends before any
column is drawn. An interface card floats in its gutter only when the gutter is at least a
card (176px) wide; otherwise it is listed under the grid. Each column is the same Pele drawing as
the one-app view, fitted to its column width (#860's stack span included), with its own
gutters and side channels. An interface end between **adjacent** side-by-side columns, with
both of its layers drawn as bands, draws
one overlay line in its own lane of the gutter, from its band's side straight across to the
partner band; any other end is named in words on its card. A column's **Shared** boxes sit on
the side away from its interface partners, so a line between ordered bands never crosses
them. The rule counts, per column, only those drawn lines, and the ones each side would cross: an end on an ordered band
crosses the Shared boxes when they are on the partner's side, and an end on a Shared box
crosses the ordered stack when the boxes are on the other side. The column takes the side
with fewer crossings; a tie, including a column with no drawn line or a stacked layout, keeps
the right, as in the one-app view. With two apps whose interface runs between ordered layers,
the left app's Shared boxes are on its left and the right app's on its right. A middle app with
partners on both sides takes the side with fewer lines; one with as many lines each way keeps
the right, and its lines on that side then cross the Shared boxes. On the left, the nearest
Shared box sits beside the stack, the long-upward channel runs between them, arrows to the
nearest box run left along a gutter to its side, a farther box is still reached through the
right channel and the strip under the drawing, and the `→`/`←` tags of shared arrows are
mirrored so a tag points the way its arrow runs. Band headers, the Shared header included,
wrap whole at separators and keep their size (AC26); no overlay line runs through a Shared
header when the boxes are away from the partner. The one-app view is unchanged.
When the panel width changes (window resize, inspector shown or hidden), the drawing
is laid out again after a short quiet period (150 ms), from the same response with no new
read, keeping the size cap, the inspector, the selected node and keyboard focus. The hidden-layer note
(`N hidden layers · M files · E production edges`, with its toggle) is laid out inside the
canvas directly under the drawing.

Nothing but the toolbar sits above the drawing, apart from loading and error states and the
one-line outcome of a rules edit. The heat legend and the arrow key sit
under it, with the coverage sentence said once (see below). The snapshot counts (`N file
modules · production / test-only cross-layer sites · Metrics`), the files not drawn under
the size cap, the heat exclusions and the rule-instance counts are behind the ⓘ.

An open band draws **one chip per module**, not per file. Bands start collapsed unless
their authored `display` is `"expanded"` (#391 ruling; see [rules](rules.md#layer-display-hint)).
A collapsed band draws one row of its module chips (a shared box: up to six stacked),
coloured by metric and hottest first, with a last chip counting the modules the row leaves
out; the band header opens it. Open bands charge the size-cap budget first, so summary rows
use only what remains and never fold a band the viewer opened. A module is a browser display
grouping computed from the existing response, not an identity or a new API field: the
first path component below the band's common directory, where a file and its same-named
directory form one module (`src/store.rs` and `src/store/**` are `store`), and a
directory's `mod.rs` or `__init__.py` is that module's root file. A one-file
module is that file's chip. Selecting a module chip opens it one level (its root file,
then nested modules) down to file chips; selecting a band header folds or opens it.
Chips show the module's maximum (minimum for Maintainability) displayed metric and its
measured file count; files without selected callables remain counted in a note.

Band headers show only the **non-zero** outgoing production reference-site counts as
compact chips: `↑` upward deviation (one chip per destination layer, see below) and `⇄`
peer or shared-outbound deviation in the error colour, then `↓` downward, `→shared`,
`allowed` (by `layer_policy`), `excepted` and `unknown`. Arrows between bands carry the same counts (`↑52`, `↓8 excepted`), with
the direction and verdict in their accessible names. These are sums of the summary
edges, so they equal the `$layers` instances' `referenceCount` from
`trellis rules check --format json` on the same pin and rules.

Counts are lower bounds whenever their source layer has unresolved sites (#449): a
reference that maps to no module draws no arrow. A bounded count reads `↑≥102`, and a bounded
highlighted (deviating or unknown) arrow also shows the share of its source layer's sites
that map to a module (`↑≥102 · 9% mapped`). The accessible name says the same in words.
These figures come from the summary's measured `references.coverage`, never estimates. Unknown-verdict arrows are drawn in neutral grey.
Each summary edge carries its own `coverage` (#523): its source layer and role's
`{sites, mappedSites, unresolvedSites, semanticSites, complete}`, where `complete` means no
site stayed unresolved. The arrow drops the `≥` exactly when `complete` is true, and its
accessible name says when the count rests on semantic bindings (`evidenceTier`
`semantic` or `mixed`). Semantic bindings resolve sites that structural conventions
cannot, so an imported producer is what usually turns a lower bound into an exact count.
A compact arrow key sits under the canvas with the whole snapshot's coverage, said once in
the view and inspector (`3,727 of 40,219 reference sites mapped to a module (9%) · ≥ counts
are lower bounds`, #525). The rule-instance counts (`740 of 1,095 production rule instances
unknown`) and the longer prose live behind the ⓘ.

The inspector opens on the counted review chips, **23 deviations · 156 unassigned ·
0 exceptions**, and every Architecture inspection keeps them at its head. The deviations
chip opens the Deviations tab (the tree below) on every edge, the one review path for deviations (#845, #965). The other
chips open the unassigned files and the authored exceptions. Deviations are `rules.counts.deviates`, unassigned files
are the full native module inventory with no assigned layer (including module-only files),
and exceptions is `exceptionCount`. The evidence disclosure separately labels
`rules.unassignedCount` as identities, including external packages. There is no refresh button: the
view re-reads when a new revision is selected or the rules change, not every time the tab
is opened (see the note below). A detail list
that fails with `rules_conflict` offers **Reload Architecture**. On narrow screens the
overview does not open the inspector drawer.

**Per-destination `↑` badges and interface stubs (#789, proposed (owner-delegated, run 803)).**
This amends the single `↑` chip above, in every stack. A band has one `↑` badge for each
destination layer it reaches upward: production `$layers` edges with the `deviates` verdict,
not excepted, to a layer with a smaller `order`. It reads `↑12 references · entry` (`↑≥12` for a
lower bound, `↑1 reference · entry` for one): the count is reference sites, the tree's unit after
#846 (owner ruling 2026-11-09, #845). It sums the summary edges, so the badges of a band add up to its former `↑`
chip. Each badge is its own focusable control, the next sibling of its band, and opens the
Deviations tab with that edge's chip pressed, no line selected and Calls only off. The `↓`
chip stays display-only.

In a one-app stack, a band that holds this app's end of an HTTP interface also carries a stub
read from `interfaces[].ends`: `→ <server> · N routes · M call sites` on the client end,
`← <client> · N routes` on the server end. Ends with no layer have no band and no stub. Several ends on
one server band can share a route, so that stub reads `≥N routes`. A stub is a button with
`aria-pressed`; selecting it opens the interface inspector (the ends, the counts, the wrappers,
the matched routes under a **Matched routes (N)** heading, N from the interface counts, then
the server-only and client-only lists, all loaded up front with no button, each route with
**Read handler source** and **Read call-site source**; #949/#950, owner ruling 2026-11-12) and shows the word `Selected` on the stub; while it is selected, its band's label also says
`client end` or `server end`. The app
inspector (name, languages and roots, a grid of files, layers, calls to each server app, deviations
and unassigned files, and the interfaces the app takes part in) is selected from an app column header in All apps (#790).

**Opening the tab again (#789, proposed (owner-delegated, run 803)).** This supersedes
"re-reads when the tab is opened again". Leaving the Architecture tab keeps the loaded
snapshot. Opening it again draws that snapshot without a read when nothing it rests on has
changed: the checkout, the session, the index pin, the aggregation, the metric population
and the rules epoch (a rules edit applied here, or a `rules_conflict`, advances it). Any
change re-reads, with the usual loading message. Choosing an app, selecting or clearing a
selection, and returning from the Deviations tab re-draw the held snapshot and never read.
The chosen app resets when the checkout changes.

The SPEC §9 size cap applies to chips: at most 40 per band or open module and 150 in
the whole diagram, counting every note. The rest of a list becomes one visible "N files
not drawn" note that opens the layer's complete file list in the inspector. Once the
budget is spent, further bands and modules stay folded and no more notes are added; the
ⓘ reports the total not drawn. Test and fixture layers without a `display`
hint stay in the hidden-layer note until **Include tests and fixtures in metrics** is on.

Click a module or select it with Enter/Space to inspect its identity, layer, captured
physical file lines, callable count, every metric, and its incident references and rule
instances (read on demand, [below](#summary-and-detail-reads-448)).

**Arrows and badges open the Deviations tab (#845, owner ruling 2026-11-09; #965).** Selecting an
arrow that the tree lists, a production `$layers` edge with the `deviates` verdict and no
exception (upward `↑` or peer and shared `⇄`), opens the Deviations tab with that edge's
chip pressed, no line selected and Calls only off, exactly as its band's `↑` badge does. The
tab's **Show on diagram** returns to the drawing with that edge's arrow pressed and focused. Any
other arrow (allowed, excepted, unknown or test-only) opens the edge inspector: its exact
contributing module pairs, production/test counts, verdict, exception and source-site
samples. The edge inspector lists no rule instances; the per-edge exception review it used
to open (a rule-instance list with checkboxes, **Select witnessed pairs** and **Add selected
exceptions**) is retired. Omitted sample counts stay visible;
sampling never changes totals. Explicit source actions read cached indexed text at
the displayed revision. They never fall back to the live file.

### Boundary calls to Sequence (#646)

For excepted references (and other arrows the edge inspector shows), the inspector groups sampled boundary call sites by
calling method. **Open sequence** opens that exact measured caller in Interactions and
highlights its boundary calls, scrolling the first visible call into view. If Interactions
hides a focused call, the notice offers **Show all steps**. Browser Back returns to the
Architecture selection. Authored exceptions offer **Inspect boundary calls** for the same
path without changing the exception.

A caller link requires a measured call's captured callable owner and stable lookup key.
Non-call syntax references and unavailable callers stay listed with a reason, without a
guessed method. Rules check/explain evidence carries the same caller key for MCP chaining;
it does not upgrade the target reference's evidence tier. Sampled counts remain sampled.

Status: proposed (owner-delegated, run 802). A generated Sequence link carries up to 50
repeated `callId` parameters for the highlighted calls. Reload, Back and Forward keep the
highlight: Back and Forward restore it from the in-memory entry, and a reload rebuilds it
from the link. A group of more than 50 calls highlights in memory only; its link omits
`callId`, and the status says that reloading shows the sequence without highlights.

## Deviations tree (#786)

Status: proposed (owner-delegated, run 802).

The Deviations tab shows a tree of every production deviation, found
without choosing an edge first. It reads `kind=instances`, `rule=$layers`, `status=deviates`,
`role=production`, `excepted=false` at the view's pin and rules hash, page by page, and
shows nothing if any page fails. The tree is a flat list of files, each with its functions
and then its lines, sorted by references; files are not nested under edges. A file row
carries the edges it reaches up or across, and the edge chips filter the list.

**Its own tab (#965, owner request 2026-11-12).** This supersedes the tree replacing the
drawing and its "← Architecture" link (#845). As in the Herdr mod (#939), Deviations is a top
tab after Architecture · Treemap · Sequence · Classes. It shows the tree, its edge chips,
filters and line inspector for the shown pin and the chosen app, with the app switcher above
it (the page's choice, shared with the other views) and Architecture's read state while the
snapshot is read; it draws no diagram. The Architecture review panel (exception drafts, the
unassigned and authored lists) sits above the tree while the tab is shown.

- **Entry points.** The review chip opens the tab on every edge. An app's deviation count in
  an All apps column header opens it on that app (the page's app choice), every edge. A
  deviating arrow or `↑` badge opens it on that edge. Each opens with Calls only off and no
  line selected. The tab chosen by itself shows the tree as it was left.
- **Show on diagram** replaces "← Architecture". It shows the Architecture tab; when the tree
  is on one edge, that edge's production deviation arrow (the first column that draws it in
  All apps) is pressed and focused. An edge with no drawn arrow shows the drawing unselected.
- **Link and history.** The tab is in the URL: `#deviations`, with `app=<name>` and
  `edge=<source>→<destination>` when chosen. The link carries no pin, so a reload or a link
  shows the tab at the shown snapshot; an app or edge the snapshot no longer has falls back to
  All apps or every edge. Entering or leaving the tab (its tab, an entry point or Show on
  diagram) adds a history entry, so Back and Forward return to it; a chip or app chosen inside
  the tab replaces the tab's own entry. A history entry for the tab from another snapshot or
  checkout is stale: as #951 rules, it strips the URL and opens the root view (Architecture)
  with no error.
- **A new snapshot.** A refresh to a new revision or rules file reads the tree again on the
  same chip.

- **Naming (#816).** A *deviation* is a rule instance, as on the review chip (**23
  deviations**). The tree's chips and Reaches up column count *references* (reference
  sites), in the design's compact form (#845): a chip reads `storage → indexing · 445` and a
  file's Reaches up reads `▲ indexing 403`; their accessible names say "references" (or
  "calls" under Calls only). Modules read `from → to`; "target" is used only for **Go to
  definition**, the resolved declaration.
- **Function names (#845).** A function row is the owner's stable lookup key without the
  file's `path::` prefix (`EvidenceResponse::architecture_config` under `src/store.rs`). A
  site whose smallest enclosing declaration is a closure (no name and no stable key) is
  listed under its nearest enclosing callable, read from the Files outline (`GET symbols`) at
  the view's pin, and its line panel says "(in a closure)". A callable is a named function,
  method or constructor, or a binding whose whole initializer is a function
  (`callableInitializer`); named variables, fields and types on the way are skipped (#860). A
  method reads `Type::name` from its `impl` block. A closure with no enclosing callable up to
  its file's root is "(module level)". At most 50 files are named per tree, counting the
  files read for line symbols; a file whose
  outline cannot be read keeps "(anonymous)", but an outline read that answers
  `revision_conflict`, `pin_expired` or `root_changed` is the tree's conflict, handled as below,
  and shows no tree.
- **Filters.** The chips are **All upward** (or **All deviations** when a peer or shared
  edge is listed) and one per edge, with `⇄` before a peer or shared edge. When a listed
  edge's source layer has unresolved sites, the chip still shows the mapped count and one
  line under the chips gives the reason: "Counts are references mapped to a file. Some sites
  in <layers> stayed unresolved, so their edges may have more." A line's tag is its
  classified relation kind (`relationKind`): `call`, `type use`, `import` or `reference`.
  **Calls only** keeps exactly the lines tagged `call`; type uses, imports and other
  references are hidden. A JavaScript or TypeScript `require(...)` or `import(...)` stays an
  `import` even when it carries a caller, so it is tagged `import` and hidden under Calls
  only; it can still offer **Open in Sequence**.
- **Counts.** A file's `referenceCount` and `kindCounts` are exact. Lines are sampled per
  file pair, calls first. A function's count reads `≥N` only when a file pair that feeds it
  has more sites (or calls) than are listed; a function fed only by fully listed pairs is
  exact. The footer says what `≥` means.
- **Line rows** read `L<line> <symbol>` with a kind tag and, on one line, `→ <file>:<line>` for
  the definition, or `→ <file> · file only` without a binding; the full path and the reason
  are the tooltip and the accessible name. The symbol is the definition's qualified name
  (`DaemonState::enqueue`, `Outer.run`), never its internal key: its written key without the
  path, where a Rust method's unnamed `impl` block reads its type from the same Files outline
  read that names closures (at most 50 files per tree), and is left out when that read fails.
  A site without a definition reads its spelling (#911).
- **One line per row (#911).** File, function and line rows never wrap: a long path, function
  or symbol is truncated with an ellipsis, and its tooltip holds the full text with the file
  (and, for a line, the call site and the definition).
- **Line actions.** One menu with the label "Line actions" opens from the `⋯` button, a
  right-click or Shift+F10: **Open in Sequence** (only when the line has a measured caller),
  **Go to call site**, **Go to definition** (only with a target), **Copy location** and
  **Add exception for this file pair…**. The exception note reads "Approves all N references
  from A to B, including future ones on this pair." and goes through the normal preview and
  confirm; once it is applied the pair leaves the tree.
- **Keyboard.** The tree has one tab stop. Arrow keys move and expand, Home and End jump,
  Enter or Space toggle a file or function, and Enter selects a line.
- **Hidden selection.** A filter that hides the selected line clears the selection and says
  "Selected line is hidden by this filter." **Clear filter** returns to All deviations with
  Calls only off and selects nothing. A line is never selected for the user.
- **Unknown.** "N unknown rule instances are not deviations." links to the existing
  **Inspect same-layer and unassigned references** view in the Architecture tab.
- **Open in Sequence and Back.** Open in Sequence from the tab keeps #940's opening note and
  Retry. The browser history entry, under the tab's link, keeps the chip, Calls only, the
  expanded rows, the selected line and focus. **Back** reopens the Deviations tab and
  reselects and focuses that line. If the line is gone it says "The selected line is
  no longer listed." and selects nothing.
- **Refresh and conflicts.** A moved revision (`revision_conflict`, `pin_expired` or
  `root_changed`) is handled like any stale Architecture read: the app reads "Architecture
  snapshot changed. Refresh status before reopening Architecture.", refreshes status, and
  the tab reads the tree again at the new head, on the same chip. Changed rules read "Rules changed since these deviations were loaded. Reload
  deviations."; a building index reads "Architecture is still building for this revision."
  **Reload deviations** re-reads and reopens the tree with the same chip and Calls only and
  no selection. Applying an exception does the same. A reset for any other reason,
  such as leaving the tab, drops that request; the tab then opens on its own chip.

## One computation per revision (#556)

The daemon computes what Architecture needs once per published revision and rules file, in the
background, on one per-checkout owner thread. A worker step that leaves a different head or
rules file from the last step hints the owner (#798), which compares the head and the rules
file's hash with what it last published and starts a build when they differ; a newer head stops a build that is under way. The owner builds every active runtime's
new head, with or without a rules file, so the first read after an activation or a publication
usually finds its result published (#798). One head's eager build is skipped (owner ruling
2026-11-27, "build the proper version of T10b", #1313): a native publication whose semantic
catch-up of that same head is queued, since the catch-up's publication supersedes it. The owner
builds on the catch-up's publication. It builds the skipped head itself as soon as a read asks for
it, so reads still answer at the catch-up head (#934), or when a catch-up unit ends without
publishing it. Each of these wakes the owner by signal, not a timer. Reads never compute the head: any number of them wait for
the same build, and each rechecks the pin and rules hash, so a new revision or an edited rules
file is never served from an older result. The build's last step is each file's app from the
whole checkout's evaluation, the one assignment of describe's `apps`, an `app` filter and
`trellis_endpoints`; the owner keeps it with the result, a repeating failure included, so a read
never repeats the whole checkout's projection and evaluation inside its own deadline (#1562). A
daemon restart or an idle checkout's retirement drops the result, and the next activation builds
it again.

A build reads every document's Architecture input fingerprints, and the native rows of every
document the owner does not keep (below), in one admitted read transaction. It parses the admitted documents and builds fresh catalogs, then reads semantic
rows in a second admitted read at the same pin (#1301, #1308). With an eligible prior core, this
second read queries only Dirty sources; it still builds the complete document and endpoint
eligibility index. Without a base, on a full-build gate, or with nonempty `[[rules]]` and selected
semantic evidence, it reads all sources. Full semantic reads for rules do not force reference
extraction for clean sources. A revision's rows are its own, so both reads see the same revision.
Each read ends before the next begins, and no read lease is retained while computing.
Native admission reports `reading`; semantic admission belongs to `resolving`. Publications never wait on the
Architecture read (owner ruling 2026-11-20, #1245): a live publication raises a write intent,
each of the build's reads gives its snapshot up at its next check, and the owner reads again only once
the publication has ended. A read that gives way publishes nothing. During a burst of edits
the Architecture view therefore lags, answering `building`, until the edits stop. The index
keeps its rollback (DELETE) journal (Decision 0008). A retirement waits for those reads at most,
never for the computing, and a read waits for the owner before it admits its own transaction.
A completed core keeps no source text, syntax trees or catalogs. Alongside per-source reference
rows (up to 50 sampled sites per edge, calls first), rule rows, metric rows and summaries, it
retains a DocumentKey-sorted dependency index: native and semantic input fingerprints, declaration
ID sets, complete endpoint documents, per-source Work and pre-sampling site counts, semantic
admission counts, and bounded ordered resolver charge plans. Global fingerprints cover manifests,
root configuration, producers, raw selections and the Rust, Python, JavaScript/TypeScript and Java
catalogs.

Beside its results, the owner keeps the native documents of its last Read A as auxiliary state
(#1315): source text, declarations, calls and control regions, with each document's stored
identity (its content-addressed version, graph and class projections and producer) and the
byte sizes its read charged. The next Read A lists every document's identity and reads only the
documents whose identity changed; a kept document gets the native revision and native proof IDs
a read at the build's own revision decodes, and the byte budgets charge the sizes it was read
with. So a body edit reads one document, at any build path. Kept documents never change an
answer: the snapshot equals a full Read A's. A stopped or failed build returns them for the
next one, a Read A that stops leaves them untouched, and they are dropped on a new index
generation. The verify oracle and the full retry read every document.

The owner also keeps the last build's syntax (#1315), for the same document inventory and
manifests: each document's syntax-bounds gap, and the per-file half of the Rust catalog (each
Rust file's scopes, bindings, imports, macro proofs and module edges, what its indexing and scan
charged, and the cross-file macro state it passed on), not syntax trees. An incremental build
parses only its Dirty sources, the Rust files whose stored version changed, and the documents
outside Rust, whose catalogs it builds again. It indexes and scans each changed Rust file again
from the state a full build scans it in, and splices the result in; the macro-rules names and
the phases that read across files run on every build. So the catalog and its Work are a full
build's. A changed file whose block-scope count or outgoing macro state differs would move
other files' results: that build parses every Rust file and builds the catalog in full. A clean
Rust source is resolved again without its syntax tree: the one tree read of its resolution,
which of a private glob's names its scope spells (#986), is recorded in its charge plan and
reused for the same number of names, which the unchanged catalog digest guarantees; anything
else is an incremental failure, retried in full.
*Amended by [#1681: a changed Rust catalog builds incrementally when every clean source resolves as before](amendments/architecture-view/1681-rust-catalog-change-incremental.md).*

Interface extraction is kept per extractor (#1315): the Rust route and client extractors,
the JavaScript/TypeScript extractor (routes and calls), and the Python and Java extractors each
keep their output and Work with a digest of what they read: the documents their own predicate
selects (by key, stored version, and evidence and parse-work flags), the manifests and root
configuration, and for JavaScript/TypeScript the wrappers, file apps and Next.js roots. An
incremental build reuses each part whose digest is unchanged and charges its kept Work in its
place; a Rust edit outside every Rust extractor's candidates reuses them all. Matching calls to
routes always runs again. A kept part whose Work does not fit the build's budget is an
incremental failure, retried in full, so a kept interface failure is a full extraction's.

A checkout keeps at most two results: the head's, and the one it replaced or an older retained
revision a page is showing. The base is its newest eligible earlier successful core in the same
generation and live-rules eligibility episode, with complete dependencies and metrics. Startup,
first index, an older-revision request and a rules transition have no base; changing rules A→B→A
does not resurrect A's old base. Failed or stopped attempts do not displace the base. Eviction
releases a result when no reader or in-flight computation still borrows it.
*Amended by [#1373: the rules diff between two revisions](amendments/rules/1373-rules-diff.md): the older place also serves a rules diff's base.*
*Amended by [#1376: a rules check of a proposed change](amendments/rules/1376-proposed-diff.md): the owner also keeps one proposal slot, built after the head.*
*Amended by [#1375: a hook turn borrows its start's result](amendments/architecture-view/1375-borrowed-turn-base.md): a live turn baseline borrows its start's result, at most 4 across the daemon, which outlives eviction.*

Dirty is the union of native changes, semantic changes, projected documents whose retained
endpoint documents changed projection under the projected document's producer, and sources with
endpoints in documents whose declaration-ID sets changed. Only Dirty sources run `file_references`.

A semantic change is one that changes what Read B admits or resolves: the default producer, the
selected tuple and payload, a projection's semantic basis and status, and which bases are
`stale`. Revision-scoped metadata is not a semantic change (owner rulings 2026-11-24, #1308 and
#1310). Each core rebases it for reused and patched sources from inputs they retain:
- An imported or rejoined provenance ID is derived from the reading native revision (Decision
  0021 D2). A source keeps each site's raw proof identity, the raw `derivedFrom` ID and evidence
  kind, and each core mints the current ID from it and its own native revision. A projected
  source reads at its semantic basis, so its IDs follow the basis's native revision. Literal
  provenance IDs never change. An older core keeps the IDs it minted.
- A basis's freshness that stays other than `stale` changes only the `freshness` and
  `historicalFreshness` labels, which each core sets from its own freshness map.
- A projection's `currentPin` is the core's own. A projected source's endpoints are eligible by
  their own projection at the current pin under the source's producer (#934), which need not be
  the endpoint's default producer. Read A fingerprints every document's projection under each
  producer that projects at the pin, and a projected source is Dirty when that projection changes
  for a retained endpoint under its own producer.

The reader never breaks ties by a revision-derived ID. A call's representative proof is the least
by resolution, then the raw fact digest, then the stable proof identity (the raw `derivedFrom` ID
and evidence kind, else the literal ID), as in the call graph. Anchors at the same range are
ordered by the same proof identity. Tied proofs or anchors may come back in a different order
than before #1310, once; they then stay in that order across unrelated edits. Within one payload
the proof identity is unique, as the provenance ID is.

Other sources whose targets changed natively enter Patch: they clone reference display output to update internal sampled and unresolved target lines and
anonymous display keys by document and syntax ID. Remaining whole-source reference Arcs are
shared. Only native-changed documents are remeasured; unchanged metric and dependency subparts
can be shared between the retained results.

Source package membership is stable reference output, not revision-dependent evidence. Every
core owns a fresh, source-specific package descriptor table with current captured manifest
provenance, including for clean and patched sources. Projections union descriptors only from
selected sources; an older core keeps its original table and provenance. Semantic metadata is
rebased separately, as above.

Clean-source reuse still performs bounded lower-level resolver replay, in original source,
site and worker-batch order against fresh catalogs and shared memo state. Retained preparation
charges and fresh resolution, lookup and target-admission charges reproduce full-build global
and per-source Work, including memo warming and current package-copy costs. It skips clean
extraction and output construction, not every lower-level name-resolution call. No performance
threshold or production-size measurement is claimed here.

The ordered full-build gates are: no base; a changed document set (including add, delete or
rename); changed captured manifests; changed root tsconfig/jsconfig fallback; changed producer
set/identity or requested descriptors/languages; changed stable raw selections; strictly more
than half the documents Dirty; when any document changed natively, a changed Rust, then Python,
then JavaScript/TypeScript, then Java catalog (#1314); and insufficient reference Work margin.
Every reference language has a catalog digest, so a native change in any language can build
incrementally. Manifest provenance-only changes do not trigger the manifest gate, and the
JavaScript/TypeScript digest likewise leaves out its package descriptors' native revision and
dependency hash. Each digest normalizes positions to per-document ranks while preserving
coincident positions and all resolution-semantic fields.
*Amended by [#1681: a changed Rust catalog builds incrementally when every clean source resolves as before](amendments/architecture-view/1681-rust-catalog-change-incremental.md).*

A semantic import changes stable producer or raw-selection identity and therefore builds in
full. A native N→semantic S catch-up preserves the raw selection and the native revision, and is
not an import; it is eligible for incremental computation. From any eligible base, at N or at an
older native revision, it reuses every source whose semantic state and endpoints did not change,
and rebases their revision-scoped metadata as above (#1310). A projected document is Dirty only
when its own semantic state changes or a retained endpoint's projection under its producer
changes; a new `currentPin` alone does not make it Dirty. The first edit after a producer run
turns copied evidence from `fresh` to `possiblyStale`, which is not a semantic change, so it
builds incrementally under the same gates.

An ordinary incremental failure retries the independent original full computation at the same
pin, preserving its success or kept failure, code and message. Reference margin fallback also
runs full without that incremental margin. Give-way, cancellation and typed storage contention
do not take this full retry: cancellation is sticky for the operation and outranks a carried
integrity cause; contention keeps the existing bounded retry. A cancelled or yielded attempt
publishes nothing, records no published path and is not compared.

`TRELLIS_ARCHITECTURE_VERIFY=1` enables an independent same-pin, all-source full oracle (only
the exact value `1` enables it). Equal canonical results retain the candidate, preserving
sharing. A mismatch logs the first differing canonical path, pin and attempted build path
without payloads, then serves the full result once. Dependency indexes and global/per-source
Work participate in comparison. Stop and publication state are rechecked before retry,
comparison and final publication.

A build accounts for references and prepares declaration rules for the whole revision, under the
existing budgets; layer-edge and exception work is charged per read, on the references that
read selects. A revision over those budgets fails `bounded_work` for the summary, details and
unscoped reads; the browser answer is 503 with code `bounded_work` and a message that names the
bound and, for the snapshot's byte bounds, the observed value (#1321). A path-scoped MCP or CLI read then computes on the request: it reads the
revision itself, resolves references and evaluates rules only for its own paths, and answers
under the budgets of that scope and its usual deadline. That read holds a read transaction
while it computes. If it cannot finish in time it fails `deadline_exceeded`, which is retryable.
A scoped read does not compute while the owner is still building its revision: it waits like
an unscoped read and then answers `building`, so it never repeats the build's work (#798).

A build reports its progress as `{phase,completed,total}`. The phases are `reading`,
`resolving`, `evaluating` and `measuring`. Semantic Read B is part of `resolving`.
`reading` advances per document. In a full build, `resolving` counts half of a document when it
is parsed and the other half when its references are resolved (#2100); an incremental build
reports only the start of this phase. `measuring` may jump over all reused documents in one advance,
then commits newly measured documents in admitted order. Waits, deadlines, kept errors and
semantic freshness/current-pin contracts are unchanged.


| Read | While the build runs |
| --- | --- |
| `GET architecture` | Waits 1 s for the owner, then answers **202** with `{"state":"building","progress":{"phase","completed","total"},"retryAfterMs"}`. The view shows `Building Architecture for this revision: reading indexed files 120 of 604…` and asks again; the daemon answers as soon as the build is done. |
| `GET architecture/details` | Waits 1 s, then answers **503** `architecture_building`. |
| MCP `trellis_rules_check`, `trellis_rules_explain`, `trellis_references`, `trellis_endpoints`, the layer prompt, and `trellis_find_symbols`, `trellis_search_symbols` and `trellis_call_graph` with `app` (#1278) | A read, with or without `paths`, waits until one second before the 5 s call deadline, then fails with the typed retryable `building`: `{code:"building",retryable:true,message,progress:{phase,completed,total}\|null,retryAfterMs}` (#798). The message names the phase and count. The prompt carries the same error as its JSON-RPC error `data`. The wait follows the admitted read that found the build running, and a build still running when it ends is answered from the owner's state without another read, so a slow admission never turns it into `deadline_exceeded`, the hang backstop (#1252). A head move during the wait does not admit another read either: the wait goes on for the owner's build of the new head (#1329). |
| CLI `trellis rules check`, `trellis references` | A read, with or without paths, waits up to 30 s, then fails `deadline_exceeded` with a message that says the build is running. |
| `metrics` (revision or directory scope) | Waits up to 5 s for a running build, then computes its own rows. It uses a published build's rows at once, and never asks for a build. |

The periods above are bounds on one read's wait: a waiter wakes on the owner's signal, and
looks at its own cancellation and deadline every 100 ms because those have no signal of their
own. The page asks again because a browser has no push channel to the daemon.

A failure this revision would repeat (`invalid_rules` found while evaluating, `bounded_work`,
`invalid_source_syntax`, a corrupt row) is kept and answered like a result. Contention retries
on the owner within a bound. A browser or CLI read can consume one published temporary build
failure. The page does not move to a new head until it reloads, so the owner
also serves an older retained revision: the core it replaced stays readable, and it builds a
revision a page asks for once the head is done. An MCP or CLI read of such a revision computes
it on the request unless the owner holds it.

*Amended by [#1877: a temporary architecture build failure is retryable](amendments/mcp-readonly-pilot-contract/1877-temporary-build-failure.md): The daemon retries a temporary build failure by itself, and Explore and `trellis_show` report it without clearing it.*

## Summary and detail reads (#448)

`GET architecture` returns what the view draws plus exact counts, not per-site
detail. On this repository it went from about 35 MB to about 0.75 MB. Its fields are:

- `layers`, `modules` and summary `edges`. An edge has no pairs or site samples: the
  `edge` detail kind pages its contributing pairs and their bounded site samples by the
  edge's `key` (#917, owner 2026-11-11). Each edge also has `semanticSites` (the sum of its pairs'),
  `evidenceTier` (`syntax`, `semantic` or `mixed`) and `coverage`, its source layer and
  role's coverage row plus `complete` (no unresolved site) (#523);
- `evidenceTier` (`syntax` or `mixed`) at the top level, as in the references payload;
- `partialFiles` at the top level and in `references` and `rules`: the files with a syntax error,
  with syntax past the walk bounds, published without evidence, or not read (#576) (see
  [Work bounds](rules.md#work-bounds-and-located-failures)). One bad file is a reported gap here,
  never a refusal of the whole view (#554, #563, #564). Only a `ready` payload carries it;
- `references`: `referencesVersion`, `evidenceTier`, `semanticComplete`,
  `semanticProducers`, `counts` (`scannedDocuments`, `mappedSites`,
  `unresolvedSites`, `semanticSites`), `partialFiles`, `limitations` and `externalPackages`, each descriptor with the
  display `layer` its `$layers` instances report (null when unassigned);
- `references.coverage` (#449): one row per source layer (null when unassigned) and
  site role, `{layer, role, sites, mappedSites, unresolvedSites, semanticSites}`. `sites` counts
  every scanned reference site once, structural or semantic; a site with at least one mapped target is mapped,
  and one with a residual reason is unresolved, so a site can be both; one an external
  semantic binding resolved is neither. `semanticSites`
  counts sites a binding that is not stale mapped or bound outside the checkout (#936). The rows sum to
  `counts.mappedSites`, `counts.unresolvedSites` and `counts.semanticSites`, and there are at most two per layer;
- `apps`, `noApp`, `interfaces` and `modules[].app` (#784, #788; see
  [Apps and HTTP interfaces](#apps-and-http-interfaces-data-and-extraction-784-788));
- `exceptionCount`: the authored `[[exceptions]]` entries (null without a rules file);
- `rules`: `rulesVersion`, `rulesFile`, `counts`, `testCounts`, `unassignedCount`, `partialFiles` and
  `limitations`.

`counts`, `testCounts` and `unassignedCount` (the length of `unassigned`) equal
`trellis rules check --format json` on the same pin and rules file. The reference
`counts` equal `trellis references`. The summary has no `modules`, `production`,
`tests` or `unresolved` reference arrays, and no `instances`, `testOnly`,
`unassigned` or `externalPackages` rule arrays.

`GET architecture/details` serves that detail one bounded page at a time. It requires
`kind`, the complete pin (`indexGeneration`, `indexRevision`) and the summary's
`rulesHash`. `offset` defaults to 0, and `limit` defaults to 100 (range 1–500). A
page also stops at 4 MiB of serialized items, but always holds at least one item.
The kinds and their exact-match filters are:

| `kind` | Item | Filters |
| --- | --- | --- |
| `instances` | `{role, instance}`: production `instances`, then `testOnly` | `role`, `rule`, `status`, `excepted`, `exceptionReason`, `sourceLayer`, `destinationLayer`, `layer` (source or destination), `path` (target or destination path), `app` (#784: the instance's app name) |
| `pairs` | `{role, sourceLayer, targetLayer, pair}`: production pairs, then test pairs | `role`, `path` (source or target path), `source` and `target` (an exact endpoint identity as JSON: a native target or an external package), `layer` (either endpoint), `unlayered=true` (same-layer or an unassigned endpoint) |
| `unresolved` | one unresolved site | `path` (source path) |
| `interfaces` (#788) | one interface row | `client`, `server`, `list` (`matched`, `serverOnly` or `clientOnly`) |
| `edge` (#917) | one reference pair with its sampled sites, as `trellis references` prints it: the pairs one summary edge counts | required: `key`, the edge's summary `key` (SHA-256 hex of its layers, role, status, excepted and full exception reason); nothing else. A key that names no edge fails 404 `not_found` |

The response is `{indexGeneration, indexRevision, rulesFile, kind, offset, total,
nextOffset, items}`. `total` counts every matching item; `nextOffset` is null on the
last page. Items keep the evaluation's order and shapes, so the pages of one kind
concatenate to the CLI's arrays. Unknown or duplicate fields, filters that do not
apply to the kind, and an offset past `total` fail `invalid_request` (HTTP 400). A
stale pin fails like the summary (409 `revision_conflict` or `pin_expired`). A rules
file that changed since the summary fails 409 `rules_conflict` (or 422 `invalid_rules`
with the located diagnostic when the new file does not parse). A detail read
evaluates the same admitted snapshot as the summary, without metrics, and it never
indexes or writes. Existing Bearer, Host/Origin, deadline, cancellation and
response limits apply.

The browser reads details only when an inspector or list needs them:

- a module's pairs and rule instances;
- an edge's pairs and sampled sites, with its boundary callers grouped over every page loaded (#917);
- a layer's pairs and instances;
- unresolved sites;
- same-layer and unassigned pairs;
- `$external` results;
- the Deviations tree's production deviations.

`$external` results have their own list in the notices. Each list shows one page and a **Show more** button for the next one. Repository
text in details is inserted with `textContent`.

## Review and authoring

Deviations are reviewed in the Deviations tree, above. A module's or layer's inspector lists
its rule instances from `architecture/details` with source/destination files, layers,
production or test role, underlying verdict and exception reason. Structural evidence is syntax-tier: captured source-owner identities and
spellings are not resolved destination-symbol bindings. Semantic sites name their
binding's provenance, and rule evidence calls them `semanticBinding`. Site samples and omitted counts
stay explicit. The Unassigned list includes files with no observed references.

An exception is per file pair. It starts from a line of the Deviations tree, **Add exception
for this file pair…** (the line menu or the line panel), or from a rule instance in a module
or layer inspector, and needs a nonblank reason. It goes through one preview and one apply.
There is no bulk selection (#845): the design has none, and each pair is reviewed from the
lines that witness it. Exceptions do not persist wildcards or waive future files. The portable format remains literal language/path endpoints under #365.
Unknown destinations and external packages cannot become portable pair exceptions.
Existing authored exceptions can be edited or removed even when no current pair matches.
An unassigned file can be assigned to an existing layer by adding its exact path.

Every operation shows the exact prospective `.trellis/rules.toml` diff before confirmation.
The editor preserves unrelated TOML formatting and comments. Confirm writes those exact
preview bytes atomically, without a Git commit, restart or index publication. The view
then checks the new rules against its indexed code pin. MCP remains read-only.

The browser-only checkout routes are `GET architecture/rules`,
`POST architecture/rules/preview` and `POST architecture/rules/apply`. Existing Bearer,
Host/Origin, request/response and rules limits apply. Writes are restricted to the fixed
checkout rules path. Each edit uses the loaded rules hash as well as the complete code pin.
If the file changed since load, HTTP 409 `rules_conflict` preserves the draft and requires
reload and a new preview; saving never retries or overwrites silently. Trellis serializes
its own writes, stages and syncs a temporary file, compares the current original immediately
before atomic rename, then syncs the parent. This is optimistic conflict detection, not
an OS transaction against arbitrary external editors in the final compare/rename interval.
Post-rename durability uncertainty is reported as a changed-file outcome, not “not written.”

## Metrics

The color choices are Layer, Cyclomatic, Cognitive, Max nesting, Maintainability,
Halstead volume and Fan-out. Layer mode uses neutral module chips and explicit
membership, not an invented numeric metric. Numeric aggregates are max (default), sum
and mean over raw [`metrics:v1`](metrics.md) callable scores. Heat explicitly starts with
`role=production`; the unchecked **Include tests and fixtures in metrics** checkbox requests `all` when checked.
Omitted API/CLI role remains `all`; `test` is available through those transports. The Architecture
payload echoes `role` (rather than `metricsScope`). Stored native declaration roles are authoritative
for Rust, Java, Python, JavaScript and TypeScript under Decision 0011, not browser path heuristics or runner
discovery. Inline Rust `cfg(test)` callables are test; feature-only `test-support` remains production.
Each module carries per-file `roleCounts: {production, test}` independent of the selected role;
its `declarationCount` and metrics describe the selected population. Fan-out is the measured callable metric,
not structural dependency degree. Null values stay unavailable, with reasons; they
never become zero. Test-only files have unavailable production heat, not a fabricated zero.
Callable-range LOC/SLOC can overlap and are not physical production file lines; no physical
production-LOC measurement is claimed.

Band headers show the maximum available displayed module value at the chosen
aggregate, not a mean of file means. Heat uses the shared
[fixed bands](metrics.md#workbench-heat-395) for max/mean. Sum is neutral and labelled relative
totals. **Relative**, off by default, uses modules in the admitted layers and the
unassigned inventory (drawn as chips even when collapsed), after measured filtering. Collapsed
layer/directory summaries include their member modules in that basis; expanding them does not
move the cuts. The hidden-layer note can change the Relative basis. Maintainability reverses severity, not values.
Browser requests set `workbench=true`; stored tests, fixture roots, authored hidden layers and
`web/vendor/` do not contribute default heat. Counts report excluded callables and files.
Include tests and fixtures restores tests/fixtures/hidden-layer metrics, but not vendor metrics.
Module identities, physical lines, reference totals and Files access remain unchanged.

## Revision and rendering boundaries

One admitted snapshot supplies code evidence, assignments and metrics. The view retains
the full `{indexGeneration,indexRevision}` pin and the separate rules content hash:
indexed code does not pin live configuration. Evidence actions retain both. Changed
rules require refresh rather than explaining an old diagram using new rules. Checkout,
session and full-pin changes clear pending evidence and selection before rebinding. Metric-role
changes also clear old heat and inspection before fetching. Role participates in query, response
validation and currentness alongside the aggregate, root/session, full pin and request serial,
including async Pele completion and indexed-source callbacks.
Browsing does not index, execute repository code or contact providers.

Patched Pele 1.10.0 renders app-generated `block-beta` layer summaries. App-owned opaque
IDs map every interactive module and summary edge to its exact DTO identity. In the summary
display Pele draws no connectors (any it draws fail admission); the adapter draws each arrow
and count tag itself from the projection's own edge records. Repository
labels are inserted with `textContent`, not Mermaid syntax. A missing, duplicate or
changed renderer mapping clears the interactive canvas and shows an error; no guessed
or partial mapping is installed. Local assets and the existing CSP remain in force.
Natural-size diagrams scroll inside their canvas instead of shrinking text to fit.
Desktop panes scroll independently; narrow screens reuse Explorer/Inspector drawers.

Architecture evidence is syntax-tier (`evidenceTier:"syntax"`), or `mixed` once
semantic bindings that are not stale map any site (#936, owner ruling 2026-11-12); `semanticComplete` stays false either way. Coverage and
limitations are visible; missing references do not prove there is no dependency.
Module-level Flow is deferred to [#324](https://github.com/SquashMerge/trellis/issues/324).
The module inspector's **Open in Treemap** action opens the exact source-set/language/path
file at the same full pin. [Treemap](treemap.md) uses physical file lines (including
inline test lines) for area; its production heat and file visibility are independent.
