'use strict';
// Raw producer evidence only. Capture admission, clean product retries and imported
// Trellis targets are deliberately tested by their owning integration suites.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { createRequire } = require('node:module');
const { spawnSync } = require('node:child_process');

const [, , selection, launcher, driver, fixtures, scratch, resultFile] = process.argv;
const load = createRequire(fs.realpathSync(launcher));
const producer = load('../package.json').version;
const ts = load('typescript');
assert.equal(producer, '0.4.0', 'installed producer pin');
assert.equal(ts.version, '5.9.3', 'producer-resolved TypeScript pin');
const { scip } = load('./scip');
const byteOrder = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const hash = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');
const co = { module: 'commonjs', target: 'es2022', moduleResolution: 'node10', allowJs: true };
const who = (value) => `export function who() { return ${value}; }\n`;
const use = (from = '@acme/b') => `import { who } from "${from}";\nexport function call() { return who(); }\n`;
const guardUse = (from) => `import { who } from "${from}";\nexport function witness() { return who(); }\n`;
const box = 'export const box = { who() { return 1; } };\n';
const dom = path.join(path.dirname(load.resolve('typescript')), 'lib.dom.d.ts');
const suite = fs.mkdtempSync(path.join(scratch, 'workspace-links-'));
const results = [];

function write(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, typeof value === 'string' || Buffer.isBuffer(value) ? value : JSON.stringify(value));
}

function expand(value, spec) {
  if (value === '$CO') return { ...co };
  if (value === '$WHO') return 'export function who(): string { return "sub"; }\n';
  if (value === '$IMPORT') return guardUse(spec);
  if (value === '$BOX') return box;
  if (Array.isArray(value)) return value.map((item) => expand(item, spec));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, expand(item, spec)]));
  }
  return value;
}

function links(declared, single, rootDeclared, mentions) {
  return {
    typescript: '5.9.3', declared, single, rootDeclared, rootFallbackDenied: {}, mentions,
    boundaries: [], ignore: [], symlinks: [], notCaptured: [],
  };
}

function guardRecipe(row) {
  const spec = row.imports ? '#target' : row.spec || '@acme/foo';
  const compilerOptions = { ...co, ...(row.bundler ? { module: 'esnext', moduleResolution: 'bundler' } : {}),
    ...row.compilerOptions };
  const tree = {
    'package.json': { name: 'root', private: true, workspaces: ['app', 'packages/*'] },
    'app/package.json': { name: 'app', dependencies: { '@acme/foo': 'workspace:^' } },
    'packages/foo/package.json': { name: '@acme/foo', version: '1.0.0', ...row.manifest },
    'tsconfig.json': { compilerOptions },
    'app/use.ts': guardUse(spec),
    'packages/foo/src/index.ts': 'export function who(): string { return "src"; }\n',
  };
  let members = row.members || ['app', 'packages/foo'];
  let table = links({ app: { '@acme/foo': 'packages/foo' } },
    { '@acme/foo': 'packages/foo' }, { '@acme/foo': 'packages/foo' }, { app: ['@acme/foo'] });
  if (row.javascript) {
    tree['packages/foo/src/index.ts'] = null;
    tree['packages/foo/src/index.js'] = 'export function who() { return "js"; }\n';
  }
  if (row.imports) {
    compilerOptions.module = 'nodenext';
    compilerOptions.moduleResolution = 'nodenext';
    tree['packages/foo/package.json'].exports = { '.': './src/index.ts' };
    tree['app/package.json'] = {
      name: 'app', type: 'module', dependencies: { '@acme/foo': 'workspace:^', 'other-npm-pkg': '^1.0.0' },
      imports: { '#target': row.imports },
    };
    tree['packages/bar/package.json'] = { name: '@acme/bar', version: '1.0.0', exports: { '.': './src/index.ts' } };
    tree['packages/bar/src/index.ts'] = 'export function who(): string { return "bar"; }\n';
    members = ['app', 'packages/bar', 'packages/foo'];
    table.single['@acme/bar'] = 'packages/bar';
  }
  Object.assign(tree, expand(row.files || {}, spec));
  table = { ...table, ...row.links };
  return { tree, members, candidates: [], links: table };
}

function lockEntry(name, folder, dependencies) {
  return `"${name}@workspace:${folder}":\n  version: 0.0.0-use.local\n  resolution: "${name}@workspace:${folder}"\n`
    + (dependencies ? `  dependencies:\n${dependencies.map((name) => `    "${name}": "workspace:^"\n`).join('')}` : '')
    + '  languageName: unknown\n  linkType: soft\n';
}

