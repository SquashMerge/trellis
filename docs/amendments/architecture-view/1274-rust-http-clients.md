# Amendment (#1274): Rust HTTP clients as endpoint client sites

- **Issue:** [#1274](https://github.com/SquashMerge/trellis/issues/1274)
- **Owner ruling:** Rust `reqwest`, `ureq` and `hyper` request builders are endpoint client sites, each gated on a proved external identity from the calling crate's own Cargo bindings (#1265); literal and `format!` URLs, an absolute URL by its path, the method from the builder or a literal `Method::X` (owner request 2026-11-20, recorded on [#1274](https://github.com/SquashMerge/trellis/issues/1274)). The gate applies to rules only: `trellis_endpoints` and the other #788 readers keep every call they show (owner ruling B, 2026-12-03). Supervisor rulings within it, 2026-12-03: the hyper forms below, with `http::Request`, `axum::http::Request`, hyper 0.14 `Client::get(uri.parse())` and `hyper-util` left out; `TRACE` is read as a method and `CONNECT` is not; a string method is read when it is exactly an uppercase method; `Method::from_bytes`, `from_str` and `.parse()` are unresolved.
- **Date:** 2026-12-03
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Apps and HTTP interfaces: data and extraction (#784, #788)](../../architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788)

This extends the reqwest calls bullet to two more clients, still read in Rust documents that
mention a client crate's name. Everything it says about receivers, URLs, constants, `format!`
and paths applies to each client below unless this says otherwise.

**The proved identity, for rules only.** Every call below is extracted and shown by the #788
readers (`trellis_endpoints`, the Architecture interface projection and Sequence hops)
exactly as before: `trellis_endpoints` and its output schema are unchanged, and it doesn't
mark which calls are proved. A call is a [resource rule](../rules/1273-centralize.md) site
(`[[centralize]]` or an endpoint access selector) only when its crate (`reqwest`, `ureq` or
`hyper`) is, in the calling document, the external package of that name:

- the document's crate binds the name to a registry or git package of that same name, by its
  own manifest, under [#1265](../rules/1265-cargo-member-packages.md). The crate root is the one
  a unique, witnessed module chain reaches the document from, as reference resolution reads
  it;
- nothing in the document declares the name itself: no item (`mod reqwest`), import or
  `extern crate .. as reqwest`.

So, as #1265 lists, these calls are no rule site: a checkout with no root `[workspace]` or
package, a crate that is not a member, a custom target root (`src/bin/`, `examples/`,
`tests/`, `build.rs`), a file no module chain reaches, a renamed or conflicting dependency,
and a crate whose manifest doesn't declare the client. An unproved call is not an `unknown`
row either, and adds nothing to the unresolved endpoint calls: it simply isn't a rule site.
Calls of the JavaScript, TypeScript, Python and Java clients have no such gate.

**ureq (ureq 2 and 3).**

- Free functions `ureq::get`, `post`, `put`, `delete`, `patch`, `head`, `options`, `trace`
  and `connect` (the method of the name), and `ureq::request(method, url)`.
- The same methods, and `request(method, url)`, on an agent. The receiver must be an agent
  by the #910 rules, with `ureq::Agent` (or a name a top-level `use ureq::..` gives `Agent`)
  as the client type. The constructor chains are `ureq::agent()`, `Agent::new()`,
  `Agent::new_with_defaults()`, `Agent::new_with_config(..)`, and `AgentBuilder::new()`, any
  builder methods and `.build()`, each optionally followed by `.clone()`.
- Not read: `Agent::config_builder()..new_agent()`, `request_url`, and `agent.run(request)`.

**hyper.** A builder chain rooted at a proved `hyper::Request` (`hyper::Request`,
`hyper::http::Request`, or a name a top-level `use hyper::..` gives `Request`), read once, at
the chain's outermost call, which is the site:

- `Request::builder()` with its `.uri(..)`; the method is its `.method(..)`, `GET` without
  one, as the builder defaults;
- `Request::get(uri)`, `post`, `put`, `delete`, `patch`, `head`, `options`, `trace` and
  `connect`, each the method of its name.

The chain's last `.method(..)` and `.uri(..)` win. A chain with no URI, such as a builder
bound to a name and finished in a later statement, is not read.

Limitations: `http::Request` and `axum::http::Request` builders, which build requests for
in-process tests and middleware as often as for clients, are not read; nor are hyper 0.14's
`Client::get(uri)` (its `Uri` is parsed, `"..".parse()`), `client.request(req)` and
`send_request(req)` (the request is built elsewhere), or `hyper-util`'s client.

**Methods.** A builder or constructor of a method's name gives that method; `TRACE` is read
as #1273 reads it (unreadable for #788 matching, a read under resource rules) and `connect`
gives an unreadable method. A method
argument (`request(method, url)`, `.method(..)`) is read when it is a path ending in
`Method::M`, looked through `&`, for `M` one of `GET`, `POST`, `PUT`, `DELETE`, `PATCH`,
`HEAD`, `OPTIONS` and `TRACE`, or a string literal that is exactly one of those, uppercase as
HTTP spells methods (`"PUT"`, never `"put"`). Anything else is unreadable: `Method::CONNECT`,
`Method::from_bytes(..)`, `Method::from_str(..)`, `.parse()` and any variable. An unreadable
method never matches a route.

**Work.** The client extractor's kept part (#1315) also digests each read document's bound
client crates, so a manifest or module-chain change that moves a binding extracts it again.
