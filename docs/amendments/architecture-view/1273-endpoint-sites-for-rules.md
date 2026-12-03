# Amendment (#1273): endpoint sites for resource rules

- **Issue:** [#1273](https://github.com/SquashMerge/trellis/issues/1273)
- **Owner ruling:** test calls are kept, flagged, only when the rules file has a resource rule, so a test site's centralize instance is `testOnly` (owner approval of the #1273 design recommendations, 2026-12-03, item 3; recorded on [#1273](https://github.com/SquashMerge/trellis/issues/1273))
- **Date:** 2026-12-03
- **Ratification:** Ratified by the supervisor on 2026-12-03 under the owner's amendment-ratification delegation (2026-11-08); it implements the owner's 2026-12-03 #1273 rulings (all nine design-note recommendations), with the review-driven scoped-diff guards, access-only endpoint coverage and TRACE handling confirmed by the reviewer.
- **Amends:** [Apps and HTTP interfaces: data and extraction (#784, #788)](../../architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788)

[Resource rules](../rules/1273-centralize.md) read client calls as endpoint sites, within
one app as well as across apps.

- **The extraction gate.** A revision's interfaces are extracted when its detected and
  authored apps number two or more, **or** its rules file has a resource rule: a
  `[[centralize]]` rule or an access rule that selects an endpoint. A resource rule may so
  open the gate for a checkout with one app; `trellis_endpoints` then reports
  `extracted: true` and lists what was extracted. A rules file without one extracts exactly as
  before.
- **Test calls.** With a resource rule, extraction also keeps the client calls of test code
  (a test file or a test declaration under Decision 0011, and Rust sites under
  `#[cfg(feature = "test-support")]`), each flagged with its role and matched to routes as
  any call is. They are kept apart from the production calls, and test code still registers
  no route. The Python and Java extractors read a test file only for its own calls: no other
  file resolves a name through it. The JavaScript and TypeScript relative resolver indexes
  every file, test files included, as it did before; keeping their calls changes nothing it
  resolves.
- **#788 outputs.** `trellis_endpoints`, the Architecture interface projection and the
  Sequence hops read only the production calls. Their response shape and their production
  evidence are unchanged; only the gate above may now open for a resource rule.
- **`TRACE`.** A client call's written `TRACE` method (#1273 rules it a read) is read by every
  client extractor that reads a written method, and kept apart from the method #788 matches
  on: for #788 such a call's method is still unreadable, as before, and only resource rules
  read it.
- **Work.** Test files are read and charged under the extraction's existing bound. Kept
  extractor parts (#1315) are reused only for the same choice of keeping test calls.
