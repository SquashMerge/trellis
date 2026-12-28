# Calls between JavaScript and TypeScript (#2005)

`workspace` is an invented checkout with two packages. In each direction:

- `from_*` calls a function, creates objects of two classes, one with its own constructor, and
  calls a method, all from a file in the other language. It also calls a function of the other
  package, which isn't linked.
- `elsewhere_*` uses another function and class by the same names.
- `own_*` uses the function and the class in their own language, and has a class that inherits its
  constructor.
- `to_typed_*` uses the function and the class in `typed.js`, whose types are in `typed.d.ts`.
- `to_ambient_*` uses a function and a class that `ambient.ts` only declares.
- `to_twin_*` uses the function and the class in `twin.ts`. `twin.js` beside it has others by the
  same names, which are what the JavaScript caller runs.
- `inner_ts.ts` has constructors in classes without a name: one held by a constant, and two inside
  the heading of a named class.
- `chain_*` calls a function of the other language that calls one of its own.
- `deep_*` calls a function in more parentheses than Trellis measures.

`broken.js` can't be parsed and names `cutTs`. It and the two `deep_*` files end in `.txt` here,
because Trellis can't read them whole, and its own checkout has no such source file. The tests
write them without that ending.

`typescript.scip` is real output of scip-typescript 0.4.0 over `workspace`, run by Trellis
without installed packages. Only the top-level Index metadata was removed, because it holds the
absolute path.