function combinedRecipe(row) {
  const tree = {
    'package.json': { name: 'root', private: true, workspaces: ['a', 'b'],
      ...(row.root ? { dependencies: { '@acme/b': 'workspace:^' } } : {}) },
    'yarn.lock': '__metadata:\n  version: 8\n\n'
      + [lockEntry('@acme/b', 'b').replace('"@acme/b@workspace:b":', '"@acme/b@workspace:^, @acme/b@workspace:b":'),
        lockEntry('@acme/a', 'a', ['@acme/b']), lockEntry('root', '.', row.root && ['@acme/b'])].join('\n'),
    '.yarnrc.yml': 'nodeLinker: node-modules\n',
    'tsconfig.json': { compilerOptions: co, files: ['root.ts'] },
    'root.ts': row.root ? use() : 'export const r = 1;\n',
    'a/package.json': { name: '@acme/a', version: '1.0.0', dependencies: { '@acme/b': 'workspace:^' } },
    'a/tsconfig.json': { compilerOptions: co, include: ['src'] },
    'a/src/use.ts': use(),
    'b/package.json': { name: '@acme/b', version: '1.0.0', main: 'src/index.ts' },
    'b/tsconfig.json': { compilerOptions: co, include: ['src'] },
    'b/src/index.ts': who(1),
  };
  if (row.template === 'inner') {
    Object.assign(tree, {
      'b/src/index.ts': 'export { who } from "../inner";\n',
      'b/inner/package.json': { name: 'shared', version: '1.0.0' },
      'b/inner/index.ts': who(5),
      'b/tsconfig.json': { compilerOptions: co, include: ['src', 'inner'] },
      'twin/package.json': { name: 'shared', version: '1.0.0' },
      'twin/index.ts': who(6),
    });
  }
  if (row.objectMethod) {
    const literal = (name, value) => `export const ${name} = { Box: class Box { open() { return ${value}; } } };\n`;
    Object.assign(tree, {
      'root.ts': 'import { X } from "@acme/b";\nexport function call() { return new X.Box().open(); }\n',
      'b/src/index.ts': 'export { X } from "../inner";\n',
      'b/inner/index.ts': literal('X', 1),
      'twin/index.ts': (row.twinCall ? 'import { X } from "@acme/b";\n' : '') + literal('Y', 2)
        + (row.twinCall ? 'export function call() { return new X.Box().open(); }\n' : ''),
    });
  }
  if (row.template === 'dom' || row.template === 'later') {
    const quiet = { ...co, noLib: true };
    Object.assign(tree, {
      'tsconfig.json': { compilerOptions: quiet, files: ['root.ts'] },
      'a/tsconfig.json': { compilerOptions: quiet, include: ['src'] },
      'b/tsconfig.json': { compilerOptions: quiet, include: ['src'] },
      'b/src/index.ts': `/// <reference path="${dom}" />\n${who(1)}`,
    });
    if (row.template === 'later') {
      Object.assign(tree, {
        'package.json': { name: 'root', private: true, workspaces: ['a', 'b', 'c'] },
        'c/package.json': { name: 'typescript', version: '5.9.3' },
        'c/tsconfig.json': { compilerOptions: quiet, include: ['src'] },
        'c/src/x.ts': who(7),
      });
      tree['yarn.lock'] += `\n${lockEntry('typescript', 'c')}`;
    }
  }
  if (row.duplicate) {
    tree['b/test/fix/package.json'] = { name: '@acme/b', version: '1.0.0' };
    tree['b/test/fix/src/index.ts'] = who(2);
  }
  if (row.many) {
    tree['a/tsconfig.json'] = {
      compilerOptions: { ...co, baseUrl: '..', paths: { '@acme/b': ['./gen/x', './made/x'] } }, include: ['src'],
    };
  }
  const overlay = expand(row.overlay || {});
  if (row.presetPaths) {
    tree['a/tsconfig.json'] = { extends: row.forward ? './tsconfig.base.json' : 'preset/tsconfig.json', include: ['src'] };
    if (row.forward) tree['a/tsconfig.base.json'] = { extends: 'preset/tsconfig.json' };
    overlay['a/node_modules/preset/tsconfig.json'] = {
      compilerOptions: { ...co, paths: row.presetPaths === 'modules'
        ? { '@acme/b': ['../@acme/b/src/other.ts'] } : { '~/*': ['../../src/*'] } },
    };
  }
  if (row.emissionStop) tree['b/inner/index.ts'] = `export const sum = ${Array(6000).fill('1').join(' + ')};\n${who(5)}`;
  Object.assign(tree, expand(row.files || {}));
  if (row.id === 'B25' || row.id === 'B26') tree['yarn.lock'] = tree['yarn.lock'].replaceAll('@acme/a', 'typescript');
  const enabled = !row.duplicate || row.force;
  const target = enabled ? { '@acme/b': 'b' } : {};
  return {
    tree, overlay, limit: row.limit, members: row.members || ['a', 'b'], candidates: row.candidates || ['a', 'b'],
    links: row.off ? null : links(enabled ? { ...(row.root ? { '': target } : {}), a: target } : {},
      target, row.root ? target : {}, { ...(row.root ? { '': ['@acme/b'] } : {}), a: ['@acme/b'] }),
  };
}

function prepare(label, recipe) {
  const input = path.join(suite, label);
  const root = path.join(input, 'checkout');
  const overlay = Object.entries(recipe.overlay || {}).map(([to, value], index) => {
    const bytes = typeof value === 'string' ? value : JSON.stringify(value);
    write(path.join(input, `overlay-${index}`), bytes);
    return { from: `overlay-${index}`, to, sha256: hash(bytes) };
  });
  return {
    input, root, recipe,
    table: {
      version: 2, producer: '0.4.0', members: [...recipe.members].sort(byteOrder),
      candidates: [...recipe.candidates].sort(byteOrder),
      configs: (recipe.configs || recipe.candidates.map((member) => `${member}/tsconfig.json`)).sort(byteOrder),
      replaces: [], overlay, configsLeft: 256, links: recipe.links,
    },
  };
}

