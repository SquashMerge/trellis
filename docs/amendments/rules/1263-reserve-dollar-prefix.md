# Amendment (#1263): the `$` prefix is reserved for rule IDs

- **Issue:** [#1263](https://github.com/SquashMerge/trellis/issues/1263)
- **Owner ruling:** reserve the whole `$` prefix: any authored rule ID starting with `$` is a located `invalid_rules` error (owner ruling 2026-11-20, item 7, on the Combine rules-language request; recorded on [#1263](https://github.com/SquashMerge/trellis/issues/1263))
- **Date:** 2026-11-20
- **Ratification:** Ratified by the supervisor on 2026-11-30 under the owner's amendment-ratification delegation (2026-11-08); it matches the owner ruling of 2026-11-20, item 7, on #1263.
- **Amends:** [Roles and constraints](../../rules.md#roles-and-constraints)

Every rule ID that starts with `$` is reserved for Trellis's own rules. Before this
amendment only the exact IDs `$layers` and `$external` were refused. Now an authored
`[[rules]]` entry whose `id` starts with `$`, such as `id = "$anything"`, is a located
`invalid_rules` error at its `id` value. It uses the same diagnostic as before: kind
`reference`, token attribution, message `duplicate, reserved or blank rule id`.
`$layers` and `$external` are refused exactly as they were.

Only the first character counts: `$` anywhere else in an ID, as in `a$b`, is still
allowed. New reserved rules can therefore be added later without colliding with an ID
a user has already written. The same ruling reserves the prefix for `[[access_rules]]`
IDs, which #1266 adds. Exceptions still name `$layers` or an authored rule ID, as
before.
