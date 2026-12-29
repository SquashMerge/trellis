'use strict';
// Portable raw proof for the frozen v1 driver. IDs and row-specific assertions retain the
// prototype inventory; supplemental C22 checks are selected separately and never count as 85.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { createRequire } = require('node:module');
const { spawnSync } = require('node:child_process');

const [, , mode, launcher, driver, contract, scratch, resultFile] = process.argv;
assert.ok(['ported', 'c22', 'c22-resource'].includes(mode), 'select ported, c22 or c22-resource');
const load = createRequire(fs.realpathSync(launcher));
const producer = load('../package.json').version;
const typescript = load('typescript').version;
assert.equal(producer, '0.4.0', 'installed producer pin');
assert.equal(typescript, '5.9.3', 'producer-resolved TypeScript pin');
const { scip } = load('./scip');
const suite = fs.mkdtempSync(path.join(scratch, 'package-projects-'));
const fixture = (file) => JSON.parse(fs.readFileSync(path.join(contract, file), 'utf8'));
const hash = (text) => crypto.createHash('sha256').update(text).digest('hex');
const byteOrder = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));

function write(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, typeof value === 'string' || Buffer.isBuffer(value) ? value : JSON.stringify(value));
}

const fn = (name) => `export function ${name}() { return 1; }\n`;
const use = 'import { who } from "selector";\nexport function call() { return who(); }\n';
const who = (number) => `export function who() { return ${number}; }\n`;
const from = (file) => `import { who } from "${file}";\nexport const value = who();\n`;
const members = ['a', 'b'];
const both = { members, candidates: members };
function two(extra = {}) {
  return {
    'package.json': { workspaces: ['a', 'b'] },
    'tsconfig.json': { files: ['root.ts'] },
    'root.ts': fn('r'),
    'a/package.json': { name: 'a' },
    'b/package.json': { name: 'b' },
    'a/one.ts': fn('who'),
    'b/two.ts': fn('who'),
    'b/use.ts': use,
    'a/tsconfig.json': {
      compilerOptions: { baseUrl: '..', paths: { selector: ['a/one.ts'] } },
      include: ['.', '../b'],
    },
    'b/tsconfig.json': {
      compilerOptions: { baseUrl: '..', paths: { selector: ['b/two.ts'] } },
      include: ['.'],
    },
    ...extra,
  };
}

// Reverse execution by assigning different sorted paths, never by submitting an unsorted table.
const later = (tree) => JSON.parse(JSON.stringify(tree).replace(/("|\/)a(?=\/|\\?")/g, '$1c'));
const ordinary = {
  call: 'b/two.ts',
  docs: ['root.ts', 'a/one.ts', 'b/two.ts', 'b/use.ts'],
  ran: 'a,b',
};
const cases = [];
function add(id, name, tree, table, want) {
  cases.push({ id, name, tree, table, want });
}

