# Calls of a `const` that holds a function (#2016)

`workspace` is an invented package. Each line with a call says in a comment whether Trellis counts
it as `proved` or `unproven`:

- `lib.ts` has a `const` in every form that counts, and one in each form that doesn't. It also
  calls some of them itself. `lib_js.js` has two in JavaScript.
- `from_ts.ts` and `from_js.js` call all of them from another file.
- `replaced.ts` and `common.js` mention the exports object, and `from_replaced.ts` and
  `from_common.js` call their functions.
- The `script_*` files have no `export`, so TypeScript puts them in one global scope. It takes the
  calls in both `script_one_*` and `script_two_*` for calls of the function in `script_one_*`.
  `script_one_name.js` has `export` as the name of a property, before a `const`,
  and `script_one_jsx.js` has it in the name of a JSX attribute.
- `broken.ts` has an `export` and a syntax error, and `from_broken.ts` calls its function. It ends
  in `.txt` here, because Trellis's own checkout has no source file that it can't read whole. The
  tests write it without that ending.
- `same_name.ts` has another `arrow`.

`typescript.scip` is real output of scip-typescript 0.4.0 over `workspace`, without installed
packages. Only the top-level Index metadata was removed, because it holds the absolute path.
