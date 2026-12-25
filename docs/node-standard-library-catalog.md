# Node standard-library labels

`node-standard-library:v2` is a code-shipped syntax-tier catalog of all **72** public Node.js 22 builtin module IDs mapped to **59** package roots (owner ruling 2026-11-18, [#1088](https://github.com/SquashMerge/trellis/issues/1088); authoritative list in [`src/references/external.rs`](../src/references/external.rs)).

**What it does not prove:** this catalog is pinned to Node.js `v22.23.5`, not host-runtime detection or proof of installed modules, exports, members, Node 23+, or custom embeddings.

## Matching and npm-exclusion rules

- A static import specifier gets a standard-library label **only** when it matches one of the 72 IDs below — with `node:`, or without `node:` for the **68** bare-allowed IDs. The identity's `package` is the ID's first segment (one of 59 roots; underscore-prefixed public deprecated IDs such as `_http_agent` keep their single leading underscore).
- **Scheme-only builtins:** `node:sea`, `node:sqlite`, `node:test`, and `node:test/reporters` match **only** with `node:`. Their bare spellings (`sea`, `sqlite`, `test`, `test/reporters`) can match declared npm packages.
- **Precedence and unknowns:** builtin labels precede same-name npm declarations. Unlisted `node:` specifiers (`node:invented`, `node:fs/fake`, `node:internal/util`) stay `unknown`, never npm. Relative specifiers stay resolver-owned.
- **Conservative bare exclusions:** the 56 roots of the 68 bare IDs (and all their subpaths) block npm inference — bare subpaths that are not exact builtin IDs (such as `http/fake` or `fs/fake`) stay `unknown` even if declared in `package.json`. Scoped packages (`@scope/http`) are not reserved.

## Exact labels (72 IDs -> 59 roots)

| Public builtin IDs | Catalog entry |
| --- | --- |
| `_http_agent`, `_http_client`, `_http_common`, `_http_incoming`, `_http_outgoing`, `_http_server` | the ID itself |
| `_stream_duplex`, `_stream_passthrough`, `_stream_readable`, `_stream_transform`, `_stream_wrap`, `_stream_writable` | the ID itself |
| `_tls_common`, `_tls_wrap` | the ID itself |
| `assert`, `assert/strict` | `assert` |
| `async_hooks`, `buffer`, `child_process`, `cluster`, `console`, `constants`, `crypto`, `dgram`, `diagnostics_channel` | the ID itself |
| `dns`, `dns/promises` | `dns` |
| `domain`, `events` | the ID itself |
| `fs`, `fs/promises` | `fs` |
| `http`, `http2`, `https` | the ID itself |
| `inspector`, `inspector/promises` | `inspector` |
| `module`, `net`, `os` | the ID itself |
| `path`, `path/posix`, `path/win32` | `path` |
| `perf_hooks`, `process`, `punycode`, `querystring` | the ID itself |
| `readline`, `readline/promises` | `readline` |
| `repl` | `repl` |
| `stream`, `stream/consumers`, `stream/promises`, `stream/web` | `stream` |
| `string_decoder`, `sys` | the ID itself |
| `timers`, `timers/promises` | `timers` |
| `tls`, `trace_events`, `tty`, `url` | the ID itself |
| `util`, `util/types` | `util` |
| `v8`, `vm`, `wasi`, `worker_threads`, `zlib` | the ID itself |
| `node:sea` only | `sea` |
| `node:sqlite` only | `sqlite` |
| `node:test`, `node:test/reporters` only | `test` |

## Source pin and provenance

- **Source:** Node.js **v22.23.5** (replaces `v1`, which was `v22.0.0` commit `12fb157f79da8c094a54bc99370994941c28c235` labelling only `fs` and `path`; `v22.5.0` added `sqlite`, none removed).
- **Annotated tag object:** `7f419acfafbd284978a13f7d65487ed3f98f523f`
- **Commit:** `60553651579ec33ca1aef9e1eedab2c3855f1f7e` (`https://raw.githubusercontent.com/nodejs/node/60553651579ec33ca1aef9e1eedab2c3855f1f7e/`)
- **Captured full-tree response SHA-256:** `7426ada957b1927351b2c89ac538ba4c2a5b2a08d37b2540e9196003945f651e` (342 JS/MJS `lib` inputs, 73 outside `lib/internal/`, 72 of them public builtin IDs; the build leaves out `lib/eslint.config_partial.mjs`).
- **Filtered `lib`-path list SHA-256:** `ad4fb06afa476fb27a4c3c56313b9410d9ba341058c6aae39879dd7755cff2b7`.

| Pinned source path | SHA-256 |
| --- | --- |
| `doc/api/modules.md` | `cc1d02a411107475f980c65cd8bec41e90886b9806de18fbf5b25f20e58176a7` |
| `doc/api/module.md` | `e595646faf20a284248c9654dba50c09928e8f00ba829022c13ae55321da57d8` |
| `lib/internal/bootstrap/realm.js` | `bd8fcaf6ba0938f776833aa764ded021df9c1dd5ae41094e08147f7cb4fb2ad2` |
| `lib/internal/process/pre_execution.js` | `2ce1ff6536d196e772e2c83a0ba5b8f5c23c89d183181cd993ad0a7a990413df` |
| `node.gyp` | `b7f1544d40de42a76c8c6c88a8615db560db43d05dbfeb3bcfca72e9f35d9aac` |
| `tools/js2c.cc` | `2c517f6067a8d7af09de0ef8ea348c1842a26ee2b548a377ab60f789c481b6d9` |
| `src/node_builtins.cc` | `b6ac2d0f93adc1e1b1c3ff22253b48dc40553d686cc987c59fac4dee113d553d` |
| `lib/internal/modules/esm/resolve.js` | `293d95ffc3145b5b35ca0d49304b4e2b9dff100b6d340f7c89d059b05dabb58e` |

How the sources prove the list: `doc/api/modules.md` names the four builtins that need `node:`, and `schemelessBlockList` in `realm.js` holds the same four. `node.gyp` passes `lib/` to `js2c.cc`, which forms the module IDs; `src/node_builtins.cc` installs them, and the public ones leave out `internal/`. `sqlite` is available unless Node runs with `--no-experimental-sqlite`. `resolve.js` checks the whole bare specifier before it parses a package name.

No host `module.builtinModules`, installed Node tree, or package-manager command is read at runtime; expanding coverage requires reviewed source entries.
