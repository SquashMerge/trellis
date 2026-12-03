# Amendment (#1273): endpoint sites for resource rules

- **Issue:** [#1273](https://github.com/SquashMerge/trellis/issues/1273)
- **Owner ruling:** test calls are kept, flagged, only when the rules file has a resource rule, so a test site's centralize instance is `testOnly` (owner approval of the #1273 design recommendations, 2026-12-03, item 3; recorded on [#1273](https://github.com/SquashMerge/trellis/issues/1273))
- **Date:** 2026-12-03
- **Ratification:** proposed, for ratification under the supervisor's delegation
- **Amends:** [Apps and HTTP interfaces: data and extraction (#784, #788)](../../architecture-view.md#apps-and-http-interfaces-data-and-extraction-784-788)

[Resource rules](../rules/1273-centralize.md) read client calls as endpoint sites, within
one app as well as across apps.

- **The extraction gate.** A revision's interfaces are extracted when its detected and
  authored apps number two or more, **or** its rules file has a resource rule: a
  `[[centralize]]` rule or an access rule that selects an endpoint. `trellis_endpoints` then
  reports `extracted: true`. A rules file without one extracts exactly as before.
- **Test calls.** With a resource rule, extraction also keeps the client calls of test code
  (a test file or a test declaration under Decision 0011, and Rust sites under
  `#[cfg(feature = "test-support")]`), each flagged with its role and matched to routes as
  any call is. They are kept apart from the production calls: test code still registers no
  route, and no other file resolves a name through a test file.
- **#788 outputs.** `trellis_endpoints`, the Architecture interface projection and the
  Sequence hops read only the production calls, so their answers are unchanged.
- **Work.** Test files are read and charged under the extraction's existing bound. Kept
  extractor parts (#1315) are reused only for the same choice of keeping test calls.
