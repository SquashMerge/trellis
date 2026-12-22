# rustc-check

Checks Trellis's "who calls X" answers for Rust against what `rustc` compiled (#1789). It is
repository tooling: Trellis never runs it, and it proves nothing about a user's checkout. It
says whether the rust-analyzer driver and Trellis's settlement of macro gaps can be trusted
on the cases here.

```
rustup component add --toolchain 1.99.1 rustc-dev llvm-tools rust-analyzer
cargo build --bin trellis
python3 -I tools/rustc-check/check.py --trellis target/debug/trellis \
  --driver <the pinned trellis-rust-analyzer-driver>
```

`python3 tools/resident-ra/build.py pinned --target <triple>` names the pinned driver's release.
A `trellis` built with `--features test-support` also takes a driver the pin doesn't name.
`--fixture` checks one fixture, `--probe-target DIR` keeps the probe's build, and `--keep` keeps the
work directory. It exits 0 when the findings are exactly the known ones, 1 when they
differ, and 2 when the run proves nothing.

## What it does

For each workspace in `fixtures/`:

1. It writes the workspace out as a Git checkout. The files here end in `.in`, so Trellis's own index,
   formatter and tests don't take them for code of this repository.
2. It compiles every target with the **probe** (`probe/`), a `rustc` wrapper on the pinned toolchain that
   records each call the compiler resolved, for each build. `RUSTC_BOOTSTRAP` is set to
   build the probe, never for the code the probe compiles.
3. It checks the probe's calls against `cases.toml`, which is **written by hand** from the
   sources. The two must agree exactly, so an error in either one shows.
4. It indexes the checkout under a home of its own, has the resident driver run, and reads each case's
   answer from `trellis_incoming_calls` and from Explore, every page at one pin.
5. It compares calls and rows in both directions, and compares the findings with
   `known.txt`.

Calls are multisets keyed by the function, the build, and the exact place: the call's name token, or the
macro invocation it came from. Nothing joins by line or by overlap.

## Findings

| Finding | Meaning |
|---|---|
| `missing` | the compiled program calls the function there and the answer lists nothing |
| `reference only` | only a producer reference is there, which isn't a claim that it's a call |
| `unbound` | a call is listed there, and not as one of this function |
| `1 of 2` | fewer rows than the program has calls there |
| `extra` | more rows than calls |
| `wrong in <builds>` | a row names this function, and those builds compile the place and don't call it there |
| `false complete`, `false textual` | the status rules out something that is there |
| `complete but for <limit>` | the same, excused by a limit the answer states; it is listed so that a promoted answer shows |
| `textual, where it was complete` | an answer that was right and `complete` lost it |
| `Explore differs` | the two forms of the answer disagree |

A finding doesn't depend on the answer's status: a lost call is a finding even when the answer
says `partial`.

`known.txt` lists what today's driver and Trellis get wrong. A finding that isn't listed fails the
check, and so does a listed one that is gone: **a change that fixes a case removes its line**. A line
is never added to make a check pass without saying why in the pull request.

A failed build, an unfinished ledger, a build that is missing, unexpected or described the same as
another, sources that changed, an unknown row type, or a case that expects nothing without saying
why stops the run with exit code 2. Nothing is skipped.

## Adding a case

Add the code to a fixture and its answer to `cases.toml`; the fields are described at the top of
`fixtures/contexts/cases.toml`. `fixtures/macros` is about what macros do with names,
`fixtures/contexts` about one place that means different things: two builds, two modules, a trait and an
inherent method. A new crate, target or feature set also needs a line under `[contexts]`.

## Controls for the settlement slices

Two cases guard rules that #1789's design sets for counting a place as settled. Today's answers for them are
`partial`, so they pass, and they fail as soon as an answer is promoted wrongly:

- `failed-workspace/*`: a build loads a file once, and a second workspace that has it too can't be loaded. The
  one load that was seen must not make the second workspace's function `complete`.
- `stripped/*`: a `cfg` in a macro's argument, or one that a proc macro writes, takes a call out during
  expansion. The clean expanded code must not count as proof that nothing was lost.

Still to add with the driver's new format, since nothing on the wire shows it today: the driver's own count
of loads when an inventory is missing, as opposed to the answer built from it, and that the build scripts
and proc macros a credited run used were compiled from the checkout's current bytes.

## Limits

- It checks only its fixtures, not a real checkout: there, no hand-written answer would check the probe. A function pointer's calls are not attributed to a function, as in Trellis
  (`functionValues`).
- For a call through a trait, `rustc` names the trait's method. It counts as a call of an `impl`'s method
  only when the compiler resolves it to that `impl`; otherwise the case lists it under `dispatch`.
- A row doesn't say which build it is for, or which expansion it came from. When rows do, the
  comparison must use them.
- The probe uses the compiler's unstable interface, so a toolchain bump can need a change to it.