function run(prepared, label = 'linked', changes = {}, preload, tableBytes) {
  const { input, root, recipe } = prepared;
  fs.rmSync(root, { recursive: true, force: true });
  fs.mkdirSync(root, { recursive: true });
  for (const [file, value] of Object.entries(recipe.tree)) {
    if (value !== null && value !== undefined) write(path.join(root, file), value);
  }
  for (const [file, target] of Object.entries(recipe.symlinks || {})) {
    fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
    fs.symlinkSync(target, path.join(root, file));
  }
  const output = path.join(input, `${label}.scip`);
  const report = path.join(input, `${label}.report`);
  const table = path.join(input, `${label}.table`);
  write(table, tableBytes ?? { ...prepared.table, ...changes });
  const preloads = [];
  if (preload || recipe.limit) {
    const file = path.join(input, `${label}.preload.cjs`);
    write(file, (recipe.limit
      ? `globalThis[Symbol.for('trellis.test.workspaceLinks')] = { maxReliedOn: ${recipe.limit} };\n` : '')
      + (preload || ''));
    preloads.push('--require', file);
  }
  const child = spawnSync(process.execPath, [...preloads, driver, launcher, table, report,
    'index', '--output', output, '--no-progress-bar'], {
    cwd: root, env: process.env, encoding: 'utf8', timeout: 120000, maxBuffer: 4 * 1024 * 1024,
  });
  assert.ifError(child.error);
  const bytes = fs.existsSync(output) ? fs.readFileSync(output) : null;
  const reportBytes = fs.existsSync(report) ? fs.readFileSync(report) : null;
  return {
    child, output, reportFile: report, bytes, reportBytes,
    report: reportBytes && JSON.parse(reportBytes),
    index: bytes && scip.Index.deserializeBinary(bytes),
  };
}

function success(result) {
  assert.equal(result.child.status, 0, result.child.stderr + result.child.stdout);
  assert.ok(result.report, 'complete report');
}

function protocol(result) {
  success(result);
  const report = result.report;
  assert.deepEqual(Object.keys(report).sort(), ['authored', 'configs', 'links', 'nothingToAdd',
    'ran', 'skipped', 'tried', 'version']);
  assert.equal(report.version, 2);
  assert.ok(['documents', 'empty', 'invalid'].includes(report.authored));
  const link = report.links;
  assert.deepEqual(Object.keys(link).sort(), ['bound', 'projectsWithout', 'refused', 'rejected', 'reliedOn', 'withoutLinks']);
  assert.ok(Number.isSafeInteger(link.bound) && link.bound >= 0);
  assert.ok(Number.isSafeInteger(link.projectsWithout) && link.projectsWithout >= 0);
  assert.ok([null, 'identity', 'limit'].includes(link.rejected));
  const ordered = (a, b) => byteOrder(a[0], b[0]) || byteOrder(a[1], b[1]);
  assert.deepEqual(link.reliedOn, [...link.reliedOn].sort(ordered), 'typed pairs sorted');
  assert.equal(new Set(link.reliedOn.map((pair) => JSON.stringify(pair))).size, link.reliedOn.length, 'unique typed pairs');
  for (const [file, kind] of link.reliedOn) {
    assert.ok(!path.isAbsolute(file) && !file.split('/').includes('node_modules'), `checkout proof path ${file}`);
    assert.ok(kind === 'file' || kind === 'folder');
  }
  const reasons = ['preserveSymlinks', 'baseUrl', 'paths', 'importText', 'imports', 'boundary', 'notSingle',
    'undeclared', 'outsideMember', 'notThroughMember', 'uncaptured', 'symlink', 'ignored', 'otherPackageMiss'];
  assert.deepEqual(link.refused, [...link.refused].sort((a, b) => ordered(a, b) || byteOrder(a[2], b[2])));
  for (const [reason, text, folder, count] of link.refused) {
    assert.ok(reasons.includes(reason), reason);
    assert.equal(typeof text, 'string');
    assert.equal(typeof folder, 'string');
    assert.ok(Number.isSafeInteger(count) && count > 0);
  }
  assert.deepEqual(link.withoutLinks, [...new Set(link.withoutLinks)].sort(byteOrder));
  if (link.rejected === 'limit') assert.deepEqual(link.reliedOn, []);
}

function definitions(index) {
  const into = new Map();
  for (const document of index?.documents || []) {
    for (const occurrence of document.occurrences) {
      if (occurrence.symbol_roles & 1) {
        const previous = into.get(occurrence.symbol);
        into.set(occurrence.symbol, previous ? 'two' : document.relative_path);
      }
    }
  }
  return into;
}

function guard(row) {
  const prepared = prepare(row.id, guardRecipe(row));
  const result = run(prepared);
  protocol(result);
  const defs = definitions(result.index);
  const document = result.index.documents.find((document) => /use\.ts$/.test(document.relative_path));
  assert.ok(document, 'importing document emitted');
  const occurrences = document.occurrences.filter((occurrence) =>
    /\bwho\(\)?\.?$|who\(\)\.$/.test(occurrence.symbol) && !occurrence.symbol.startsWith('local'));
  const got = occurrences.length ? defs.get(occurrences[0].symbol) ?? 'no definition' : null;
  assert.equal(got, row.want, `${row.id}: ${row.name}`);
  for (const pair of row.reliedOn || []) {
    assert.ok(result.report.links.reliedOn.some((actual) => JSON.stringify(pair) === JSON.stringify(actual)),
      `${row.id}: relied on ${JSON.stringify(pair)}`);
  }
  if (row.reason) assert.ok(result.report.links.refused.some(([reason]) => reason === row.reason),
    `${row.id}: expected refusal ${row.reason}: ${JSON.stringify(result.report.links)}`);
  if (row.projectsWithout !== undefined) assert.equal(result.report.links.projectsWithout, row.projectsWithout);
  return { prepared, result };
}

