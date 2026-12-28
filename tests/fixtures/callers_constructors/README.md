# Calls of a constructor (#2006)

`workspace` is an invented package:

- `box_ts.ts` and `crate_js.js` each have a class with a constructor, which creates objects of its
  own class with `new this.constructor(…)`. `box_ts.ts` also has an ordinary method that has the
  class's name, and a class whose constructor has overloads.
- `from_js.js` and `from_ts.ts` create objects of the class in the other language in several ways,
  and have calls by its name that aren't `new` calls or don't look like one.
- `elsewhere.ts` has two other classes by the same name, one of them a subclass without a
  constructor. `typed.js` has a third, whose types are in `typed.d.ts`.
- `escaped.js` writes the names of a class, a constructor and some calls with escapes, and has a
  no-break space after a `new`.
- `unnamed.ts` has constructors in classes without a name.
- `odd.js` has a class named `constructor`, and methods named `constructor` that aren't
  constructors.

`typescript.scip` is real output of scip-typescript 0.4.0 over `workspace`, run by Trellis
without installed packages. Only the top-level Index metadata was removed, because it holds the
absolute path.
