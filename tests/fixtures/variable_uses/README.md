# Uses of JavaScript and TypeScript variables (#2059)

`workspace` is an invented checkout:

- `held.ts` has a constant that holds a function, and `plain.ts` the same as a function.
  `held_use.ts` and `plain_use.ts` use them alike.
- `kinds.ts` has other variables: one made by a call, one that can change, an object, two names in a
  pattern, and one inside a function.
- `replaced.ts` mentions `exports`, so code could replace what it exports.
- `twin.js` beside `twin.ts` has other declarations by the same names.
- `View.tsx` and `Page.tsx` export the result of a call, which `App.tsx` uses.

`typescript.scip` is real output of scip-typescript 0.4.0, from `workspace`, with `$out` outside it:

```sh
scip-typescript index --output $out/typescript.scip
```

Only the top-level Index metadata was removed, because it holds the absolute path. The documents
are the original bytes. The test supplies metadata for its temporary workspace.