function calls(index, tree) {
  const defs = definitions(index);
  const into = {};
  for (const document of index?.documents || []) {
    if (!/import \{ who/.test(tree[document.relative_path] || '')) continue;
    for (const occurrence of document.occurrences) {
      if (occurrence.range[0] === 1 && occurrence.range[1] === 32) {
        into[document.relative_path] = occurrence.symbol.startsWith('local ') ? null : defs.get(occurrence.symbol) || 'undef';
      }
    }
  }
  return into;
}

function combined(row) {
  const prepared = prepare(row.id, combinedRecipe(row));
  const linked = run(prepared);
  protocol(linked);
  assert.equal(linked.report.links.rejected, row.want.rejected || null, `${row.id}: rejection`);
  assert.equal(linked.report.links.withoutLinks.join(), row.want.again || '', `${row.id}: package retries`);
  let kept = linked;
  if (row.want.rejected) {
    if (row.want.rejected === 'identity') {
      assert.equal(linked.report.tried, 0, 'L5b stops before packages');
      assert.equal(linked.report.configs, 0);
      for (const entry of prepared.table.overlay) {
        assert.ok(!fs.existsSync(path.join(prepared.root, entry.to)), 'L5b precedes the overlay');
      }
    }
    if (row.emissionStop) {
      const real = linked.index.documents.find((document) => document.relative_path === 'b/inner/index.ts');
      assert.ok(real, 'real file has a document');
      const twin = linked.index.documents.find((document) => document.relative_path === 'twin/index.ts');
      const name = twin.occurrences.find((occurrence) => occurrence.symbol_roles & 1 && /who\(\)\.$/.test(occurrence.symbol)).symbol;
      assert.ok(!real.occurrences.some((occurrence) => occurrence.symbol === name && occurrence.symbol_roles & 1),
        'exact real definition absent before import limits');
    }
    // This is a raw no-link control, not evidence of the product-run repeat.
    kept = run(prepared, 'control', { links: null });
    protocol(kept);
    const again = run(prepared, 'control-again', { links: null });
    protocol(again);
    assert.deepEqual(kept.bytes, again.bytes, 'clean no-links SCIP bytes');
    assert.deepEqual(kept.reportBytes, again.reportBytes, 'clean no-links report bytes');
  } else if (row.sameOff) {
    const control = run(prepared, 'control', { links: null });
    protocol(control);
    assert.deepEqual(linked.bytes, control.bytes, 'unused active-table SCIP bytes');
    assert.deepEqual(linked.reportBytes, control.reportBytes, 'unused same-version report bytes');
  } else if (!row.off) {
    const authored = run(prepared, 'authored', { candidates: [], configs: [], overlay: [] });
    protocol(authored);
    assert.deepEqual(linked.bytes.subarray(0, authored.bytes.length), authored.bytes, 'unchanged linked authored prefix');
  }
  assert.deepEqual(calls(kept.index, prepared.recipe.tree), row.want.calls, `${row.id}: raw calls`);
  assert.deepEqual(kept.index.documents.map((document) => document.relative_path).sort(),
    [...row.want.docs].sort(), `${row.id}: documents`);
  assert.equal(kept.report.ran.map(([member]) => member).join(), row.want.ran, `${row.id}: package order`);
  assert.equal(kept.report.skipped.map(([member, reason]) => `${member}:${reason}`).join(),
    row.want.skipped || '', `${row.id}: skips`);
  if (row.id === 'B25') {
    assert.equal(linked.report.links.bound, 0, 'discarded bound count');
    assert.deepEqual(linked.report.links.reliedOn, [], 'discarded paths');
    assert.deepEqual(linked.report.links.refused, [], 'discarded refusals');
    const control = run(prepared, 'retry-control', { links: null });
    protocol(control);
    assert.deepEqual(linked.bytes, control.bytes, 'package retry matches no-link documents');
    const report = structuredClone(linked.report);
    report.links.withoutLinks = [];
    assert.deepEqual(report, control.report, 'only the retry marker survives');
  }
  if (row.id === 'B31' || row.id === 'B32') {
    assert.equal(linked.report.links.projectsWithout, 1);
    assert.ok(linked.report.links.refused.some(([reason]) => reason === 'paths'));
  }
  return { prepared, result: linked };
}

const guardRows = JSON.parse(fs.readFileSync(path.join(fixtures, 'guard-cases.json'), 'utf8'));
const combinedRows = JSON.parse(fs.readFileSync(path.join(fixtures, 'combined-cases.json'), 'utf8'));
assert.deepEqual(guardRows.map(({ id }) => id), Array.from({ length: 51 }, (_, index) => `G${String(index + 1).padStart(2, '0')}`));
assert.deepEqual(combinedRows.map(({ id }) => id), Array.from({ length: 35 }, (_, index) => `B${String(index + 1).padStart(2, '0')}`));

function check(id, action) {
  try {
    action();
    results.push(id);
    console.log(`ok ${id}`);
  } catch (error) {
    console.error(`FAIL ${id}: ${error.stack}`);
    throw error;
  }
}

function rows(ids) {
  for (const id of ids) {
    const row = [...guardRows, ...combinedRows].find((row) => row.id === id);
    assert.ok(row, `known case ${id}`);
    check(`${row.id} ${row.name}`, () => (id.startsWith('G') ? guard : combined)(row));
  }
}

function basic(label, changes = {}) {
  return prepare(label, { ...combinedRecipe(combinedRows[0]), ...changes });
}

function badTables() {
  const prepared = basic('bad-table');
  const malformed = [
    { ...prepared.table, extra: true },
    { ...prepared.table, version: 3 },
    { ...prepared.table, links: undefined },
    { ...prepared.table, links: { ...prepared.table.links, typescript: '5.8.3' } },
    { ...prepared.table, links: { ...prepared.table.links, extra: [] } },
    { ...prepared.table, links: { ...prepared.table.links, declared: { '../a': { '@acme/b': 'b' } } } },
    { ...prepared.table, links: { ...prepared.table.links, single: { '@acme/b': 'missing' } } },
    { ...prepared.table, links: { ...prepared.table.links, mentions: { a: ['z', 'a'] } } },
    { ...prepared.table, links: { ...prepared.table.links, boundaries: ['a', 'a'] } },
    { ...prepared.table, links: { ...prepared.table.links, symlinks: ['a/../b'] } },
    { ...prepared.table, links: { ...prepared.table.links, notCaptured: ['a\\b'] } },
    { ...prepared.table, links: { ...prepared.table.links, ignore: [['', ['ok']], ['', []]] } },
    { ...prepared.table, links: { ...prepared.table.links, ignore: [['', [false]]] } },
    { ...prepared.table, links: { ...prepared.table.links, ignore: [['', Array(65537).fill('')]] } },
  ];
  for (const [index, table] of malformed.entries()) {
    check(`malformed-v2-${index + 1}`, () => {
      const result = run(prepared, `bad-${index}`, {}, null, JSON.stringify(table));
      assert.equal(result.child.status, 2, result.child.stderr);
      assert.equal(result.bytes, null, 'no producer output before admission');
      assert.equal(result.report, null, 'no complete report for malformed input');
      assert.ok(!fs.existsSync(path.join(prepared.root, 'a/node_modules')), 'no package overlay');
    });
  }
}

function counts() {
  const recipe = combinedRecipe(combinedRows[0]);
  recipe.candidates = [];
  recipe.tree['tsconfig.json'] = { compilerOptions: { module: 'nodenext', moduleResolution: 'nodenext' },
    files: ['a/src/one.mts', 'a/src/two.mts', 'a/src/three.cts', 'a/other/use.ts'] };
  recipe.tree['a/src/one.mts'] = use();
  recipe.tree['a/src/two.mts'] = use();
  recipe.tree['a/src/three.cts'] = use();
  recipe.tree['a/other/use.ts'] = use();
  const prepared = prepare('counts', recipe);
  const result = run(prepared);
  protocol(result);
  assert.equal(result.report.links.bound, 3, 'one per project/folder/text/resolution mode, not per file or call');
  assert.equal(result.report.tried, 0, 'active links work with zero package candidates');
  assert.ok(result.report.links.reliedOn.length > 0, 'complete typed proof retained');
  const refused = run(prepare('refused-counts', {
    ...recipe, tree: { ...recipe.tree, 'tsconfig.json': { ...recipe.tree['tsconfig.json'],
      compilerOptions: { module: 'nodenext', moduleResolution: 'nodenext', preserveSymlinks: true } } },
  }));
  protocol(refused);
  assert.equal(refused.report.links.projectsWithout, 1);
  assert.deepEqual(refused.report.links.refused, [
    ['preserveSymlinks', '@acme/b', 'a/other', 1],
    ['preserveSymlinks', '@acme/b', 'a/src', 2],
  ]);
}

function nullAndV1() {
  const prepared = basic('v1-and-v2-null');
  const v2 = run(prepared, 'v2', { links: null });
  protocol(v2);
  const table = { ...prepared.table, version: 1 };
  delete table.links;
  const v1 = run(prepared, 'v1', {}, null, JSON.stringify(table));
  success(v1);
  assert.deepEqual(v2.bytes, v1.bytes, 'null v2 and v1 SCIP bytes');
  const report = { ...v2.report, version: 1 };
  delete report.links;
  assert.deepEqual(report, v1.report, 'unchanged v1 fields and accounting');
  assert.deepEqual(v2.report.links, {
    bound: 0, refused: [], projectsWithout: 0, reliedOn: [], withoutLinks: [], rejected: null,
  });
}

function fatalReads() {
  const prepared = basic('fatal');
  const result = run(prepared, 'fatal', {}, `
    const fs = require('node:fs');
    const read = fs.readFileSync;
    fs.readFileSync = function (file, ...args) {
      if (String(file).endsWith('/b/src/index.ts')) {
        throw Object.assign(new Error('injected source read failure'), { code: 'EIO' });
      }
      return read.call(this, file, ...args);
    };
  `);
  assert.equal(result.child.status, 1, result.child.stderr);
  assert.equal(result.report, null, 'fatal source read never returns a complete retry-authorizing report');
}

function versions() {
  for (const [module, version] of [['typescript', '5.8.3'], ['../package.json', '0.3.0']]) {
    const prepared = basic(`version-${version}`);
    const result = run(prepared, 'wrong-version', {}, `
      const { createRequire } = require('node:module');
      const load = createRequire(${JSON.stringify(launcher)});
      const id = load.resolve(${JSON.stringify(module)});
      const original = load(id);
      load.cache[id].exports = { ...original, version: ${JSON.stringify(version)} };
    `);
    assert.equal(result.child.status, 2, 'driver independently checks installed versions');
    assert.equal(result.report, null);
    assert.equal(result.bytes, null);
  }
}

function capBoundary() {
  const prepared = basic('entry-cap');
  const table = structuredClone(prepared.table);
  // declared pair + single name + mention = 3; ignore folder is one more.
  table.links.ignore = [['', Array(65536 - 4).fill('')]];
  protocol(run(prepared, 'exact-cap', {}, null, JSON.stringify(table)));
  table.links.ignore[0][1].push('');
  const refused = run(prepared, 'over-cap', {}, null, JSON.stringify(table));
  assert.equal(refused.child.status, 2);
  assert.equal(refused.report, null);
  const source = fs.readFileSync(driver, 'utf8');
  assert.match(source, /const MAX_LINK_ENTRIES = 65536;/);
  assert.match(source, /const MAX_RELIED_ON = 262144;/);
}

function refusedTable(result, diagnostic) {
  assert.equal(result.child.status, 2, result.child.stderr);
  assert.match(result.child.stderr, /^package table refused:/);
  assert.match(result.child.stderr, diagnostic);
  assert.equal(result.child.stdout, '', 'no indexing before admission');
  assert.equal(result.bytes, null, 'no SCIP for a refused table');
  assert.equal(result.report, null, 'no complete report for a refused table');
}

function rootFallbackAdmission() {
  const prepared = basic('root-fallback-admission');
  const table = structuredClone(prepared.table);
  table.links.rootDeclared = { '@acme/b': 'b', '@acme/B': 'b' };
  for (const [id, denied] of [
    ['empty-map', {}],
    ['empty-list', { a: [] }],
    ['sorted-lists', { a: ['@acme/B', '@acme/b'], b: ['@acme/b'] }],
  ]) {
    check(`root-fallback-${id}`, () => {
      protocol(run(prepared, id, { links: { ...table.links, rootFallbackDenied: denied } }));
    });
  }
  check('root-fallback-own-property-name', () => {
    protocol(run(prepared, 'own-property-name', { links: {
      ...table.links,
      rootDeclared: { ...table.links.rootDeclared, constructor: 'b' },
      rootFallbackDenied: { a: ['constructor'] },
    } }));
  });
  for (const [id, denied] of [
    ['missing-map', undefined],
    ['null-map', null],
    ['array-map', []],
    ['text-map', 'a'],
    ['number-map', 1],
    ['text-list', { a: '@acme/b' }],
    ['null-list', { a: null }],
    ['object-list', { a: {} }],
    ['nontext-name', { a: [1] }],
    ['unknown-importer', { other: ['@acme/b'] }],
    ['unknown-empty-importer', { other: [] }],
    ['root-importer', { '': ['@acme/b'] }],
    ['folder-not-member', { 'a/src': ['@acme/b'] }],
    ['invalid-importer-path', { 'a/../b': ['@acme/b'] }],
    ['unknown-name', { a: ['@acme/missing'] }],
    ['inherited-constructor', { a: ['constructor'] }],
    ['inherited-to-string', { a: ['toString'] }],
    ['inherited-proto', { a: ['__proto__'] }],
    ['unsorted-names', { a: ['@acme/b', '@acme/B'] }],
    ['duplicate-names', { a: ['@acme/b', '@acme/b'] }],
  ]) {
    check(`root-fallback-${id}`, () => {
      const result = run(prepared, id, { links: { ...table.links, rootFallbackDenied: denied } });
      refusedTable(result, /rootFallbackDenied|unexpected or missing fields/);
    });
  }
}

function rootFallbackRuntime() {
  const recipe = combinedRecipe({ ...combinedRows[0], root: true,
    members: ['a', 'b', 'c'], candidates: [] });
  const importers = ['root.ts', 'a/src/use.ts', 'a/src/deep/use.ts', 'c/src/use.ts', 'c/src/deep/use.ts'];
  recipe.tree['package.json'].workspaces = ['a', 'b', 'c'];
  recipe.tree['yarn.lock'] += `\n${lockEntry('@acme/c', 'c')}`;
  recipe.tree['tsconfig.json'] = { compilerOptions: co, files: [...importers, 'b/src/index.ts'] };
  recipe.tree['a/package.json'] = { name: '@acme/a', version: '1.0.0' };
  recipe.tree['c/package.json'] = { name: '@acme/c', version: '1.0.0' };
  for (const file of importers) recipe.tree[file] = use();
  recipe.links.declared = { '': { '@acme/b': 'b' } };
  recipe.links.mentions = { '': ['@acme/b'] };
  recipe.links.rootFallbackDenied = { a: ['@acme/b'] };
  const prepared = prepare('root-fallback-runtime', recipe);
  const covered = run(prepared, 'covered-and-uncovered');
  protocol(covered);
  const targets = Object.fromEntries(importers.map((file) => [file, 'b/src/index.ts']));
  const expected = { ...targets, 'a/src/use.ts': null, 'a/src/deep/use.ts': null };
  assert.deepEqual(calls(covered.index, recipe.tree), expected,
    'covered owner is denied at both depths; uncovered same-name importers still bind');
  assert.equal(covered.report.links.bound, 3);
  assert.deepEqual(covered.report.links.refused, [
    ['undeclared', '@acme/b', 'a/src', 1],
    ['undeclared', '@acme/b', 'a/src/deep', 1],
  ]);
  assert.equal(covered.report.links.rejected, null);
  assert.equal(covered.report.tried, 0);
  const documents = [...importers, 'b/src/index.ts'].sort(byteOrder);
  assert.deepEqual(covered.index.documents.map((document) => document.relative_path).sort(byteOrder), documents);

  const empty = run(prepared, 'empty-denials', { links: { ...recipe.links, rootFallbackDenied: {} } });
  protocol(empty);
  assert.deepEqual(calls(empty.index, recipe.tree), targets, 'empty denial map retains all fallback');
  assert.equal(empty.report.links.bound, 5);
  assert.deepEqual(empty.report.links.refused, []);

  const declared = run(prepared, 'declared-authorization', { links: {
    ...recipe.links,
    declared: { ...recipe.links.declared, a: { '@acme/b': 'b' } },
    mentions: { ...recipe.links.mentions, a: ['@acme/b'] },
  } });
  protocol(declared);
  assert.deepEqual(calls(declared.index, recipe.tree), targets, 'denial is consulted only for root fallback');
  assert.equal(declared.report.links.bound, 5);
  assert.deepEqual(declared.report.links.refused, []);
  assert.deepEqual(declared.bytes, empty.bytes, 'declared authorization preserves linked documents');

  const without = run(prepared, 'without-links', { links: null });
  protocol(without);
  assert.deepEqual(calls(without.index, recipe.tree),
    Object.fromEntries(importers.map((file) => [file, null])), 'ordinary unresolved control');
  for (const file of ['a/src/use.ts', 'a/src/deep/use.ts']) {
    const document = (result) => result.index.documents.find((document) => document.relative_path === file);
    assert.deepEqual(document(covered).serializeBinary(), document(without).serializeBinary(),
      `${file}: denied fallback preserves ordinary resolution`);
  }

  recipe.tree['fallback.ts'] = who(2);
  recipe.tree['tsconfig.json'] = {
    compilerOptions: { ...co, paths: { '@acme/b': ['./fallback.ts'] } },
    files: [...importers, 'b/src/index.ts', 'fallback.ts'],
  };
  const mapped = run(prepared, 'ordinary-captured-target');
  protocol(mapped);
  assert.deepEqual(calls(mapped.index, recipe.tree),
    Object.fromEntries(importers.map((file) => [file, 'fallback.ts'])),
    'denial does not block an ordinary captured target');
}

function rootFallbackCap() {
  const prepared = basic('root-fallback-cap');
  const table = structuredClone(prepared.table);
  table.links.rootDeclared = { '@acme/b': 'b', '@acme/c': 'b' };
  table.links.rootFallbackDenied = { a: ['@acme/b', '@acme/c'] };
  // Three original entries, two root names, one ignore folder and two denial pairs.
  table.links.ignore = [['', Array(65536 - 8).fill('')]];
  check('root-fallback-65536-with-two-denials', () => {
    protocol(run(prepared, 'exact-with-denials', {}, null, JSON.stringify(table)));
  });
  table.links.rootFallbackDenied.a.pop();
  check('root-fallback-65535-with-one-denial', () => {
    protocol(run(prepared, 'below-with-one-denial', {}, null, JSON.stringify(table)));
  });
  table.links.ignore[0][1].push('');
  check('root-fallback-65536-with-one-denial', () => {
    protocol(run(prepared, 'exact-with-one-denial', {}, null, JSON.stringify(table)));
  });
  table.links.rootFallbackDenied.a.push('@acme/c');
  check('root-fallback-65537-second-denial-tips-over', () => {
    refusedTable(run(prepared, 'over-with-two-denials', {}, null, JSON.stringify(table)),
      /links exceed 65536 entries/);
  });
}

function boundaries() {
  for (const field of ['dependencies', 'devDependencies', 'optionalDependencies', 'peerDependencies', 'workspaces']) {
    const row = { ...guardRows[38], id: `boundary-${field}`,
      files: { ...guardRows[38].files, 'app/in/package.json': { [field]: {} } } };
    guard(row);
  }
  guard({ ...guardRows[38], id: 'unreadable-boundary',
    files: { ...guardRows[38].files, 'app/in/package.json': '{' } });
  for (const marker of ['yarn.lock', '.yarnrc.yml']) {
    guard({ ...guardRows[39], id: `boundary-${marker}`,
      files: { ...guardRows[39].files, [`app/in/${marker}`]: '' } });
  }
  for (const target of ['../manifest.json', '../missing.json']) {
    const recipe = guardRecipe(guardRows[38]);
    delete recipe.tree['app/in/package.json'];
    recipe.tree['app/manifest.json'] = { name: 'nested' };
    recipe.symlinks = { 'app/in/package.json': target };
    const result = run(prepare(`symlink-boundary-${path.basename(target)}`, recipe));
    protocol(result);
    assert.equal(result.report.links.bound, 0);
    assert.ok(result.report.links.refused.some(([reason]) => reason === 'boundary'));
  }
  guard(guardRows[37]);
}

function discardedOverflow() {
  const recipe = combinedRecipe(combinedRows[24]);
  const project = recipe.tree['a/tsconfig.json'];
  project.compilerOptions = { ...project.compilerOptions,
    baseUrl: '..', paths: { '@acme/b': ['./gen/x', './made/x'] } };
  recipe.limit = 1;
  const result = run(prepare('discarded-overflow', recipe));
  protocol(result);
  assert.equal(result.report.links.rejected, null, 'discarded attempt overflow cannot reject the run');
  assert.deepEqual(result.report.links.withoutLinks, ['a']);
  assert.equal(result.report.links.bound, 0);
  assert.deepEqual(result.report.links.reliedOn, []);
  assert.deepEqual(result.report.links.refused, []);
  assert.equal(result.report.ran.map(([member]) => member).join(), 'a,b');
}

function nonmemberConfig() {
  const recipe = combinedRecipe(combinedRows[0]);
  recipe.tree['tsconfig.json'] = { compilerOptions: co, files: ['root.ts'], references: [{ path: './loose' }] };
  recipe.tree['loose/tsconfig.json'] = { compilerOptions: co, files: ['index.ts'] };
  recipe.tree['loose/index.ts'] = who(3);
  const prepared = prepare('nonmember-config', recipe);
  assert.ok(!prepared.table.configs.includes('loose/tsconfig.json'));
  const result = run(prepared);
  protocol(result);
  assert.ok(result.index.documents.some((document) => document.relative_path === 'loose/index.ts'));
  assert.equal(result.report.links.bound, 1);
}

function projectRules() {
  for (const [id, compilerOptions, spec, reason] of [
    ['base-url', { baseUrl: './node_modules' }, '@acme/foo', 'baseUrl'],
    ['parent-text', {}, '@acme/foo/../foo', 'importText'],
    ['modules-text', {}, '@acme/foo/node_modules/x', 'importText'],
  ]) {
    guard({ ...guardRows[0], id, compilerOptions, spec, want: null, reason });
  }
}

function foreignMisses() {
  for (const present of [false, true]) {
    const row = { ...guardRows[0], id: `foreign-miss-${present}`,
      manifest: { main: 'node_modules/other/index.js' }, files: {
        'packages/foo/index.ts': '$WHO',
        ...(present ? { 'packages/foo/node_modules/preset/tsconfig.json': '{}' } : {}),
      }, want: null, reason: 'otherPackageMiss' };
    guard(row);
  }
}

function ambient() {
  const recipe = combinedRecipe(combinedRows[0]);
  recipe.tree['b/src/index.ts'] = 'declare global { function workspaceAmbient(): string; }\nexport {};\n';
  recipe.tree['a/src/use.ts'] = 'import "@acme/b";\nexport const answer = workspaceAmbient();\n';
  const prepared = prepare('ambient', recipe);
  const result = run(prepared);
  protocol(result);
  const doc = result.index.documents.find((document) => document.relative_path === 'a/src/use.ts');
  assert.ok(doc.occurrences.some((occurrence) => /workspaceAmbient\(\)\.$/.test(occurrence.symbol)
    && !occurrence.symbol.startsWith('local ')), 'linked ambient declaration affects importing program');
}

function v1Inventory() {
  const file = path.join(suite, 'v1-result.json');
  const result = spawnSync(process.execPath, [path.join(__dirname, 'package_projects_raw.cjs'), 'ported',
    launcher, driver, path.resolve(fixtures, '../../../scip-typescript-packages/contract'), scratch, file],
  { env: process.env, encoding: 'utf8', timeout: 240000, maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(result.error);
  process.stdout.write(result.stdout);
  assert.equal(result.status, 0, result.stderr);
  const value = JSON.parse(fs.readFileSync(file));
  assert.equal(value.executed, 85);
  assert.equal(value.failed, 0);
  assert.equal(value.skipped, 0);
  assert.deepEqual(value.ids, Array.from({ length: 85 }, (_, index) => String(index + 1).padStart(2, '0')));
}

const named = {
  strict_pinned_producer: () => { rows(['G01', 'B01']); rootFallbackRuntime(); },
  v1_raw_inventory_remains_85: v1Inventory,
  v2_bad_table_fails_before_output: badTables,
  v2_report_protocol_and_retained_counts: () => { nullAndV1(); counts(); },
  v2_complete_identity_and_limit_reports: () => { rows(['B09', 'B29']); capBoundary(); },
  resolution_mode_counting: () => { counts(); rows(['G08', 'B35']); },
  fatal_or_bad_table_never_retries: fatalReads,
  driver_version_guard_refuses_links: versions,
  authored_shared_name_identity_matrix: () => rows(['B09', 'B10', 'B12', 'B14', 'B16', 'B17', 'B18', 'B19', 'B20', 'B21', 'B22', 'B23', 'B24']),
  package_identity_retry_discards_attempt: () => rows(['B08', 'B11', 'B13', 'B25', 'B26', 'B27', 'B28']),
  nested_boundaries_block_links: boundaries,
  nonmember_tsconfig_does_not_invalidate_table: nonmemberConfig,
  effective_project_options_and_import_text: projectRules,
  other_name_node_modules_miss_refuses_link: foreignMisses,
  linked_member_ambient_declaration_applies: ambient,
  discarded_link_attempt_overflow_does_not_reject_run: discardedOverflow,
  root_fallback_denied_admission: rootFallbackAdmission,
  scoped_root_fallback_covered_and_uncovered: rootFallbackRuntime,
  root_fallback_denial_entry_cap: rootFallbackCap,
};
if (selection === 'ported_guard_cases') rows(guardRows.map(({ id }) => id));
else if (selection === 'ported_combined_cases') rows(combinedRows.map(({ id }) => id));
else if (/^[GB]\d\d$/.test(selection)) rows([selection]);
else {
  assert.ok(Object.hasOwn(named, selection), `known selection ${selection}`);
  check(selection, named[selection]);
}
write(resultFile, {
  producer, typescript: ts.version, executed: results.length, failed: 0, skipped: 0,
  ids: results.map((name) => name.split(' ')[0]),
});
