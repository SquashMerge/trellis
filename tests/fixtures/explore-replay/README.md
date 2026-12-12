# Explore replay set

`hard-20261210-explore-calls.json` holds the `trellis_explore` calls made by the trellis-explore arm of the 2026-12-10 hard benchmark run (#1377). It's used to measure Explore response sizes before and after a change, for example #1640, by replaying each call's `args` against an index of this repository.

- **Included:** only calls whose arguments were fixed in the agent's code. Calls whose arguments depended on an earlier response, such as a paging offset, are left out, and duplicates within one code execution are removed. The `workspace` field is removed; replay against your own workspace.
- **Fields:** `question` is the benchmark question ID, `trial` the repetition (t1–t3), `exec` the code execution within the trial, and `args` the exact call input.
- **Order:** calls are listed in the order they were made. A few calls are invalid as recorded, for example with no `kind`; replay them as they are, because their error responses count too.
