# Amendment (#2134): Explore finds a declaration by its name during the architecture build

- **Issue:** [#2134](https://github.com/SquashMerge/trellis/issues/2134)
- **Owner ruling:** none yet for this text; the owner decides on it
- **Date:** 2026-12-31
- **Ratification:** proposed, for the owner
- **Amends:** [#1939](1939-explore-without-kind.md#amendment-1939-explore-finds-a-declaration-without-kind-and-without-the-core)

After a daemon start, a call without `kind` waited for the architecture build, which finds apps,
layers, endpoints and references, if its target was a bare name, such as `parse_header`. Now it is
answered during the build, if the build can't change the answer. This replaces #1939's list of
conditions, the two sentences after it that explain why nothing else can be spelled so, and its
exception for invalid app names. #1939's sentence about the `building` message stays.

**The rule.** During the build, a target without a `kind` resolves as with `kind:"symbol"`, and so
waits only where that call would, when all of these hold:

- it names at least one declaration;
- it names no indexed file or directory;
- it names no app or layer, by any name or manifest path that Explore accepts for them, such as
  `app::layer`;
- it doesn't start like an endpoint: an HTTP method and a space.

This covers a bare name, a declaration's ID and a lookup key (`path::name`) alike. Every other target
without a `kind` waits as before. A rule of the same name changes nothing: a rule is a target only
when nothing else has the name.

**The answer is the later one.** Its `data` is the same as after a successful build, for the same
index and the same rules file. If the build fails instead, the declaration that was answered is still
right. In detail:

- **Several declarations** with the name give the same candidates.
- **Apps and layers** are found as the build finds them: from the rules file as it is at the call, and
  from the build manifests that belong to the index the answer is based on. If a manifest changes, the
  answer stays right for its basis, and the next index has the new names.
- **An app with an invalid name** counts too. Until now, #1939 left out one that was spelled like a
  lookup key.
- **A manifest that can't be parsed** gives no app, during the build and after it. So it doesn't make
  other names wait.

**Rules file.** One that can't be read or parsed fails the call at once, as before. If its apps or
layers don't fit the checkout, the call waits, and the build then reports the error. One kind of error
shows only when the build evaluates the rules, such as a file that two layers claim equally. Until
then the declaration is answered; after that, a call without `kind` gets the error.

**If Trellis can't tell** which apps there are, because a work limit is reached, the call waits. Both
waits are new for IDs and lookup keys: until now, #1939 answered them during the build even if the
apps or layers didn't fit the checkout, or a work limit was reached.

**If the build failed for good** for a reason other than the rules file or a corrupt index, such as a
work limit, the same rule applies: a target that meets the conditions is answered, now also a bare
name, which got the build's error until now. If Trellis can't tell which apps there are, the call gets
the build's error. An error in the rules file is still reported as `invalid_rules`; `kind:"symbol"`
answers even then, unless `endpoints` is requested, the target is a Rust module path, or `rules` is
requested and the rules file can't be loaded (such as a read, parse or layer-name conflict error).
