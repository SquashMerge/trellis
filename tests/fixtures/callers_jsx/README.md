# Calls from and to `.jsx` files (#2060)

`workspace` is an invented checkout.

- `view.jsx` calls `track` from `track.ts`. `page.jsx` renders `View` as an element, and
  `from_ts.tsx` calls it.
- `part`, `panel` and `whole` are each in a TypeScript file with JavaScript files of the same name
  beside it: `part.ts` and `part.jsx`; `panel.tsx` and `panel.jsx`; `whole.tsx`, `whole.jsx` and
  `whole.js`. `to_twins_js.jsx` names the JavaScript files in its imports and `to_twins_ts.tsx`
  names no ending. TypeScript resolves both to the TypeScript files.
- `renamed_js.jsx` and `renamed_ts.tsx` import `panel` as `P`, call it and render it as an element.

`typescript.scip` is real output of scip-typescript 0.4.0 over `workspace`, without installed
packages. Only the top-level Index metadata was removed, because it holds the absolute path.