add('01', 'Prime overlap, a first', two(), both, ordinary);
add('02', 'Prime overlap, b first', later(two()), { members: ['b', 'c'], candidates: ['b', 'c'] }, {
  ...ordinary, docs: ['root.ts', 'c/one.ts', 'b/two.ts', 'b/use.ts'], ran: 'b,c',
});
add('03', 'b broken: a does not fill it', two({ 'b/tsconfig.json': '{ "include": [' }), both, {
  call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a', skipped: 'b',
});
add('04', 'b has no config: a does not fill it', two({ 'b/tsconfig.json': undefined }), {
  members, candidates: ['a'],
}, { call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a' });
add('05', 'b extends an unavailable preset', two({ 'b/tsconfig.json': { extends: 'preset/tsconfig.json' } }), both, {
  call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a', skipped: 'b',
});
add('06', 'a references b', two({
  'a/tsconfig.json': { include: ['.'], references: [{ path: '../b' }] },
}), both, ordinary);
add('07', 'own references', two({
  'a/tsconfig.json': { files: [], references: [{ path: './tsconfig.lib.json' }] },
  'a/tsconfig.lib.json': { include: ['one.ts'] },
}), both, ordinary);
add('08', 'own reference is missing', two({
  'a/tsconfig.json': { files: [], references: [{ path: './tsconfig.lib.json' }] },
}), both, {
  call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a',
});
add('09', 'nested member', two({
  'a/in/package.json': { name: 'in' }, 'a/in/x.ts': fn('x'), 'a/in/tsconfig.json': {},
}), { members: ['a', 'a/in', 'b'], candidates: ['a', 'a/in', 'b'] }, {
  call: 'b/two.ts', docs: ['root.ts', 'a/one.ts', 'a/in/x.ts', 'b/two.ts', 'b/use.ts'], ran: 'a,a/in,b',
});
add('10', 'root holds one file of a member', two({
  'tsconfig.json': {
    files: ['root.ts', 'b/use.ts'], compilerOptions: { baseUrl: '.', paths: { selector: ['a/one.ts'] } },
  },
}), both, {
  call: 'a/one.ts', docs: ['root.ts', 'b/use.ts', 'a/one.ts', 'b/two.ts'], ran: 'a,b',
});
add('11', 'root covers everything', two({
  'tsconfig.json': { compilerOptions: { baseUrl: '.', paths: { selector: ['b/two.ts'] } } },
}), both, { ...ordinary, ran: '', same: true });
add('12', 'root excludes a member', two({
  'tsconfig.json': { exclude: ['b'], compilerOptions: { baseUrl: '.' } },
}), both, { ...ordinary, ran: 'b' });
add('13', 'authored references first, unchanged', two({
  'tsconfig.json': { files: ['root.ts'], references: [{ path: './a' }] },
}), { members, candidates: ['b'] }, { ...ordinary, call: 'a/one.ts', ran: '', prefix: true });
add('14', 'root project has no files', two({ 'tsconfig.json': { files: [] } }), both, {
  ...ordinary, docs: ['a/one.ts', 'b/two.ts', 'b/use.ts'],
});
add('15', 'each package gets its own version of a preset', two({
  'a/tsconfig.json': { extends: 'preset/tsconfig.json', include: ['.'] },
  'b/tsconfig.json': { extends: 'preset/tsconfig.json', include: ['.'] },
  'node_modules/preset/tsconfig.json': { compilerOptions: { baseUrl: '../..', paths: { selector: ['a/one.ts'] } } },
  'b/node_modules/preset/tsconfig.json': { compilerOptions: { baseUrl: '../../..', paths: { selector: ['b/two.ts'] } } },
}), both, ordinary);
add('16', 'a reads a file of b that it may not emit', two({
  'a/uses.ts': 'import { call } from "../b/use";\nexport const n = call();\n',
}), both, {
  ...ordinary, docs: ['root.ts', 'a/one.ts', 'a/uses.ts', 'b/two.ts', 'b/use.ts'],
});
add('17', 'no candidates', two(), { members, candidates: [] }, {
  call: null, docs: ['root.ts'], ran: '', same: true,
});

function jsx() {
  return two({
    'root.ts': fn('r'),
    'jsx.d.ts': 'declare module "one/jsx-runtime" { export function jsx(): any; export namespace JSX { interface IntrinsicElements { a: any } } }\n'
      + 'declare module "two/jsx-runtime" { export function jsx(): any; export namespace JSX { interface IntrinsicElements { a: any } } }\n',
    'b/use.ts': undefined,
    'b/v.tsx': use + 'export const v = <a>{call()}</a>;\n',
    'a/r.ts': 'import { v } from "../b/v";\nexport const w = v;\n',
    'a/tsconfig.json': {
      compilerOptions: { jsx: 'react-jsx', jsxImportSource: 'one', module: 'esnext', moduleResolution: 'bundler' },
      include: ['.', '../jsx.d.ts'],
    },
    'b/tsconfig.json': {
      compilerOptions: {
        jsx: 'react-jsx', jsxImportSource: 'two', module: 'esnext', moduleResolution: 'bundler',
        paths: { selector: ['./two.ts'] },
      },
      include: ['.', '../jsx.d.ts'],
    },
  });
}
const jsxWant = {
  file: 'b/v.tsx', call: 'b/two.ts', occ: true,
  docs: ['root.ts', 'a/one.ts', 'a/r.ts', 'b/two.ts', 'b/v.tsx'], ran: 'a,b',
};
add('18', 'JSX settings differ, a first', jsx(), both, jsxWant);
add('19', 'JSX settings differ, b first', later(jsx()), { members: ['b', 'c'], candidates: ['b', 'c'] }, {
  ...jsxWant, docs: ['root.ts', 'c/one.ts', 'c/r.ts', 'b/two.ts', 'b/v.tsx'], ran: 'b,c',
});
add('20', 'JSX settings differ, the root reads first', {
  ...jsx(),
  'tsconfig.json': {
    files: ['root.ts'],
    compilerOptions: { jsx: 'react-jsx', jsxImportSource: 'one', module: 'esnext', moduleResolution: 'bundler' },
  },
  'root.ts': 'import { v } from "./b/v";\nexport const w = v;\n',
}, both, jsxWant);
add('21', 'a preset appears only after the authored phase', two({
  'tsconfig.json': {
    files: ['root.ts'],
    compilerOptions: {
      module: 'commonjs', moduleResolution: 'node10', resolveJsonModule: true,
      paths: { selector: ['./node_modules/preset/tsconfig.json', './fallback.ts'] },
    },
  },
  'fallback.ts': fn('who'), 'root.ts': use,
  'a/tsconfig.json': { extends: 'preset/tsconfig.json', include: ['.'] },
}), { ...both, overlay: { 'node_modules/preset/tsconfig.json': '{"compilerOptions":{"target":"es2022"}}' } }, {
  ...ordinary, file: 'root.ts', call: 'fallback.ts', external: true, prefix: true,
});
add('22', 'invalid authored config fails as today', two({
  'tsconfig.json': { files: ['root.ts'], compilerOptions: { module: 'nonsense' } },
}), both, { call: null, docs: [], ran: '', status: 1 });
add('23', 'valid empty root, nothing committed', two({
  'tsconfig.json': { files: [] }, 'a/tsconfig.json': '{', 'b/tsconfig.json': '{',
}), both, { call: null, docs: [], ran: '', skipped: 'a,b', status: 1 });
add('24', 'one file of a package fails after a reference has emitted', two({
  'a/tsconfig.json': { include: ['one.ts'], references: [{ path: './tsconfig.lib.json' }] },
  'a/tsconfig.lib.json': { include: ['lib.ts'] }, 'a/lib.ts': fn('lib'),
}), both, {
  call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a',
  fail: 'a/one.ts', prefix: true,
});
add('25', 'a reference to a folder in no package', two({
  'a/tsconfig.json': { include: ['.'], references: [{ path: '../lib' }] }, 'lib/tsconfig.json': {},
}), both, { call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a' });
add('26', 'a reference outside the checkout', two({
  'a/tsconfig.json': { include: ['.'], references: [{ path: '../../x' }] },
}), both, { call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a' });
add('27', 'own references in a circle', two({
  'a/tsconfig.json': { files: [], references: [{ path: './tsconfig.lib.json' }] },
  'a/tsconfig.lib.json': { include: ['one.ts'], references: [{ path: '.' }] },
}), both, ordinary);
add('28', 'broad root include without allowJs', two({
  'tsconfig.json': { include: ['**/*'], compilerOptions: { baseUrl: '.', paths: { selector: ['b/two.ts'] } } },
  'a/j.js': fn('j'), 'a/tsconfig.json': { compilerOptions: { allowJs: true }, include: ['.'] },
}), both, { ...ordinary, docs: ['root.ts', 'a/one.ts', 'a/j.js', 'b/two.ts', 'b/use.ts'], ran: 'a', prefix: true });
add('29', 'a package is the root outDir', two({
  'tsconfig.json': { include: ['**/*'], compilerOptions: { outDir: 'b' } },
}), both, { ...ordinary, ran: 'b', prefix: true });
add('30', 'a unique package calls a skipped twin of an authored file', {
  'package.json': { name: 'root' }, 'tsconfig.json': { include: ['a/index.ts'] },
  'a/package.json': { name: 'shared', version: '1.0.0' }, 'a/index.ts': who(1),
  'b/package.json': { name: 'shared', version: '1.0.0' }, 'b/tsconfig.json': { include: ['index.ts'] },
  'b/index.ts': who(2), 'c/package.json': { name: 'c' }, 'c/tsconfig.json': { include: ['use.ts'] },
  'c/use.ts': from('../b/index'),
}, { members: ['a', 'b', 'c'], candidates: ['b', 'c'] }, {
  file: 'c/use.ts', call: null, docs: ['a/index.ts'], ran: '', skipped: 'b,c', code: 'identity', same: true,
});
add('31', 'no root manifest and a nameless member', {
  'tsconfig.json': { include: ['root.ts'] }, 'root.ts': from('./index'), 'index.ts': who(1),
  'a/package.json': { private: true }, 'a/tsconfig.json': { include: ['index.ts'] }, 'a/index.ts': who(2),
}, { members: ['a'], candidates: ['a'] }, {
  file: 'root.ts', call: undefined, docs: ['root.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('32', 'no version and version HEAD', {
  'package.json': { name: 'root' }, 'tsconfig.json': { include: ['root.ts'] }, 'root.ts': from('./b/index'),
  'a/package.json': { name: 'shared' }, 'a/tsconfig.json': { include: ['index.ts'] }, 'a/index.ts': who(2),
  'b/package.json': { name: 'shared', version: 'HEAD' }, 'b/index.ts': who(1),
}, { members, candidates: ['a'] }, {
  file: 'root.ts', call: undefined, docs: ['root.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('33', 'an authored reference without a manifest and a nameless member', {
  'package.json': { name: 'root' }, 'tsconfig.json': { files: [], references: [{ path: './r' }] },
  'r/tsconfig.json': { include: ['use.ts'] }, 'r/index.ts': who(1), 'r/use.ts': from('./index'),
  'a/package.json': { private: true }, 'a/tsconfig.json': { include: ['index.ts'] }, 'a/index.ts': who(2),
}, { members: ['a'], candidates: ['a'] }, {
  file: 'r/use.ts', call: undefined, docs: ['r/use.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('34', 'a shared name that a package neither defines nor uses', two({
  'x/package.json': { name: 't' }, 'x/i.ts': who(1), 'y/package.json': { name: 't' }, 'y/i.ts': who(2),
}), both, { ...ordinary, prefix: true });
add('35', 'one package with several nameless manifests inside', two({
  'a/p/package.json': { type: 'module' }, 'a/p/i.ts': who(1),
  'a/q/package.json': { type: 'module' }, 'a/q/i.ts': who(2),
}), both, {
  call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a',
  code: 'identity', prefix: true,
});
add('36', 'invalid authored child, stock has documents', two({
  'tsconfig.json': { files: ['root.ts'], references: [{ path: './b' }] },
  'b/tsconfig.json': { include: ['.'], compilerOptions: { module: 'invalid' } },
}), { members, candidates: ['a'] }, {
  call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a', prefix: true, authored: 'documents',
});
add('37', 'invalid authored child, stock is empty', two({
  'tsconfig.json': { files: [], references: [{ path: './b' }] },
  'b/tsconfig.json': { include: ['.'], compilerOptions: { module: 'invalid' } },
}), { members, candidates: ['a'] }, {
  call: null, docs: [], ran: '', status: 1, authored: 'invalid',
});
add('38', 'jsconfig root through its generated tsconfig', two({
  'tsconfig.json': { extends: './jsconfig.json', compilerOptions: { allowJs: true } },
  'jsconfig.json': { files: ['r.js'] }, 'r.js': fn('r'),
}), both, { ...ordinary, docs: ['r.js', 'a/one.ts', 'b/two.ts', 'b/use.ts'], prefix: true });
add('39', 'a reference to a member without a config', two({
  'a/tsconfig.json': { include: ['.'], references: [{ path: '../b' }] }, 'b/tsconfig.json': undefined,
}), { members, candidates: ['a'] }, { call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a' });
add('40', 'an own reference that the table does not list', two({
  'a/tsconfig.json': { files: [], references: [{ path: './tsconfig.lib.json' }] },
  'a/tsconfig.lib.json': { include: ['one.ts'] },
}), { ...both, configs: ['a/tsconfig.json', 'b/tsconfig.json'] }, {
  call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', skipped: 'a', code: 'reference',
});
add('41', 'config limit, a failed package counts', two({ 'a/tsconfig.json': '{' }), {
  ...both, configsLeft: 1,
}, { call: null, docs: ['root.ts'], ran: '', skipped: 'a,b', same: true });

const refused = { call: null, docs: [], ran: '', status: 2 };
add('42', 'unknown table version', two(), { ...both, version: 2 }, refused);
const overflow = Array.from({ length: 257 }, (_, index) => `p${String(index).padStart(3, '0')}`);
add('43', 'more than 256 candidates', two(), {
  members: overflow, candidates: overflow, configs: overflow.map((member) => `${member}/tsconfig.json`),
}, refused);
const invalidTables = [
  ['44', 'no JSON', { raw: '{' }],
  ['45', 'an empty object', { raw: '{}' }],
  ['46', 'no table at all', { raw: null }],
  ['47', 'no version', { version: undefined }],
  ['48', 'no candidates field', { candidates: undefined }],
  ['49', 'members is text', { members: 'a' }],
  ['50', 'candidates out of order', { candidates: ['b', 'a'] }],
  ['51', 'a member twice', { members: ['a', 'a', 'b'] }],
  ['52', 'a path with ..', { members: ['../x', 'a', 'b'] }],
  ['53', 'a candidate is no member', { members: ['a'] }],
  ['54', 'a candidate without a listed config', { configs: ['a/tsconfig.json'] }],
  ['55', 'configs lists tsconfigUnused.json', { configs: ['a/tsconfig.json', 'a/tsconfigUnused.json', 'b/tsconfig.json'] }],
  ['56', 'replaces is not in configs', { replaces: ['a/x.json'] }],
  ['57', 'an overlay target twice', { overlay: { 'node_modules/p/tsconfig.json': '{}' }, twice: true }],
  ['58', 'an overlay entry without a hash', { overlay: { 'node_modules/p/tsconfig.json': '{}' }, sha: 7 }],
  ['59', 'configsLeft is text', { configsLeft: '9' }],
];
for (const [id, name, table] of invalidTables) add(id, `refused: ${name}`, two(), { ...both, ...table }, refused);

const library = {
  'package.json': { name: 'root' }, 'a/package.json': { name: 'typescript', version: '5.9.3' },
  'a/lib/lib.dom.d.ts': 'export declare function fetch(x: string): any;\n',
  'c/package.json': { name: 'c' }, 'c/use.ts': 'export const r = fetch("/x");\n',
};
add('60', 'a package uses the TypeScript library, and a captured folder has its identity', {
  ...library, 'tsconfig.json': { files: ['a/lib/lib.dom.d.ts'] },
  'c/tsconfig.json': { include: ['use.ts'], compilerOptions: { lib: ['es2022', 'dom'] } },
}, { members: ['a', 'c'], candidates: ['c'] }, {
  call: null, docs: ['a/lib/lib.dom.d.ts'], ran: '', skipped: 'c', code: 'identity', same: true,
});
add('61', 'the root uses the TypeScript library, and a package has its identity', {
  ...library, 'tsconfig.json': { files: ['c/use.ts'], compilerOptions: { lib: ['es2022', 'dom'] } },
  'a/tsconfig.json': { files: ['lib/lib.dom.d.ts'] },
}, { members: ['a', 'c'], candidates: ['a'] }, {
  call: null, docs: ['c/use.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('62', 'the same with another version: nothing is skipped', {
  ...library, 'a/package.json': { name: 'typescript', version: '5.0.0' },
  'tsconfig.json': { files: ['a/lib/lib.dom.d.ts'] },
  'c/tsconfig.json': { include: ['use.ts'], compilerOptions: { lib: ['es2022', 'dom'] } },
}, { members: ['a', 'c'], candidates: ['c'] }, {
  call: null, docs: ['a/lib/lib.dom.d.ts', 'c/use.ts'], ran: 'c', prefix: true,
});
add('63', 'only a later project of the package reads the library', {
  ...library, 'tsconfig.json': { files: ['c/r.ts'] }, 'c/r.ts': fn('r'),
  'a/tsconfig.json': {
    files: ['use.ts'], compilerOptions: { lib: ['es2022', 'dom'] }, references: [{ path: './tsconfig.lib.json' }],
  },
  'a/tsconfig.lib.json': { files: ['lib/lib.dom.d.ts'], compilerOptions: { noLib: true } },
  'a/use.ts': 'export const r = 1;\n',
}, { members: ['a', 'c'], candidates: ['a'] }, {
  call: null, docs: ['c/r.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('64', 'no program reads the library: its identity is free', {
  ...library, 'tsconfig.json': { files: ['c/r.ts'], compilerOptions: { noLib: true } }, 'c/r.ts': fn('r'),
  'a/tsconfig.json': { files: ['lib/lib.dom.d.ts'], compilerOptions: { noLib: true } },
}, { members: ['a', 'c'], candidates: ['a'] }, {
  call: null, docs: ['c/r.ts', 'a/lib/lib.dom.d.ts'], ran: 'a', prefix: true,
});
add('65', 'overlay outside the allowed places', two(), { ...both, overlay: { 'a/one.ts': 'x' } }, refused);
add('66', 'overlay with other bytes than planned', two(), {
  ...both, overlay: { 'node_modules/p/tsconfig.json': '{}' }, sha: '0',
}, refused);

// Use all five frozen fixtures verbatim, not a reconstructed equivalent table/tree/report.
const shop = fixture('tree.json');
add('67', 'contract: the valid table gives report.json', shop, { contractTable: 'table-valid.json' }, {
  report: fixture('report.json'), call: null, docs: ['root.ts', 'packages/a/lib.ts', 'packages/a/one.ts'],
  ran: 'packages/a', prefix: true,
});
add('68', 'contract: the rejected table', shop, { contractTable: 'table-rejected.json' }, refused);
add('69', 'own references in folders without a manifest: names come from the package', {
  'package.json': { name: 'root', workspaces: ['a'] }, 'tsconfig.json': { files: [] },
  'a/package.json': { name: '@acme/a', version: '1.0.0' },
  'a/tsconfig.json': { files: [], references: [{ path: './src' }, { path: './test' }] },
  'a/src/tsconfig.json': {}, 'a/test/tsconfig.json': {},
  'a/src/index.ts': who(1), 'a/test/index.ts': who(2), 'a/test/use.ts': from('./index'),
}, { members: ['a'], candidates: ['a'] }, {
  file: 'a/test/use.ts', call: 'a/test/index.ts', docs: ['a/src/index.ts', 'a/test/index.ts', 'a/test/use.ts'],
  ran: 'a', symbol: 'scip-typescript npm @acme/a 1.0.0 test/`index.ts`/who().',
});
const viaB = { ...ordinary, prefix: true };
const based = { 'b/tsconfig.json': { extends: '../tsconfig.base.json', include: ['.'] } };
const selector = (up, target) => JSON.stringify({ compilerOptions: { baseUrl: up, paths: { selector: [target] } } });
const pnpm = 'node_modules/.pnpm/preset@1/node_modules/';
add('70', 'two own projects include the same file: one document', two({
  'a/tsconfig.json': { include: ['one.ts'], references: [{ path: './tsconfig.lib.json' }] },
  'a/tsconfig.lib.json': { include: ['one.ts'] },
}), both, viaB);
add('71', 'a base config outside the package extends a preset', two({
  ...based, 'tsconfig.base.json': { extends: 'preset/tsconfig.json' },
}), { ...both, overlay: { 'node_modules/preset/tsconfig.json': selector('../..', 'b/two.ts') } }, viaB);
add('72', 'the same with pnpm: a forwarder at the link, the files at their real path', two({
  ...based, 'tsconfig.base.json': { extends: 'preset' },
}), {
  ...both,
  overlay: {
    'node_modules/preset/tsconfig.json': '{"extends":"../.pnpm/preset@1/node_modules/preset/configs/x.json"}',
    [pnpm + 'preset/configs/x.json']: '{"extends":"../../base/tsconfig.json"}',
    [pnpm + 'base/tsconfig.json']: selector('../../../../..', 'b/two.ts'),
  },
}, viaB);
add('73', 'the same with a subpath that exports decide', two({
  ...based, 'tsconfig.base.json': { extends: '@x/preset/node' },
}), {
  ...both,
  overlay: {
    'node_modules/@x/preset/node.json': '{"extends":"./configs/x.json"}',
    'node_modules/@x/preset/configs/x.json': selector('../../../..', 'b/two.ts'),
  },
}, viaB);
add('74', 'a base config that is not captured', two(based), both, {
  call: null, docs: ['root.ts', 'a/one.ts'], ran: 'a', skipped: 'b', code: 'config',
});
add('75', 'an empty name and a missing one', {
  'package.json': { name: 'root' }, 'tsconfig.json': { include: ['a/index.ts'] },
  'a/package.json': { name: '', version: '' }, 'a/index.ts': who(1),
  'b/package.json': {}, 'b/tsconfig.json': {}, 'b/index.ts': who(2),
}, { members, candidates: ['b'] }, {
  call: null, docs: ['a/index.ts'], ran: '', skipped: 'b', code: 'identity', same: true,
});
function pair(first, second, clash) {
  return [{
    'package.json': { name: 'root' }, 'tsconfig.json': { include: ['a/index.ts'] },
    'a/package.json': first, 'a/index.ts': who(1),
    'b/package.json': second, 'b/tsconfig.json': {}, 'b/index.ts': who(2),
  }, { members, candidates: ['b'] }, clash ? {
    call: null, docs: ['a/index.ts'], ran: '', skipped: 'b', code: 'identity', same: true,
  } : { call: null, docs: ['a/index.ts', 'b/index.ts'], ran: 'b', prefix: true }];
}
add('76', 'an empty version and none are different', ...pair({ name: 'shared', version: '' }, { name: 'shared' }, false));
add('77', 'an empty version twice', ...pair({ name: 'shared', version: '' }, { name: 'shared', version: '' }, true));
add('78', 'an empty version and a dot', ...pair({ name: 'shared', version: '' }, { name: 'shared', version: '.' }, true));
add('79', 'an empty name with a version and no name are different', ...pair({ name: '', version: '1.0.0' }, { version: '1.0.0' }, false));
add('80', 'an authored child without a manifest inside a named package is nameless', {
  'package.json': { name: 'root' }, 'tsconfig.json': { files: [], references: [{ path: './n/child' }] },
  'n/package.json': { name: 'n' }, 'n/child/tsconfig.json': { include: ['use.ts'] },
  'n/child/index.ts': who(1), 'n/child/use.ts': from('./index'),
  'a/package.json': { private: true }, 'a/tsconfig.json': { include: ['index.ts'] }, 'a/index.ts': who(2),
}, { members: ['a', 'n'], candidates: ['a'] }, {
  file: 'n/child/use.ts', call: undefined, docs: ['n/child/use.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});

// Outside files are ordinary small fixtures under the fresh suite directory. No shared
// checkout, installed package or caller-owned scratch tree is modified or removed.
const outside = path.join(suite, 'ext');
write(path.join(suite, 'node_modules/@types/zed/package.json'), { name: '@types/zed', version: '1.0.0' });
write(path.join(suite, 'node_modules/@types/zed/index.d.ts'), 'declare function zed(): number;\n');
write(path.join(outside, 'package.json'), { name: 'shared', version: '1.0.0' });
write(path.join(outside, 'index.ts'), who(3));
const ancestorTypes = {
  'package.json': { name: 'root' }, 'a/package.json': { name: '@types/zed', version: '1.0.0' },
  'a/index.d.ts': 'declare function zed(): number;\n',
  'c/package.json': { name: 'c' }, 'c/use.ts': 'export const z = zed();\n',
};
const absolute = { compilerOptions: { paths: { ext: [path.join(outside, 'index.ts')] } } };
const absoluteTree = {
  'package.json': { name: 'root' }, 'a/package.json': { name: 'shared', version: '1.0.0' },
  'a/index.ts': who(1), 'c/package.json': { name: 'c' }, 'c/use.ts': from('ext'),
};
add('81', '@types above the run, used by a package', {
  ...ancestorTypes, 'tsconfig.json': { files: ['a/index.d.ts'] }, 'c/tsconfig.json': { include: ['use.ts'] },
}, { members: ['a', 'c'], candidates: ['c'] }, {
  call: null, docs: ['a/index.d.ts'], ran: '', skipped: 'c', code: 'identity', same: true,
});
add('82', '@types above the run, used by the root', {
  ...ancestorTypes, 'tsconfig.json': { files: ['c/use.ts'] }, 'a/tsconfig.json': { files: ['index.d.ts'] },
}, { members: ['a', 'c'], candidates: ['a'] }, {
  call: null, docs: ['c/use.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});
add('83', '@types above the run, no captured folder shares it', {
  ...ancestorTypes, 'a/package.json': { name: 'a' }, 'tsconfig.json': { files: ['a/index.d.ts'] },
  'c/tsconfig.json': { include: ['use.ts'] },
}, { members: ['a', 'c'], candidates: ['c'] }, {
  call: null, docs: ['a/index.d.ts', 'c/use.ts'], ran: 'c', prefix: true,
});
add('84', 'absolute paths, used by a package', {
  ...absoluteTree, 'tsconfig.json': { files: ['a/index.ts'] }, 'c/tsconfig.json': { include: ['use.ts'], ...absolute },
}, { members: ['a', 'c'], candidates: ['c'] }, {
  call: null, docs: ['a/index.ts'], ran: '', skipped: 'c', code: 'identity', same: true,
});
add('85', 'absolute paths, used by the root', {
  ...absoluteTree, 'tsconfig.json': { files: ['c/use.ts'], ...absolute }, 'a/tsconfig.json': { files: ['index.ts'] },
}, { members: ['a', 'c'], candidates: ['a'] }, {
  call: null, docs: ['c/use.ts'], ran: '', skipped: 'a', code: 'identity', same: true,
});

// Independent closed inventory: neither a successful prefix nor a reduced declaration list
// can satisfy the 85-case gate. The runner also compares actual completed IDs below.
const inventory = [
  'Prime overlap, a first',
  'Prime overlap, b first',
  'b broken: a does not fill it',
  'b has no config: a does not fill it',
  'b extends an unavailable preset',
  'a references b',
  'own references',
  'own reference is missing',
  'nested member',
  'root holds one file of a member',
  'root covers everything',
  'root excludes a member',
  'authored references first, unchanged',
  'root project has no files',
  'each package gets its own version of a preset',
  'a reads a file of b that it may not emit',
  'no candidates',
  'JSX settings differ, a first',
  'JSX settings differ, b first',
  'JSX settings differ, the root reads first',
  'a preset appears only after the authored phase',
  'invalid authored config fails as today',
  'valid empty root, nothing committed',
  'one file of a package fails after a reference has emitted',
  'a reference to a folder in no package',
  'a reference outside the checkout',
  'own references in a circle',
  'broad root include without allowJs',
  'a package is the root outDir',
  'a unique package calls a skipped twin of an authored file',
  'no root manifest and a nameless member',
  'no version and version HEAD',
  'an authored reference without a manifest and a nameless member',
  'a shared name that a package neither defines nor uses',
  'one package with several nameless manifests inside',
  'invalid authored child, stock has documents',
  'invalid authored child, stock is empty',
  'jsconfig root through its generated tsconfig',
  'a reference to a member without a config',
  'an own reference that the table does not list',
  'config limit, a failed package counts',
  'unknown table version',
  'more than 256 candidates',
  'refused: no JSON',
  'refused: an empty object',
  'refused: no table at all',
  'refused: no version',
  'refused: no candidates field',
  'refused: members is text',
  'refused: candidates out of order',
  'refused: a member twice',
  'refused: a path with ..',
  'refused: a candidate is no member',
  'refused: a candidate without a listed config',
  'refused: configs lists tsconfigUnused.json',
  'refused: replaces is not in configs',
  'refused: an overlay target twice',
  'refused: an overlay entry without a hash',
  'refused: configsLeft is text',
  'a package uses the TypeScript library, and a captured folder has its identity',
  'the root uses the TypeScript library, and a package has its identity',
  'the same with another version: nothing is skipped',
  'only a later project of the package reads the library',
  'no program reads the library: its identity is free',
  'overlay outside the allowed places',
  'overlay with other bytes than planned',
  'contract: the valid table gives report.json',
  'contract: the rejected table',
  'own references in folders without a manifest: names come from the package',
  'two own projects include the same file: one document',
  'a base config outside the package extends a preset',
  'the same with pnpm: a forwarder at the link, the files at their real path',
  'the same with a subpath that exports decide',
  'a base config that is not captured',
  'an empty name and a missing one',
  'an empty version and none are different',
  'an empty version twice',
  'an empty version and a dot',
  'an empty name with a version and no name are different',
  'an authored child without a manifest inside a named package is nameless',
  '@types above the run, used by a package',
  '@types above the run, used by the root',
  '@types above the run, no captured folder shares it',
  'absolute paths, used by a package',
  'absolute paths, used by the root',
];
const expectedIds = Array.from({ length: 85 }, (_, index) => String(index + 1).padStart(2, '0'));
assert.equal(inventory.length, 85);
assert.equal(new Set(inventory).size, 85);
assert.deepEqual(cases.map((entry) => entry.id), expectedIds, 'declared case IDs');
assert.deepEqual(cases.map((entry) => entry.name), inventory, 'declared case names');

const faultFile = path.join(suite, 'file-fault.cjs');
write(faultFile, `
'use strict';
const Module = require('node:module');
const original = Module._load;
const patched = new WeakSet();
Module._load = function (request, ...args) {
  const loaded = original.call(this, request, ...args);
  if (/FileIndexer$/.test(request) && loaded.FileIndexer && !patched.has(loaded.FileIndexer)) {
    patched.add(loaded.FileIndexer);
    const index = loaded.FileIndexer.prototype.index;
    loaded.FileIndexer.prototype.index = function (...args) {
      if (this.input.path.endsWith('/' + process.env.TRELLIS_RAW_FAIL_FILE)) throw new Error('injected file failure');
      return index.apply(this, args);
    };
  }
  return loaded;
};
`);

function prepare(entry, suffix = entry.id) {
  const root = path.join(suite, suffix);
  fs.mkdirSync(root);
  for (const [file, value] of Object.entries(entry.tree)) {
    if (value !== undefined) write(path.join(root, file), value);
  }
  const input = path.join(suite, `${suffix}-inputs`);
  fs.mkdirSync(input);
  const tableFile = path.join(input, 'table.json');
  if (entry.table.contractTable) {
    fs.copyFileSync(path.join(contract, entry.table.contractTable), tableFile);
    fs.copyFileSync(path.join(contract, 'preset.json'), path.join(input, 'preset.json'));
  } else {
    const { raw, overlay = {}, twice, sha, ...fields } = entry.table;
    const supplied = Object.entries(overlay).map(([to, bytes], index) => {
      const from = `overlay-${index}.json`;
      write(path.join(input, from), bytes);
      return { from, to, sha256: sha ?? hash(bytes) };
    });
    if (twice) supplied.push(supplied[0]);
    const table = {
      version: 1, producer: '0.4.0',
      configs: Object.keys(entry.tree).filter((file) => entry.tree[file] !== undefined
        && /(^|\/)tsconfig(\.[^/]+)?\.json$/.test(file)
        && [].concat(fields.members).some((member) => file.startsWith(`${member}/`))).sort(byteOrder),
      replaces: [], configsLeft: 256, ...fields, overlay: supplied,
    };
    if (raw !== null) write(tableFile, raw ?? table);
  }
  return {
    root, input, tableFile,
    output: path.join(suite, `${suffix}.scip`),
    stock: path.join(suite, `${suffix}.stock`),
    report: path.join(suite, `${suffix}.report.json`),
  };
}

function child(argv, root, environment = {}) {
  const result = spawnSync(process.execPath, argv, {
    cwd: root,
    encoding: 'utf8',
    timeout: 120_000,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, ...environment },
  });
  assert.ifError(result.error);
  assert.equal(result.signal, null, `child signal: ${result.stderr}`);
  return result;
}

function runDriver(prepared, want = {}, extra = [], environment = {}) {
  return child([
    ...extra,
    ...(want.fail ? ['--require', faultFile] : []),
    driver, launcher, prepared.tableFile, prepared.report,
    'index', '--output', prepared.output, '--no-progress-bar',
  ], prepared.root, { ...environment, TRELLIS_RAW_FAIL_FILE: want.fail || '' });
}

function readIndex(file) {
  return fs.existsSync(file) ? scip.Index.deserializeBinary(fs.readFileSync(file)) : new scip.Index();
}

function report(prepared) {
  return fs.existsSync(prepared.report) ? JSON.parse(fs.readFileSync(prepared.report, 'utf8')) : undefined;
}

function checkReport(value) {
  assert.deepEqual(Object.keys(value).sort(), [
    'version', 'authored', 'tried', 'configs', 'ran', 'nothingToAdd', 'skipped',
  ].sort(), 'closed report fields');
  assert.equal(value.version, 1);
  assert.ok(['documents', 'empty', 'invalid'].includes(value.authored));
  for (const count of [value.tried, value.configs, value.nothingToAdd]) {
    assert.ok(Number.isInteger(count) && count >= 0 && count <= 256, 'bounded report counts');
  }
  assert.equal(value.tried, value.ran.length + value.nothingToAdd + value.skipped.length, 'report arithmetic');
  if (value.authored === 'invalid') assert.equal(value.tried, 0);
  for (const row of value.ran) {
    assert.equal(row.length, 2);
    assert.equal(typeof row[0], 'string');
    assert.ok(Number.isInteger(row[1]) && row[1] > 0, 'committed document count');
  }
  for (const row of value.skipped) {
    assert.equal(row.length, 3);
    assert.equal(typeof row[0], 'string');
    assert.ok(['config', 'reference', 'preset', 'identity', 'limit', 'failed'].includes(row[1]));
    assert.equal(typeof row[2], 'string');
    assert.ok(Array.from(row[2]).length <= 200, 'bounded skip detail');
  }
}

function checkRefusal(prepared, result) {
  assert.equal(result.status, 2, result.stderr);
  assert.match(result.stderr, /^package table refused:/);
  assert.equal(result.stdout, '', 'no indexing before refusal');
  assert.equal(fs.existsSync(prepared.report), false, 'no refused-table report');
  assert.equal(fs.existsSync(prepared.output), false, 'no refused-table output');
}

function checkCase(entry) {
  const prepared = prepare(entry);
  const stock = child([launcher, 'index', '--output', prepared.stock, '--no-progress-bar'], prepared.root);
  const result = runDriver(prepared, entry.want);
  const { want } = entry;
  assert.equal(result.status, want.status ?? 0, result.stderr);
  if (want.status === 2) checkRefusal(prepared, result);
  const index = readIndex(prepared.output);
  const paths = index.documents.map((document) => document.relative_path);
  assert.equal(new Set(paths).size, paths.length, 'no duplicate document emission before dedup');
  assert.deepEqual([...paths].sort(), [...want.docs].sort(), 'exact document paths');
  const definitions = new Map();
  for (const document of index.documents) {
    for (const occurrence of document.occurrences) {
      if (occurrence.symbol_roles & 1) definitions.set(occurrence.symbol, document.relative_path);
    }
  }
  let call = null;
  let occurrences = 0;
  for (const document of index.documents) {
    if (document.relative_path === 'b/v.tsx') occurrences = document.occurrences.length;
    if (document.relative_path !== (want.file || 'b/use.ts')) continue;
    for (const occurrence of document.occurrences) {
      if (/who\(\)\.$/.test(occurrence.symbol) && occurrence.range[0] === 1) {
        call = definitions.get(occurrence.symbol)
          || (want.external && /fallback/.test(occurrence.symbol) ? 'fallback.ts' : undefined);
      }
    }
  }
  assert.equal(call, want.call, 'call target (absent and unknown are distinct)');
  const value = report(prepared);
  if (want.status !== 2) {
    assert.ok(value, 'finished run has a complete report');
    checkReport(value);
    const authored = readIndex(prepared.stock).documents;
    assert.deepEqual(index.documents.slice(0, authored.length).map((document) => document.serializeBinary()),
      authored.map((document) => document.serializeBinary()), 'authored document bytes, order and multiplicity');
    assert.equal(index.documents.length, authored.length + value.ran.reduce((sum, row) => sum + row[1], 0),
      'report counts only committed package documents');
  }
  assert.equal(value?.ran.map((row) => row[0]).join() || '', want.ran, 'committed packages');
  assert.equal(value?.skipped.map((row) => row[0]).join() || '', want.skipped || '', 'skipped packages');
  if (want.prefix || want.same) {
    assert.equal(stock.status, 0, `stock comparator failed: ${stock.stderr}`);
    const original = fs.readFileSync(prepared.stock);
    const actual = fs.readFileSync(prepared.output);
    assert.ok(actual.subarray(0, original.length).equals(original), 'stock authored byte prefix and order');
    if (want.same) assert.ok(actual.equals(original), 'full stock bytes');
  }
  if (want.occ) assert.ok(occurrences >= 6, `JSX occurrences: ${occurrences}`);
  if (want.report) assert.deepEqual(value, want.report, 'exact frozen report');
  if (want.symbol) assert.ok(definitions.has(want.symbol), 'exact package-relative symbol');
  if (want.code) assert.ok(value.skipped.every((row) => row[1] === want.code), 'typed skip reason');
  if (want.authored) assert.equal(value.authored, want.authored, 'authored outcome');
  if (entry.id === '41') {
    assert.equal(value.configs, 1, 'failed config attempt consumes allowance');
    assert.deepEqual(value.skipped.map((row) => row[1]), ['config', 'limit']);
  }
  if (entry.id === '24') {
    assert.equal(value.configs, 3, 'all attempted projects count even when their package rolls back');
    assert.deepEqual(value.ran, [['b', 2]], 'rolled-back project documents are not counted');
    assert.equal(value.skipped[0][1], 'failed');
  }
  return value;
}

const completed = [];
let failed = 0;
function check(id, name, assertion) {
  try {
    assertion();
    completed.push(id);
    console.log(`ok ${id} ${name}`);
  } catch (error) {
    failed++;
    console.error(`FAIL ${id} ${name}\n${error.stack}`);
  }
}

if (mode === 'ported') {
  for (const entry of cases) check(entry.id, entry.name, () => checkCase(entry));
  if (failed === 0) assert.deepEqual(completed, expectedIds, 'actual completed case IDs');
} else if (mode === 'c22') {
  runC22();
} else {
  runC22Resources();
}

write(resultFile, {
  producer, typescript, executed: completed.length + failed, failed, skipped: 0, ids: completed,
});
console.log(`${completed.length + failed} ${mode} cases, ${failed} failed, 0 skipped`);
process.exitCode = failed === 0 ? 0 : 1;

function runC22() {
  // This independent selector includes every original refusal category, the exact fixture
  // boundary and fatal publication. None of these results can increase the ported case count.
  check('C22-valid', 'exact supplied table and report', () => checkCase({
    ...cases[66], id: 'C22-valid',
  }));
  check('C22-covered-no-package-program', 'authored-covered packages construct no additional programs', () => {
    const prepared = prepare(cases[10], 'C22-covered-no-package-program');
    const stock = child([launcher, 'index', '--output', prepared.stock, '--no-progress-bar'], prepared.root);
    assert.equal(stock.status, 0, stock.stderr);
    const preload = path.join(prepared.input, 'constructors.cjs');
    const log = path.join(prepared.input, 'constructors.jsonl');
    write(preload, `
'use strict';
const fs = require('node:fs');
const Module = require('node:module');
const load = Module._load;
const patched = new WeakSet();
Module._load = function (request, ...args) {
  const loaded = load.call(this, request, ...args);
  if (/ProjectIndexer$/.test(request) && loaded.ProjectIndexer && !patched.has(loaded)) {
    patched.add(loaded);
    const Stock = loaded.ProjectIndexer;
    loaded.ProjectIndexer = class extends Stock {
      constructor(...args) {
        const phase = new Error().stack.includes('indexPackage') ? 'package' : 'authored';
        super(...args);
        fs.appendFileSync(process.env.TRELLIS_RAW_CONSTRUCTORS, JSON.stringify({ phase }) + '\\n');
      }
    };
  }
  return loaded;
};
`);
    const result = runDriver(prepared, {}, ['--require', preload], { TRELLIS_RAW_CONSTRUCTORS: log });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(fs.existsSync(log), 'the pinned preload observed the authored constructor');
    const constructed = fs.readFileSync(log, 'utf8').trim().split('\n').map((line) => JSON.parse(line));
    assert.deepEqual(constructed.map((event) => event.phase), ['authored'],
      'the authored root constructs once, neither covered package constructs');
    assert.ok(fs.readFileSync(prepared.output).equals(fs.readFileSync(prepared.stock)),
      'covered packages preserve the complete stock artifact bytes');
    assert.deepEqual(readIndex(prepared.output).documents.map((document) => document.relative_path).sort(),
      [...ordinary.docs].sort(), 'the authored root still emits all documents');
    const value = report(prepared);
    checkReport(value);
    assert.deepEqual(value, {
      version: 1, authored: 'documents', tried: 2, configs: 2, ran: [],
      nothingToAdd: 2, skipped: [],
    });
  });
  check('C22-emission-inputs', 'JSON and actual JSX stay in the program, not the output', () => {
    checkCase({
      id: 'C22-emission-inputs',
      tree: two({
        'a/tsconfig.json': {
          compilerOptions: { allowJs: true, jsx: 'preserve', module: 'esnext', moduleResolution: 'bundler' },
          include: ['one.ts', 'package.json', 'tsconfig.json', 'view.jsx'],
        },
        'a/view.jsx': 'export const view = <div />;\n',
      }),
      table: both,
      want: { ...ordinary, prefix: true },
    });
    assert.ok(fs.existsSync(path.join(suite, 'C22-emission-inputs/a/view.jsx')),
      'raw proof really materializes JSX, unlike source capture');
  });
  check('C22-nonemittable-only', 'nonemittable roots count only as nothing to add', () => {
    const value = checkCase({
      id: 'C22-nonemittable-only',
      tree: two({
        'a/tsconfig.json': {
          compilerOptions: { allowJs: true, jsx: 'preserve', module: 'esnext', moduleResolution: 'bundler' },
          files: ['package.json', 'view.jsx'],
        },
        'a/view.jsx': 'export const view = <div />;\n',
      }),
      table: both,
      want: { call: 'b/two.ts', docs: ['root.ts', 'b/two.ts', 'b/use.ts'], ran: 'b', prefix: true },
    });
    assert.equal(value.nothingToAdd, 1);
  });
  for (const entry of cases.filter((entry) => entry.want.status === 2)) {
    check(`C22-${entry.id}`, entry.name, () => {
      const prepared = prepare(entry, `C22-${entry.id}`);
      checkRefusal(prepared, runDriver(prepared));
    });
  }
  const malformed = [
    ['producer', (table) => { table.producer = '0.3.0'; }],
    ['unknown-field', (table) => { table.extra = true; }],
    ['configs-shape', (table) => { table.configs = {}; }],
    ['replaces-shape', (table) => { table.replaces = null; }],
    ['overlay-shape', (table) => { table.overlay = {}; }],
    ['allowance-negative', (table) => { table.configsLeft = -1; }],
    ['allowance-fractional', (table) => { table.configsLeft = 1.5; }],
    ['allowance-over', (table) => { table.configsLeft = 257; }],
    ['absolute-member', (table) => { table.members = ['/a', 'b']; }],
    ['backslash-member', (table) => { table.members = ['a\\x', 'b']; }],
    ['dot-component', (table) => { table.members = ['a/./x', 'b']; }],
    ['nul-component', (table) => { table.members = ['a\0', 'b']; }],
    ['overlay-source-parent', (table) => { table.overlay[0].from = '../preset.json'; }],
    ['overlay-source-absolute', (table) => { table.overlay[0].from = path.join(suite, 'preset.json'); }],
    ['overlay-source-missing', (table) => { table.overlay[0].from = 'missing.json'; }],
    ['overlay-target-parent', (table) => { table.overlay[0].to = 'node_modules/../root.ts'; }],
    ['overlay-extra-field', (table) => { table.overlay[0].extra = true; }],
  ];
  for (const [name, mutate] of malformed) {
    check(`C22-${name}`, 'strict table validation before indexing', () => {
      const prepared = prepare(cases[66], `C22-${name}`);
      const table = JSON.parse(fs.readFileSync(prepared.tableFile, 'utf8'));
      mutate(table);
      write(prepared.tableFile, table);
      checkRefusal(prepared, runDriver(prepared));
    });
  }
  check('C22-report-parent', 'report write fails after documents exist', () => {
    const prepared = prepare(cases[66], 'C22-report-parent');
    prepared.report = path.join(suite, 'absent-parent', 'report.json');
    const result = runDriver(prepared);
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, /package projects failed:/);
    assert.equal(fs.existsSync(prepared.report), false, 'fatal write has no usable report');
    assert.equal(fs.existsSync(path.dirname(prepared.report)), false, 'driver does not create report parents');
    assert.deepEqual(readIndex(prepared.output).documents.map((document) => document.relative_path),
      ['root.ts', 'packages/a/lib.ts', 'packages/a/one.ts'], 'failure occurs after package commit');
  });
  for (const [phase, operation, code] of [
    ['package-write', 'appendFileSync', 'EIO'],
    ['package-write', 'appendFileSync', 'ENOSPC'],
    ['package-partial-append', 'appendFileSync', 'EIO'],
    ['report-write', 'writeFileSync', 'EIO'],
    ['report-write', 'writeFileSync', 'ENOSPC'],
    ['report-rename', 'renameSync', 'EIO'],
  ]) {
    const id = `C22-${phase}-${code}`;
    check(id, 'fatal writes cannot publish a usable report', () => {
      const prepared = prepare(cases[66], id);
      const stock = child([launcher, 'index', '--output', prepared.stock, '--no-progress-bar'], prepared.root);
      assert.equal(stock.status, 0, stock.stderr);
      const authored = fs.readFileSync(prepared.stock);
      const fault = path.join(prepared.input, 'write-fault.cjs');
      write(fault, `
'use strict';
const fs = require('node:fs');
const original = fs[${JSON.stringify(operation)}];
let appends = 0;
fs[${JSON.stringify(operation)}] = function (file, ...args) {
  const target = String(file);
  const output = process.env.TRELLIS_RAW_OUTPUT;
  const report = process.env.TRELLIS_RAW_REPORT;
  const matches = ${phase.startsWith('package')
    ? 'target === output && new Error().stack.includes("commitPackage")'
    : 'target.startsWith(report + ".")'};
  if (matches) {
    ${phase === 'package-partial-append' ? `
    if (++appends === 1) {
      const result = original.call(this, file, ...args);
      fs.writeFileSync(process.env.TRELLIS_RAW_APPEND_LOG, 'complete\\n');
      return result;
    }
    const chunk = Buffer.from(args[0]);
    original.call(this, file, chunk.subarray(0, Math.max(1, Math.floor(chunk.length / 2))));
    fs.appendFileSync(process.env.TRELLIS_RAW_APPEND_LOG, 'partial\\n');
    ` : ''}
    throw Object.assign(new Error('injected ${code}'), { code: ${JSON.stringify(code)} });
  }
  return original.call(this, file, ...args);
};
`);
      const result = runDriver(prepared, {}, ['--require', fault], {
        TRELLIS_RAW_OUTPUT: prepared.output,
        TRELLIS_RAW_REPORT: prepared.report,
        TRELLIS_RAW_APPEND_LOG: path.join(prepared.input, 'append.log'),
      });
      assert.equal(result.status, 1, result.stderr);
      assert.match(result.stderr, new RegExp(`package projects failed: injected ${code}`));
      assert.equal(fs.existsSync(prepared.report), false);
      const actual = fs.readFileSync(prepared.output);
      assert.ok(actual.subarray(0, authored.length).equals(authored),
        'fatal append and report failures retain the exact authored prefix bytes');
      if (phase === 'package-partial-append') {
        assert.equal(fs.readFileSync(path.join(prepared.input, 'append.log'), 'utf8'), 'complete\npartial\n');
        assert.ok(actual.length > authored.length, 'failure follows a completed chunk and a partial later append');
      } else {
        assert.deepEqual(readIndex(prepared.output).documents.map((document) => document.relative_path),
          phase.startsWith('package') ? ['root.ts'] : ['root.ts', 'packages/a/lib.ts', 'packages/a/one.ts'],
          'failed first append commits nothing; report failure is last');
      }
      assert.equal(fs.readdirSync(suite).some((name) => name.startsWith(`${id}.scip.packages-`)), false);
      assert.equal(fs.readdirSync(suite).some((name) => name.startsWith(`${id}.report.json.`)), false);
    });
  }
  runC22Resources();
}

// Keep this selectable independently for a negative control against a supplied older driver.
// Both the full C22 selector and this small group use the same fixtures and assertions.
// node package_projects_raw.cjs c22-resource LAUNCHER DRIVER CONTRACT SCRATCH RESULT
function runC22Resources() {
  const faults = [
    { id: 'C22-candidate-config-ENOMEM', kind: 'typescript', target: 'packages/a/tsconfig.json' },
    { id: 'C22-candidate-source-ENOMEM', kind: 'typescript', target: 'packages/a/one.ts', buffered: true },
    { id: 'C22-candidate-manifest-ENOMEM', kind: 'package-manifest', target: 'packages/a/package.json' },
    { id: 'C22-captured-identity-ENOMEM', kind: 'captured-identity', target: 'packages/a/package.json' },
    { id: 'C22-outside-identity-ENOMEM', kind: 'outside-identity', outside: true, buffered: true },
    { id: 'C22-authored-files-ordinary-then-ENOMEM', kind: 'authored-files' },
    { id: 'C22-package-files-ordinary-then-ENOMEM', kind: 'package-files', buffered: true },
    {
      id: 'C22-candidate-realpath-ENOMEM', kind: 'typescript-realpath',
      target: 'packages/a/node_modules/realpath-probe/index.d.ts', buffered: true,
    },
  ];
  const ids = [
    'C22-candidate-config-ENOMEM',
    'C22-candidate-source-ENOMEM',
    'C22-candidate-manifest-ENOMEM',
    'C22-captured-identity-ENOMEM',
    'C22-outside-identity-ENOMEM',
    'C22-authored-files-ordinary-then-ENOMEM',
    'C22-package-files-ordinary-then-ENOMEM',
    'C22-candidate-realpath-ENOMEM',
  ];
  assert.deepEqual(faults.map((fault) => fault.id), ids, 'closed resource-fault inventory');
  const start = completed.length;
  const failures = failed;
  for (const fault of faults) {
    check(fault.id, 'swallowed resource failure is fatal, independently of ordinary file errors', () => {
      const tree = { ...shop };
      if (fault.kind === 'authored-files') {
        tree['tsconfig.json'] = { files: ['root.ts', 'first.ts', 'second.ts'] };
        tree['first.ts'] = fn('first');
        tree['second.ts'] = fn('second');
      } else if (fault.kind === 'package-files') {
        tree['packages/a/tsconfig.json'] = {
          extends: 'preset/tsconfig.json',
          references: [{ path: './tsconfig.lib.json' }],
          files: ['first.ts', 'second.ts'],
        };
        tree['packages/a/first.ts'] = fn('first');
        tree['packages/a/second.ts'] = fn('second');
      } else if (fault.kind === 'typescript-realpath') {
        tree['packages/a/tsconfig.json'] = {
          extends: 'preset/tsconfig.json',
          references: [{ path: './tsconfig.lib.json' }],
          include: ['one.ts'],
          compilerOptions: { module: 'commonjs', moduleResolution: 'node10', preserveSymlinks: false },
        };
        tree['packages/a/one.ts'] = 'import { probe } from "realpath-probe";\nexport function one() { return probe(); }\n';
        tree['packages/a/node_modules/realpath-probe/package.json'] = {
          name: 'realpath-probe', version: '1.0.0', types: 'index.d.ts',
        };
        tree['packages/a/node_modules/realpath-probe/index.d.ts'] = 'export declare function probe(): number;\n';
      }
      const prepared = prepare({ id: fault.id, tree, table: { contractTable: 'table-valid.json' } });
      const preload = path.join(prepared.input, 'resource-fault.cjs');
      const log = path.join(prepared.input, 'resource-fault.jsonl');
      write(preload, resourceFaultPreloader());
      const target = fault.outside
        ? path.join(suite, 'node_modules/@types/zed/package.json')
        : fault.target ? path.join(prepared.root, fault.target) : '';
      const result = runDriver(prepared, {}, ['--require', preload], {
        TRELLIS_RAW_FAULT_KIND: fault.kind,
        TRELLIS_RAW_FAULT_TARGET: target,
        TRELLIS_RAW_FAULT_LOG: log,
      });
      assert.ok(fs.existsSync(log), `fault was not reached: ${result.stderr}`);
      const events = fs.readFileSync(log, 'utf8').trim().split('\n').map((line) => JSON.parse(line));
      let firstFault;
      if (fault.kind.endsWith('-files')) {
        const errors = events.filter((event) => event.event === 'ordinary-file' || event.event === 'fatal-file');
        assert.deepEqual(errors.map((event) => event.event), ['ordinary-file', 'fatal-file'],
          'ordinary error really precedes the fatal one');
        assert.ok(errors.every((event) => event.stack.includes('ProjectIndexer.js')),
          'both exceptions originate inside the upstream catch-and-continue loop');
        assert.equal((result.stderr.match(/unexpected error indexing project root/g) || []).length, 2,
          'upstream logs and swallows both file errors');
        firstFault = events.indexOf(errors[0]);
      } else if (fault.kind === 'typescript-realpath') {
        const paths = events.filter((event) => event.event === 'realpath-ENOMEM');
        assert.ok(paths.length > 0, 'ENOMEM reached the realpath callback selected by TypeScript');
        assert.ok(paths.every((event) => event.stack.includes('typescript.js')
          && event.stack.includes('getOriginalAndResolvedFileName')
          && event.stack.includes('createResolvedModuleWithFailedLookupLocationsHandlingSymlink')),
          'fault originates in actual module-resolution sys.realpath, not a direct fixture call');
        for (const event of paths) {
          const native = typeof fs.realpathSync.native === 'function'
            && (process.platform !== 'win32' || event.file.length < 260);
          assert.equal(event.variant, native ? 'native' : 'normal', 'upstream realpath branch selection');
        }
        const installed = events.findIndex((event) => event.event === 'realpath-preload-installed');
        const loaded = events.findIndex((event) => event.event === 'typescript-system-loaded');
        firstFault = events.indexOf(paths[0]);
        assert.ok(installed >= 0 && installed < loaded && loaded < firstFault,
          'fault callback was installed before TypeScript captured its filesystem reader');
        const swallowed = events.filter((event) => event.event === 'typescript-realpath-swallowed');
        assert.ok(swallowed.length > 0 && swallowed.every((event) => event.fallback === true),
          'upstream sys.realpath swallowed ENOMEM and returned the original path');
      } else {
        const reads = events.filter((event) => event.event === 'read-ENOMEM');
        assert.ok(reads.length > 0, 'ENOMEM was injected in the selected read');
        const swallowed = events.filter((event) => event.event === 'typescript-swallowed'
          || event.event === 'packages-swallowed');
        assert.ok(swallowed.length > 0, 'upstream reader returned its missing/anonymous fallback');
        if (fault.kind === 'typescript') {
          assert.ok(reads.every((event) => event.stack.includes('typescript.js')));
          assert.ok(swallowed.every((event) => event.event === 'typescript-swallowed' && event.missing === true));
        } else {
          assert.ok(reads.every((event) => event.stack.includes('Packages.js')));
          assert.ok(swallowed.every((event) => event.event === 'packages-swallowed'
            && event.symbol === 'scip-typescript npm . . '));
        }
        firstFault = events.indexOf(reads[0]);
      }
      if (fault.buffered || fault.kind === 'authored-files') {
        const file = fault.buffered ? 'packages/a/lib.ts' : 'root.ts';
        const indexed = events.findIndex((event) =>
          event.event === 'indexed-file' && event.file === file && event.occurrences > 0);
        assert.ok(indexed >= 0 && indexed < firstFault,
          'a prior file/project succeeded before the fatal failure');
      }
      assert.equal(events.find((event) => event.event === 'read-observers-restored')?.restored, true,
        'phase-scoped filesystem observers are restored on fatal exit');
      console.log(`fault-evidence ${fault.id}: ${events.map((event) => event.event).join(', ')}`);
      assert.equal(result.status, 1, 'fatal resource failures exit 1');
      assert.equal(fs.existsSync(prepared.report), false, 'fatal resource failure has no usable report');
      assert.deepEqual(readIndex(prepared.output).documents.map((document) => document.relative_path),
        ['root.ts'], 'authored output is kept, but no failed package document is committed');
    });
  }
  if (failed === failures) assert.deepEqual(completed.slice(start), ids, 'all resource-fault cases executed');
}

function resourceFaultPreloader() {
  return String.raw`
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');
const kind = process.env.TRELLIS_RAW_FAULT_KIND;
const log = process.env.TRELLIS_RAW_FAULT_LOG;
const target = process.env.TRELLIS_RAW_FAULT_TARGET;
const targets = target ? new Set([path.resolve(target), fs.realpathSync(target)]) : new Set();
const root = process.cwd();
Error.stackTraceLimit = 40;
const record = (event, fields = {}) => fs.appendFileSync(log, JSON.stringify({ event, ...fields }) + '\n');
const matches = (file) => typeof file === 'string' && targets.has(path.resolve(file));
let pendingTypescript = false;
let pendingPackages = false;
let pendingRealpath = false;
if (kind === 'typescript-realpath') {
  const original = fs.realpathSync;
  const inject = (read, variant) => function (file, ...args) {
    if (matches(file)) {
      const stack = new Error().stack;
      if (stack.includes('typescript.js') && stack.includes('getOriginalAndResolvedFileName')) {
        pendingRealpath = true;
        record('realpath-ENOMEM', { file, variant, stack });
        throw Object.assign(new Error('injected ENOMEM realpath'), { code: 'ENOMEM' });
      }
    }
    return read.call(this, file, ...args);
  };
  const injected = inject(original, 'normal');
  if (original.native) injected.native = inject(original.native, 'native');
  fs.realpathSync = injected;
  record('realpath-preload-installed');
}
const readFileSync = fs.readFileSync;
fs.readFileSync = function (file, ...args) {
  if (matches(file)) {
    const stack = new Error().stack;
    const inPackages = stack.includes('Packages.js');
    const selected = kind === 'typescript' ? stack.includes('typescript.js')
      : kind === 'package-manifest' ? inPackages && stack.includes('FileIndexer.js')
      : kind === 'captured-identity' ? inPackages && stack.includes('capturedIdentities')
      : kind === 'outside-identity' ? inPackages && stack.includes('checkPackageIdentities')
      : false;
    if (selected) {
      pendingTypescript = kind === 'typescript';
      pendingPackages = kind !== 'typescript';
      record('read-ENOMEM', { stack });
      throw Object.assign(new Error('injected ENOMEM read'), { code: 'ENOMEM' });
    }
  }
  return readFileSync.call(this, file, ...args);
};
const load = Module._load;
const systems = new WeakSet();
const packages = new WeakSet();
const indexers = new WeakSet();
Module._load = function (request, ...args) {
  const loaded = load.call(this, request, ...args);
  if (request === 'typescript' && loaded.sys && !systems.has(loaded.sys)) {
    systems.add(loaded.sys);
    if (kind === 'typescript-realpath') {
      record('typescript-system-loaded');
      const realpath = loaded.sys.realpath;
      loaded.sys.realpath = function (file, ...args) {
        const result = realpath.call(this, file, ...args);
        if (matches(file) && pendingRealpath) {
          pendingRealpath = false;
          record('typescript-realpath-swallowed', { fallback: result === file });
        }
        return result;
      };
    }
    const read = loaded.sys.readFile;
    loaded.sys.readFile = function (file, ...args) {
      const result = read.call(this, file, ...args);
      if (matches(file) && pendingTypescript) {
        pendingTypescript = false;
        record('typescript-swallowed', { missing: result === undefined });
      }
      return result;
    };
  }
  if (/Packages$/.test(request) && loaded.Packages && !packages.has(loaded.Packages)) {
    packages.add(loaded.Packages);
    const symbol = loaded.Packages.prototype.symbol;
    loaded.Packages.prototype.symbol = function (file, ...args) {
      const result = symbol.call(this, file, ...args);
      if (matches(path.join(file, 'package.json')) && pendingPackages) {
        pendingPackages = false;
        record('packages-swallowed', { symbol: result.value });
      }
      return result;
    };
  }
  if (/FileIndexer$/.test(request) && loaded.FileIndexer && !indexers.has(loaded.FileIndexer)) {
    indexers.add(loaded.FileIndexer);
    const index = loaded.FileIndexer.prototype.index;
    loaded.FileIndexer.prototype.index = function (...args) {
      const file = path.relative(root, this.input.path);
      const prefix = kind === 'authored-files' ? '' : kind === 'package-files' ? 'packages/a/' : null;
      if (prefix !== null && file === prefix + 'first.ts') {
        record('ordinary-file', { file, stack: new Error().stack });
        throw new Error('injected ordinary file failure');
      }
      if (prefix !== null && file === prefix + 'second.ts') {
        record('fatal-file', { file, stack: new Error().stack });
        throw Object.assign(new Error('injected ENOMEM file failure'), { code: 'ENOMEM' });
      }
      const result = index.apply(this, args);
      record('indexed-file', { file, occurrences: this.document.occurrences.length });
      return result;
    };
  }
  return loaded;
};
const reads = ['readFileSync', 'statSync', 'lstatSync', 'readdirSync', 'existsSync', 'realpathSync'];
const observers = new Map(reads.map((name) => [name, fs[name]]));
const nativeRealpath = fs.realpathSync.native;
process.once('exit', () => {
  record('read-observers-restored', {
    restored: [...observers].every(([name, original]) => fs[name] === original)
      && fs.realpathSync.native === nativeRealpath,
  });
});
`;
}
