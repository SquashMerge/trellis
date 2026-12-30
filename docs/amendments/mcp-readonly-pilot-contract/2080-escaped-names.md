# Amendment (#2080): which backslashes can spell a name

- **Issue:** [#2080](https://github.com/SquashMerge/trellis/issues/2080)
- **Owner ruling:** none yet; this text waits for the owner's approval
- **Date:** 2026-12-30
- **Ratification:** proposed
- **Amends:** [#1674 the probes](1674-answer-completeness.md#probes)

This replaces #1674's rule on backslashes, for calls, references and declarations.

In unmeasured Java, JavaScript and TypeScript source, a backslash counts as a possible other spelling of a name only when a `u`
follows it directly, as in `\u0066oo`, `\u{66}oo` or Java's `\uu0066oo`. No other escape can be part of an identifier in these
languages. So `\/` in a regular expression or `\n` in a string no longer makes an answer `gaps`.

Any `\u` still counts, whatever character it stands for. A name that a string spells with another escape isn't an identifier and
doesn't count, even where the program uses that string to reach the name, as in `obj['f\x6fo']()`.

`toolVersion` is **99** (previously 98).
