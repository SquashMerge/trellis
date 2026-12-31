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
  const child = spawnSync(process.execPath, [...preloads, recipe.driver || driver, launcher, table, report,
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
  assert.deepEqual(Object.keys(link).sort(), ['bound', 'projectsWithout', 'refused', 'refusedTotals',
    'rejected', 'reliedOn', 'withoutLinks']);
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
  assert.ok(link.refused.length <= 20);
  for (const [reason, count] of Object.entries(link.refusedTotals)) {
    assert.ok(reasons.includes(reason), reason);
    assert.ok(Number.isSafeInteger(count) && count > 0);
  }
  assert.deepEqual(link.refused, [...link.refused].sort((a, b) => ordered(a, b) || byteOrder(a[2], b[2])));
  for (const [reason, text, folder, count] of link.refused) {
    assert.ok(reasons.includes(reason), reason);
    assert.equal(typeof text, 'string');
    assert.equal(Buffer.from(text, 'utf8').toString('utf8'), text);
    assert.ok(!text.includes('\0'));
    assert.equal(typeof folder, 'string');
    assert.ok(Number.isSafeInteger(count) && count > 0);
    assert.ok(link.refusedTotals[reason] >= count);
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
  assert.deepEqual(refused.report.links.refusedTotals, { preserveSymlinks: 3 });
  const many = combinedRecipe(combinedRows[0]);
  const imports = Array.from({ length: 25 }, (_, n) =>
    `import {who as who${n}} from "@acme/b/${String(n).padStart(2, '0')}";`).join('\n');
  many.tree['root.ts'] = `${imports}\nexport const value = 1;\n`;
  many.tree['tsconfig.json'] = { compilerOptions: { ...co, preserveSymlinks: true }, files: ['root.ts'] };
  many.candidates = [];
  const sampled = run(prepare('bounded-refusal-samples', many));
  protocol(sampled);
  assert.deepEqual(sampled.report.links.refusedTotals, { preserveSymlinks: 25 });
  assert.equal(sampled.report.links.refused.length, 20);
  assert.deepEqual(sampled.report.links.refused.map((row) => row[1]),
    Array.from({ length: 20 }, (_, n) => `@acme/b/${String(n).padStart(2, '0')}`));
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
    bound: 0, refusedTotals: {}, refused: [], projectsWithout: 0,
    reliedOn: [], withoutLinks: [], rejected: null,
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
  // The plan admits only these versions. If the installation changed since, the run fails: without
  // the driver it could give wrong targets.
  const changes = { links: null, generated: true };
  for (const [module, version] of [['typescript', '5.8.3'], ['../package.json', '0.3.0']]) {
    const prepared = basic(`version-${version}`);
    const preload = `
      const { createRequire } = require('node:module');
      const load = createRequire(${JSON.stringify(launcher)});
      const id = load.resolve(${JSON.stringify(module)});
      const original = load(id);
      load.cache[id].exports = { ...original, version: ${JSON.stringify(version)} };
    `;
    const result = run(prepared, 'wrong-version', {}, preload);
    const generated = run(prepared, 'wrong-version-generated', changes, preload);
    for (const refused of [result, generated]) {
      assert.equal(refused.child.status, 2, 'driver independently checks installed versions');
      assert.match(refused.child.stderr, /^package table refused: .*(5\.8\.3|0\.3\.0)/m);
      assert.equal(refused.report, null);
      assert.equal(refused.bytes, null);
    }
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
  const failed = combinedRecipe(combinedRows[0]);
  failed.limit = 1;
  failed.tree['a/tsconfig.json'] = {
    compilerOptions: { ...co, baseUrl: '..', paths: { '@acme/b': ['./gen/x', './made/x'] } },
    include: ['src'],
  };
  const fileFailure = `
    const { createRequire } = require('node:module');
    const load = createRequire(${JSON.stringify(launcher)});
    const { FileIndexer } = load('./FileIndexer');
    const index = FileIndexer.prototype.index;
    FileIndexer.prototype.index = function (...args) {
      if (this.input.path.endsWith('/a/src/use.ts')) throw new Error('injected file failure after binding');
      return index.apply(this, args);
    };
  `;
  const failedPrepared = prepare('bound-then-failed-package', failed);
  const bindingControl = run(failedPrepared, 'binding-control');
  protocol(bindingControl);
  assert.ok(bindingControl.report.links.bound > 0, 'the failed-index fixture first resolves through a link');
  assert.equal(bindingControl.report.links.rejected, 'limit', 'the failed-index fixture exceeds the proof cap');
  const failedResult = run(failedPrepared, 'linked', {}, fileFailure);
  protocol(failedResult);
  assert.equal(failedResult.report.links.bound, 0, 'failed package contributes no link decisions');
  assert.deepEqual(failedResult.report.links.reliedOn, [], 'failed package contributes no proof paths');
  assert.equal(failedResult.report.links.rejected, null, 'failed package overflow cannot select a repeat');
  assert.ok(failedResult.report.skipped.some(([member, reason, detail]) =>
    member === 'a' && reason === 'failed' && detail.includes('injected file failure after binding')));
  const failedOrdinary = run(failedPrepared, 'ordinary', { links: null }, fileFailure);
  protocol(failedOrdinary);
  assert.deepEqual(failedResult.bytes, failedOrdinary.bytes, 'failed attempts contribute no artifact bytes');
  assert.deepEqual(failedResult.report.skipped, failedOrdinary.report.skipped, 'legacy failure diagnostic');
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
    ['modules-case-text', {}, '@acme/foo/NoDe_MoDuLeS/x', 'importText'],
    ['base-url-case', { baseUrl: './NODE_MODULES' }, '@acme/foo', 'baseUrl'],
    ['paths-case', { paths: { '@acme/foo': ['NODE_MODULES/@acme/other/index.ts'] } }, '@acme/foo', 'paths'],
    ['modules-long-s-text', {}, '@acme/foo/node_moduleſ/x', 'importText'],
    ['base-url-long-s', { baseUrl: './node_moduleſ' }, '@acme/foo', 'baseUrl'],
    // TypeScript reports these values, but leaves them in the options.
    ['paths-null', { paths: { x: null } }, '@acme/foo', 'paths'],
    ['paths-string', { paths: { x: 'a' } }, '@acme/foo', 'paths'],
    ['paths-number', { paths: { x: [123] } }, '@acme/foo', 'paths'],
    ['dot-text', {}, '@acme/foo/./src', 'importText'],
    ['colon-text', {}, '@acme/foo/c:/src', 'importText'],
    ['empty-part-text', {}, '@acme/foo//src/index', 'importText'],
    ['paths-long-s', { paths: { '@acme/foo': ['node_moduleſ/@acme/other/index.ts'] } }, '@acme/foo', 'paths'],
  ]) {
    guard({ ...guardRows[0], id, compilerOptions, spec, want: null, reason });
  }
  for (const escape of ['\\ud800x', '\\u0000x']) {
    const recipe = guardRecipe(guardRows[0]);
    recipe.tree['app/use.ts'] = `import {who} from "@acme/foo/${escape}";\nexport function witness(){return who();}\n`;
    const result = run(prepare(`malformed-import-${escape.slice(1)}`, recipe));
    protocol(result);
    assert.equal(result.report.links.bound, 0);
    assert.ok(result.report.links.refused.some(([reason]) => reason === 'importText'));
  }
  for (const suffix of ['\ud800x', '\0x']) {
    guard({ ...guardRows[0], id: `malformed-main-${suffix.charCodeAt(0)}`,
      manifest: { main: `./a${suffix}` }, files: { 'packages/foo/index.ts': '$WHO' },
      want: null, reason: 'uncaptured' });
  }
}

// Each refused manifest names a file outside the member first and one inside it second. An
// install finds the first at another place than the run's copy, which would link the second.
function memberPaths() {
  const outside = { 'lib/foo.ts': '$WHO', 'types/foo.d.ts': 'export declare function who(): string;\n',
    'gen/who.ts': '$WHO', 'outside/index.ts': '$WHO' };
  const source = { ...outside, 'packages/foo/index.ts': '$WHO' };
  const nested = '@acme/foo/sub';
  const versions = (paths) => ({ typesVersions: { '*': paths } });
  const manifest = (text) => ({ ...outside, 'packages/foo/sub/package.json': text, 'packages/foo/sub/index.ts': '$WHO' });
  for (const row of [
    { id: 'backslash-main', manifest: { main: '..\\..\\..\\lib\\foo.ts' }, files: source },
    { id: 'backslash-types', manifest: { types: '..\\..\\..\\types\\foo.d.ts' }, files: source },
    { id: 'nested-comment', spec: nested,
      files: manifest('{ // entry\n "types": "../../../../types/foo.d.ts" }') },
    { id: 'nested-trailing-comma', spec: nested,
      files: manifest('{ "types": "../../../../types/foo.d.ts", }') },
  ]) guard({ ...guardRows[0], manifest: {}, ...row, want: null, reason: 'outsideMember' });
  // `*` becomes `.`, so `*.` is another step up. Only a name without a scope reaches a folder
  // that isn't `node_modules` that way.
  const wildcard = JSON.parse(JSON.stringify(guardRecipe({ ...guardRows[0], spec: '@acme/foo/sub.',
    manifest: versions({ 'sub*': ['*./../types/foo.d.ts', './sub/index.ts'] }),
    files: { ...outside, 'packages/foo/sub/index.ts': '$WHO' } })).replaceAll('@acme/foo', 'foo'));
  // A wildcard that takes or fills less than whole components can build `..` or an absolute path.
  for (const [id, sub, from, to] of [
    ['wildcard-key-parent', 'a../@types/foo/index', 'a*', '*.ts'],
    ['wildcard-dot-before', 'a./b', 'a*', '.*.ts'],
    ['wildcard-dots-before', 'a/lib/foo', 'a*', '..*x'],
    ['wildcard-absolute-text', 'a/lib/x', 'a*', '*.ts'],
    ['wildcard-absolute-target', 'sub', '*', '/lib/*'],
    ['wildcard-two-stars', 'sub', '*', 'lib/*/*'],
  ]) {
    guard({ ...guardRows[0], id, spec: `@acme/foo/${sub}`, files: source,
      manifest: versions({ [from]: [to, './index.ts'] }), want: null, reason: 'outsideMember' });
  }
  // TypeScript itself rejects the `..` that `./*.js` cuts from `...js`, and looks at no file.
  const suffix = { ...guardRows[0], bundler: true, manifest: { exports: { './*.js': './src/*/x.ts' } } };
  for (const [id, sub] of [['exports-suffix-parent', '...js'], ['exports-suffix-nested-parent', 'a/...js']]) {
    const { result } = guard({ ...suffix, id, spec: `@acme/foo/${sub}`,
      files: { 'packages/foo/x.ts': '$WHO', 'packages/foo/src/x.ts': '$WHO' }, want: null });
    assert.equal(result.report.links.bound, 0);
    assert.deepEqual(result.report.links.reliedOn, []);
  }
  for (const [id, from, to] of [['exports-two-stars', './*/*.js', './src/*.ts'],
    ['exports-dots-beside-star', './s*.js', './..*'], ['exports-parent', './x/*', './src/*/../../../x.ts']]) {
    guard({ ...suffix, id, spec: '@acme/foo/sub.js', manifest: { exports: { './sub.js': './src/index.ts',
      [from]: to } }, want: null, reason: 'outsideMember' });
  }
  // `String.replace` turns "$`" and "$'" into the text before and after the star.
  const dollar = '$`.$`.$`.$`gen/who';
  for (const row of [
    { id: 'dollar-main', manifest: { main: dollar, ...versions({ '*': ['./*', './src/index'] }) },
      files: { ...outside, [`packages/foo/${path.dirname(dollar)}/keep.ts`]: 'export {};\n' } },
    { id: 'dollar-main-after', manifest: { main: "a$'..$'..$'..$'..$'/outside", ...versions({ '*': ['*/', './src/index'] }) },
      files: { ...outside, "packages/foo/a$'..$'..$'..$'..$'/keep.ts": 'export {};\n' } },
    { id: 'dollar-import', spec: `@acme/foo/${dollar}`, reason: 'importText',
      manifest: versions({ '*': ['./*', './src/index'] }), files: outside },
    { id: 'dollar-exports-import', bundler: true, spec: "@acme/foo/$'$'/$'$'/$'$'/outside.js", reason: 'importText',
      manifest: { exports: { './*.js': ['./*.', './src/index.ts'] } }, files: { 'outside.d..ts': '$WHO' } },
    { id: 'main-out-and-back', manifest: { main: '../foo/src/index.ts' } },
    { id: 'main-back-into-slot', manifest: { main: '../../../../app/node_modules/@acme/foo/src/index.ts' }, files: source },
  ]) guard({ ...guardRows[0], manifest: {}, reason: 'outsideMember', ...row, want: null });
  guard({ ...guardRows[0], id: 'main-parent-through-wildcard', spec: nested,
    files: { ...manifest({ main: '../lib/api', typesVersions: { '*': { '*': ['*', './index.ts'] } } }) },
    want: null, reason: 'outsideMember' });
  const result = run(prepare('wildcard-parent', wildcard));
  protocol(result);
  assert.equal(result.report.links.bound, 0);
  assert.deepEqual(result.report.links.refusedTotals, { outsideMember: 1 });
  guard({ ...guardRows[0], id: 'backslash-import', spec: String.raw`@acme/foo/x\\..\\..\\..\\..\\lib\\foo`,
    manifest: versions({ '*': ['*', 'index.ts'] }), files: source, want: null, reason: 'importText' });
  for (const row of [
    { id: 'nested-main-in-member', spec: nested, want: 'packages/foo/lib/api.ts',
      files: { ...manifest({ main: '../lib/api.ts' }), 'packages/foo/lib/api.ts': '$WHO' } },
    { id: 'wildcard-versions', spec: nested, want: 'packages/foo/lib/sub.ts',
      manifest: versions({ '*': ['lib/*'] }), files: { 'packages/foo/lib/sub.ts': '$WHO' } },
    { id: 'wildcard-versions-folder', spec: '@acme/foo/v2/sub', want: 'packages/foo/lib/sub/index.d.ts',
      manifest: versions({ 'v2/*': ['./lib/*/index.d.ts'] }),
      files: { 'packages/foo/lib/sub/index.d.ts': 'export declare function who(): string;\n' } },
    { id: 'wildcard-versions-only', spec: '@acme/foo/lib/sub', want: 'packages/foo/lib/sub.ts',
      manifest: versions({ '*': ['*'] }), files: { 'packages/foo/lib/sub.ts': '$WHO' } },
    { id: 'exports-suffix', bundler: true, spec: '@acme/foo/sub.js', want: 'packages/foo/src/sub.ts',
      manifest: { exports: { './*.js': './src/*.ts' } }, files: { 'packages/foo/src/sub.ts': '$WHO' } },
    { id: 'exports-suffix-folder', bundler: true, spec: '@acme/foo/features/a/sub.js',
      want: 'packages/foo/src/a/sub.ts', manifest: { exports: { './features/*.js': './src/*.ts' } },
      files: { 'packages/foo/src/a/sub.ts': '$WHO' } },
    { id: 'exports-ordinary-stars', bundler: true, want: 'packages/foo/src/index.ts',
      manifest: { exports: { '.': './src/index.ts', './*/package.json': './dist/*/package.json',
        './icons/*': './dist/icon-*.js', './use-*': './src/use-*.ts', './internal/*': false } } },
    { id: 'exports-star-inside-part', bundler: true, spec: '@acme/foo/use-it', want: 'packages/foo/src/use-it.ts',
      manifest: { exports: { './use-*': './src/use-*.ts' } }, files: { 'packages/foo/src/use-it.ts': '$WHO' } },
    { id: 'wildcard-exports', bundler: true, spec: nested, want: 'packages/foo/lib/sub.ts',
      manifest: { exports: { './*': './lib/*.ts', './private/*': null } },
      files: { 'packages/foo/lib/sub.ts': '$WHO' } },
  ]) guard({ ...guardRows[0], manifest: {}, ...row });
}

// The check of a manifest's path forms refuses these rows first. Without it, the link must still
// be refused, because the importer's own `node_modules` and the root's give different files.
function everyPlace() {
  const source = fs.readFileSync(driver, 'utf8');
  const loose = path.join(suite, 'loose-driver.cjs');
  write(loose, [['function entriesStayInMember(manifest, inside) {\n', true],
    ['function wildcardMakesModules(key, value, names) {\n', false]].reduce((text, [form, value]) => {
    assert.equal(text.split(form).length, 2, form);
    return text.replace(form, `${form}  return ${value};\n`);
  }, source));
  const main = '$`.$`.$`.$`gen/who';
  for (const [id, manifest, files, bound] of [
    ['place-backslash', { main: '..\\..\\..\\lib\\foo.ts' }, { 'lib/foo.ts': '$WHO' }, 0],
    ['place-comment', '{ // entry\n "name": "@acme/foo", "version": "1.0.0", "main": "../../../lib/foo.ts" }',
      { 'lib/foo.ts': '$WHO' }, 0],
    ['place-dollar', { main, typesVersions: { '*': { '*': ['./*', './index'] } } },
      { 'gen/who.ts': '$WHO', [`packages/foo/${path.dirname(main)}/keep.ts`]: 'export {};\n' }, 0],
    ['place-back-into-slot', { main: '../../../../app/node_modules/@acme/foo/src/index.ts' }, {}, 0],
    ['place-same-file', { main: '../../../gen/missing.ts' }, {}, 1],
  ]) {
    const recipe = guardRecipe({ ...guardRows[0], manifest: typeof manifest === 'string' ? {} : manifest,
      files: { 'packages/foo/index.ts': '$WHO', ...files } });
    if (typeof manifest === 'string') recipe.tree['packages/foo/package.json'] = manifest;
    const result = run(prepare(id, { ...recipe, driver: loose }));
    protocol(result);
    assert.equal(result.report.links.bound, bound, `${id}: ${JSON.stringify(result.report.links)}`);
    if (bound) assert.deepEqual(result.report.links.reliedOn.filter(([file]) => file.endsWith('gen')),
      [['app/gen', 'folder'], ['gen', 'folder']], 'missing paths of both places');
  }
  // Each place finds a file in the member, but not the same one.
  const differs = run(prepare('place-differs', { ...guardRecipe({ ...guardRows[0], spec: '@acme/foo/modules',
    compilerOptions: { paths: { '@acme/foo/*': ['./app/node_*/@acme/foo/one', './node_*/@acme/foo/two'] } },
    files: { 'packages/foo/one.ts': '$WHO', 'packages/foo/two.ts': '$WHO' } }), driver: loose }));
  protocol(differs);
  assert.equal(differs.report.links.bound, 0);
  assert.deepEqual(differs.report.links.refusedTotals, { outsideMember: 1 });
  // A name that only the root declares can stay in the importer's folder too, because of peers.
  for (const [present, bound] of [[false, 1], [true, 0]]) {
    const recipe = guardRecipe({ ...guardRows[0], manifest: { main: '../../../lib/foo.ts' },
      files: { 'packages/foo/index.ts': '$WHO', ...(present ? { 'app/lib/foo.ts': '$WHO' } : {}) } });
    recipe.tree['app/package.json'] = { name: 'app' };
    Object.assign(recipe.links, { declared: {}, mentions: { app: [] } });
    const result = run(prepare(`place-root-name-${present}`, { ...recipe, driver: loose }));
    protocol(result);
    assert.equal(result.report.links.bound, bound, JSON.stringify(result.report.links));
  }
  // `app` is a workspace in the package `group`, where hoisting can stop. Only there does the
  // manifest's path name a file; the importer's folder and the root agree on the fallback.
  const nested = guardRecipe({ ...guardRows[0], manifest: { main: '../../../lib/foo.ts' },
    files: { 'packages/foo/index.ts': '$WHO' } });
  for (const file of ['app/package.json', 'app/use.ts']) {
    nested.tree[`group/${file}`] = nested.tree[file];
    delete nested.tree[file];
  }
  Object.assign(nested, { members: ['group', 'group/app', 'packages/foo'], driver: loose });
  Object.assign(nested.links, { declared: { 'group/app': nested.links.declared.app },
    mentions: { 'group/app': nested.links.mentions.app } });
  nested.tree['package.json'].workspaces = ['group', 'packages/*'];
  nested.tree['group/package.json'] = { name: 'group', workspaces: ['app'] };
  for (const [present, bound] of [[false, 1], [true, 0]]) {
    if (present) nested.tree['group/lib/foo.ts'] = who(3);
    const result = run(prepare(`place-between-${present}`, nested));
    protocol(result);
    assert.equal(result.report.links.bound, bound, JSON.stringify(result.report.links));
  }
}

// Options that lead to the link where the run's copy has it, but not where an install may.
function optionPaths() {
  const typed = 'export declare function who(): string;\n';
  guard({ ...guardRows[0], id: 'paths-wildcard-modules', spec: '@acme/foo/modules',
    compilerOptions: { paths: { '@acme/foo/*': ['./app/node_*/@acme/foo/wrong', './packages/foo/right'] } },
    files: { 'packages/foo/wrong.ts': '$WHO', 'packages/foo/right.ts': '$WHO' },
    want: 'packages/foo/right.ts', reason: 'paths' });
  guard({ ...guardRows[0], id: 'paths-cut-modules', spec: '@acme/foo/xnode_modules',
    compilerOptions: { paths: { '@acme/foo/x*': ['./gen/*'] } }, want: null, reason: 'paths' });
  guard({ ...guardRows[0], id: 'paths-ordinary', compilerOptions: { paths: { '@acme/*': ['./gen/*/lib'], '~/*': ['./app/*'] } },
    want: 'packages/foo/src/index.ts' });
  // With node10, TypeScript asks `typeRoots` for declarations before it takes a JavaScript file.
  const script = { ...guardRows[0], manifest: { main: 'index.js' },
    files: { 'packages/foo/index.js': 'export function who() { return "js"; }\n' } };
  guard({ ...script, id: 'type-roots-own-typings', compilerOptions: { allowJs: true, typeRoots: ['./app/types'] },
    files: { ...script.files, 'app/types/@acme/foo/index.d.ts': typed },
    want: 'app/types/@acme/foo/index.d.ts', reason: 'notThroughMember' });
  guard({ ...script, id: 'type-roots-ordinary-script', want: 'packages/foo/index.js',
    compilerOptions: { allowJs: true, typeRoots: ['./app/node_modules/@types'] } });
  // These keys cut the name, but the rest of a linked name can't complete `node_modules`.
  guard({ ...guardRows[0], id: 'paths-short-aliases', want: 'packages/foo/src/index.ts',
    compilerOptions: { paths: { '@*': ['./gen/*'], '~*': ['./app/*'], '$*': ['./lib/*'] } } });
  for (const [id, typeRoots, want] of [
    ['type-roots-modules', ['./app/node_modules', './app/types'], 'app/types/@acme/foo/index.d.ts'],
    ['type-roots-only-modules', ['./app/node_modules/@types', './app/node_modules'], null],
  ]) {
    const row = { ...guardRows[0], id, bundler: true, compilerOptions: { typeRoots }, want,
      manifest: { types: 'wrong.d.ts', exports: { './x': './index.js' } },
      files: { 'packages/foo/wrong.d.ts': typed, ...(want ? { [want]: typed } : {}) } };
    const { result } = guard(row);
    assert.equal(result.report.links.bound, 0);
  }
  guard({ ...guardRows[0], id: 'type-roots-ordinary', compilerOptions: { typeRoots: ['./app/node_modules/@types'] },
    want: 'packages/foo/src/index.ts' });
}

function deepManifest() {
  const deep = `// comment\n{"exports":${'['.repeat(20000)}${']'.repeat(20000)}}`;
  guard({ ...guardRows[0], id: 'deep-manifest', spec: '@acme/foo/sub', manifest: {},
    files: { 'packages/foo/sub/package.json': deep, 'packages/foo/sub/index.ts': '$WHO' },
    want: null, reason: 'outsideMember' });
  // With nodenext, TypeScript reads the manifest nearest to the linked file for its format.
  // The project itself doesn't include that file, so without the link the run succeeds.
  guard({ ...guardRows[0], id: 'deep-manifest-beside-file', manifest: { main: 'src/index.ts' },
    files: { 'packages/foo/src/package.json': deep, 'tsconfig.json': { files: ['app/use.ts'],
      compilerOptions: { ...co, module: 'nodenext', moduleResolution: 'nodenext' } } },
    want: null, reason: 'outsideMember' });
}

// The time limit of a run only stops a hang here.
function ignoreLines() {
  const long = 'a'.repeat(60);
  const row = { ...guardRows[0], manifest: { main: `${long}.ts` }, files: { 'packages/foo/index.ts': '$WHO' } };
  const ignore = (...lines) => ({ ignore: [['packages/foo', lines]] });
  guard({ ...row, id: 'ignore-many-stars', links: ignore(`${'a**'.repeat(30)}b`, `${'a*'.repeat(30)}b`),
    want: 'packages/foo/index.ts' });
  for (const [id, line] of [['ignore-stars-match', `/${'a*'.repeat(30)}.ts`],
    ['ignore-folders-match', `**/a**/**/a*a*.ts`], ['ignore-long-line', 'b'.repeat(1025)]]) {
    guard({ ...row, id, links: ignore(line), want: null, reason: 'ignored' });
  }
  // Two lines that match nothing: the budget allows the first, and then every link is refused.
  const many = guardRecipe({ ...row, links: ignore(`${'a**'.repeat(30)}b`, `${'a*'.repeat(30)}b`) });
  // `a**b` is a regular expression, which costs the square of the path's length.
  const square = guardRecipe({ ...row, manifest: { main: `${'a'.repeat(200)}.ts` }, links: ignore('a**b') });
  for (const [recipe, steps, bound] of [[many, 1e8, 1], [many, 100, 0], [square, 1e6, 1], [square, 400, 0]]) {
    const result = run(prepare(`ignore-budget-${steps}`, recipe), 'linked', {},
      `globalThis[Symbol.for('trellis.test.workspaceLinks')] = { maxIgnoreSteps: ${steps} };\n`);
    protocol(result);
    assert.equal(result.report.links.bound, bound);
    assert.deepEqual(result.report.links.refusedTotals, bound ? {} : { ignored: 1 });
  }
}

function outsideImporter() {
  const recipe = guardRecipe(guardRows[0]);
  recipe.tree['tsconfig.json'].files = ['app/use.ts', '../elsewhere/use.ts'];
  recipe.tree['../elsewhere/use.ts'] = guardUse('@acme/foo');
  const result = run(prepare('outside-importer', recipe));
  protocol(result);
  assert.equal(result.report.links.bound, 1, 'the importer in the checkout keeps its link');
  assert.deepEqual(result.report.links.refused.map(([, text, folder]) => [text, folder]), [['@acme/foo', '']]);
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

/** #2111: the driver asks for each file's real path once, however many symbols the file names. */
function realPathsOnce() {
  const remembering = fs.readFileSync(driver, 'utf8');
  const memory = 'known.get(file) ?? real(file, known)';
  assert.equal(remembering.split(memory).length, 2, 'the memory this test removes');
  const asking = path.join(suite, 'asking.cjs');
  write(asking, remembering.replace(memory, 'real(file)'));
  // Records every looked-up path, its answer and whether the hook asked, for the test to read
  // back. `missing`: the hook's first lookup of a path with this end fails.
  const both = (label, recipe, missing) => [driver, asking].map((script, at) => {
    const prepared = prepare(label, { ...recipe, driver: script });
    const log = path.join(prepared.input, `lookups-${at}`);
    const result = run(prepared, `lookups-run-${at}`, {}, `const fs = require('node:fs');
      const native = fs.realpathSync.native;
      const seen = [];
      fs.realpathSync.native = (file, ...rest) => {
        const hook = new Error().stack.includes('realOnce');
        if (hook && file.endsWith(${JSON.stringify(missing || '\0')}) && !seen.some((past) => past[0] === file && past[2])) {
          seen.push([file, null, hook]);
          throw Object.assign(new Error('missing'), { code: 'ENOENT' });
        }
        const answer = native(file, ...rest);
        seen.push([file, answer, hook]);
        return answer;
      };
      process.on('exit', () => fs.writeFileSync(${JSON.stringify(log)}, JSON.stringify(seen)));\n`);
    protocol(result);
    return { result, lookups: JSON.parse(fs.readFileSync(log, 'utf8')) };
  });
  const same = (label, recipe, missing) => {
    const [once, always] = both(label, recipe, missing);
    assert.ok(once.result.bytes?.length, `${label}: output`);
    assert.deepEqual(once.result.bytes, always.result.bytes, `${label}: SCIP bytes`);
    assert.deepEqual(once.result.reportBytes, always.result.reportBytes, `${label}: report bytes`);
    assert.ok(once.lookups.length < always.lookups.length, `${label}: the memory was used`);
    return once;
  };

  // The linked source is reached through b/alias, a symlink to b/inner. Its symbols share their
  // names with the twin's, so the links are kept only if the real b/inner/index.ts defines them.
  for (const [id, rejected] of [['B12', null], ['B09', 'identity']]) {
    const recipe = combinedRecipe(combinedRows.find((row) => row.id === id));
    same(`once-${id}`, recipe);
    recipe.tree['b/src/index.ts'] = 'export { who } from "../alias";\n';
    recipe.symlinks = { 'b/alias': 'inner' };
    const once = same(`once-symlink-${id}`, recipe);
    assert.ok(once.lookups.some(([file, answer]) => file.endsWith('/b/alias/index.ts')
      && answer.endsWith('/b/inner/index.ts')), 'reached through the symlink');
    assert.ok(once.result.report.links.bound > 0 || rejected, 'linked');
    assert.equal(once.result.report.links.rejected, rejected, `${id}: rejection`);
  }

  // A failed lookup is not remembered: the hook asks again, and then remembers the real path.
  const later = combinedRecipe(combinedRows.find((row) => row.id === 'B12'));
  later.tree['b/src/index.ts'] = 'export { who } from "../alias";\n';
  later.symlinks = { 'b/alias': 'inner' };
  const asked = same('once-after-failure', later, '/b/alias/index.ts').lookups
    .filter(([file, , hook]) => hook && file.endsWith('/b/alias/index.ts'));
  assert.equal(asked.length, 2, 'one failed lookup and one that succeeded');
  assert.equal(asked[0][1], null);
  assert.ok(asked[1][1].endsWith('/b/inner/index.ts'));

  const calling = (times) => {
    const recipe = combinedRecipe(combinedRows.find((row) => row.id === 'B04'));
    recipe.tree['root.ts'] = 'import { who } from "@acme/b";\n'
      + Array.from({ length: times }, (_, at) => `export function call${at}() { return who(); }\n`).join('');
    return both(`calling-${times}`, recipe).map(({ lookups }) => lookups.length);
  };
  const [few, fewAlways] = calling(1);
  const [many, manyAlways] = calling(200);
  assert.ok(manyAlways > fewAlways + 200, 'without the memory the lookups grow with the symbols');
  assert.equal(many, few, 'the lookups do not grow with the symbols');
}

/** The target file of each called name, as "file:line name" (null or absent: none). */
function callTargets(result, tree) {
  const defs = definitions(result.index);
  const into = {};
  for (const document of result.index.documents) {
    const lines = tree[document.relative_path].split('\n');
    for (const { range, symbol, symbol_roles: roles } of document.occurrences) {
      const end = range.length > 3 ? range[3] : range[2];
      if (roles & 1 || lines[range[0]][end] !== '(') continue;
      const key = `${document.relative_path}:${range[0] + 1} ${lines[range[0]].slice(range[1], end)}`;
      into[key] ||= symbol.startsWith('local ') ? null : defs.get(symbol) || null;
    }
  }
  return into;
}

/** #2058: an unresolved import stays unresolved if no default library is in the program, and if the
 * only file with a block is a CommonJS module. */
function ambientWithoutPlainFile() {
  const types = ['Array<T>', 'Boolean', 'CallableFunction', 'Function', 'IArguments', 'NewableFunction', 'Number', 'Object', 'RegExp', 'String'];
  const tree = {
    'tsconfig.json': { compilerOptions: co }, 'a/package.json': { name: 'a' }, 'b/package.json': { name: 'b' },
    'a/lib.d.ts': `/// <reference no-default-lib="true"/>\n${types.map((type) => `interface ${type} {}\n`).join('')}`,
    'a/shims.d.ts': "declare module 'x' { export function f(): number; }\ndeclare module '*' { export function f(): number; }\n",
    'b/use.ts': "import { f } from 'x';\nimport { f as other } from 'y';\nf(); other();\n",
  };
  const prepared = prepare('ambient-without-library', { tree, members: [], candidates: [], links: null });
  const result = run(prepared, 'scoped', { generated: true });
  success(result);
  const got = callTargets(result, tree);
  assert.equal(got['b/use.ts:3 f'] ?? null, null, 'no pattern catches it');
  assert.equal(got['b/use.ts:3 other'], 'a/shims.d.ts', 'the pattern works for other names');

  const common = {
    'tsconfig.json': { compilerOptions: { ...co, allowJs: true } }, 'a/package.json': { name: 'a' }, 'b/package.json': { name: 'b' },
    'a/common.js': "declare module 'x' { }\nfunction f() { return 1; }\nmodule.exports = { f };\n",
    'b/use.ts': "import { f } from 'x';\nf();\n",
  };
  const other = run(prepare('ambient-common-js', { tree: common, members: [], candidates: [], links: null }), 'scoped', { generated: true });
  success(other);
  assert.equal(callTargets(other, common)['b/use.ts:2 f'] ?? null, null, 'the CommonJS file is no target');

  // The block of a CommonJS module doesn't count: the pattern and the real file stay the targets.
  Object.assign(common, {
    'a/common.js': "declare module 'x' { }\ndeclare module 'v' { }\nmodule.exports = {};\n",
    'a/any.d.ts': "declare module '*' { export function f(): number; }\n",
    'a/use.ts': "import { g } from 'v';\ng();\n",
    'v/package.json': { name: 'v', types: 'index.ts' }, 'v/index.ts': 'export function g() { return 1; }\n',
  });
  const uncounted = run(prepare('ambient-common-js-uncounted', {
    tree: common, members: ['a', 'b', 'v'], candidates: [], links: links({ a: { v: 'v' } }, { v: 'v' }, {}, { a: ['v'] }),
  }), 'scoped', { generated: true });
  success(uncounted);
  const targets = callTargets(uncounted, common);
  assert.deepEqual([targets['b/use.ts:2 f'], targets['a/use.ts:2 g']], ['a/any.d.ts', 'v/index.ts']);
}

/** #2058: if the file that an import finds holds the only blocks of that name, the import gets them. */
function ambientInFoundFile() {
  const block = "declare module 'v' { export function f(): number; }\n";
  for (const [label, second, target] of [['only', null, 'v/types.d.ts'], ['second', 'c/second.d.ts', null]]) {
    const tree = {
      'tsconfig.json': { compilerOptions: co }, 'v/package.json': { name: 'v', types: 'types.d.ts' }, 'v/types.d.ts': block,
      'b/package.json': { name: 'b' }, 'b/use.ts': "import { f } from 'v';\nf();\n", 'c/package.json': { name: 'c' },
      ...(second ? { [second]: block } : {}),
    };
    const prepared = prepare(`ambient-found-${label}`, {
      tree, members: ['b', 'c', 'v'], candidates: [],
      links: links({ b: { v: 'v' } }, { v: 'v' }, {}, { b: ['v'] }),
    });
    const result = run(prepared, 'scoped', { generated: true });
    success(result);
    assert.equal(callTargets(result, tree)['b/use.ts:2 f'] ?? null, target, label);
  }
  // Two installed copies of one package are one file to TypeScript.
  const twice = { 'tsconfig.json': { compilerOptions: co } };
  for (const dir of ['a', 'b']) {
    Object.assign(twice, {
      [`${dir}/package.json`]: { name: dir }, [`${dir}/use.ts`]: "import { f } from 'v';\nexport const r = f();\n",
      [`${dir}/node_modules/v/package.json`]: { name: 'v', version: '1.0.0', types: 'types.d.ts' }, [`${dir}/node_modules/v/types.d.ts`]: block,
    });
  }
  const result = run(prepare('ambient-twice', { tree: twice, members: [], candidates: [], links: null }), 'scoped', { generated: true });
  success(result);
  for (const dir of ['a', 'b']) {
    const { occurrences } = result.index.documents.find((document) => document.relative_path === `${dir}/use.ts`);
    assert.ok(occurrences.some(({ symbol }) => / v 1\.0\.0 .*f\(\)\.$/.test(symbol)), `${dir}: ${occurrences.map(({ symbol }) => symbol)}`);
  }
}

/** #2058: with the generated config, a block `declare module 'x'` applies in its own package. */
function ambientModules() {
  const fixture = path.join(fixtures, '../../../resident-ts/ambient-modules');
  const tree = { 'tsconfig.json': '{"compilerOptions":{"allowJs":true,"jsx":"preserve","target":"es2022","module":"commonjs"}}' };
  for (const file of fs.readdirSync(fixture, { recursive: true })) {
    if (fs.statSync(path.join(fixture, file)).isFile()) tree[file] = fs.readFileSync(path.join(fixture, file), 'utf8');
  }
  const prepared = prepare('ambient-modules', {
    tree, members: ['app', 'packages/help', 'packages/other'], candidates: [],
    links: links({ '': { app: 'app' }, app: { help: 'packages/help' } }, { app: 'app', help: 'packages/help' },
      { app: 'app' }, { '': ['app'], app: ['help'] }),
  });
  const expect = (result, want, label) => {
    success(result);
    const got = callTargets(result, tree);
    for (const [call, target] of Object.entries(want)) assert.equal(got[call] ?? null, target, `${label}: ${call}`);
    assert.ok(!result.bytes.includes('trellis-ambient'), `${label}: a mark reached the output`);
  };
  const without = {
    'app/main.ts:3 track': null,
    'app/near.ts:1 near': 'app/shims.d.ts',
    'app/near.ts:1 twice': null,
    'app/relative.ts:3 track': 'app/state/track.ts',
    'app/lib/cjs.js:1 track': null,
    'app/lib/use.ts:14 mocked': null,
    'app/view.tsx:4 real': 'app/extra.ts',
    'app/lib/use.ts:14 rootOnly': null,
    'app/lib/use.ts:14 inTs': null,
    'app/lib/use.ts:14 star': null,
    'app/lib/use.ts:14 sv': null,
    'app/lib/use.ts:14 real': null,
    'app/lib/use.ts:14 onlyBlock': null,
    'app/lib/use.ts:14 augmented': null,
    'app/lib/use.ts:14 track': null,
    'app/lib/use.ts:14 svg': 'packages/help/src/modules.d.ts',
    'app/lib/use.ts:14 barrel': 'packages/help/src/modules.d.ts',
    'app/lib/re.ts:1 again': null,
    'app/lib/re.ts:1 track': null,
    'app/sub/s.ts:1 near': null,
    'packages/help/src/index.ts:3 track': 'packages/help/src/modules.d.ts',
    'packages/help/src/more.ts:2 ni': 'packages/help/src/modules.d.ts',
    'packages/other/src/held.ts:2 svg': 'packages/help/src/modules.d.ts',
    'packages/help/src/grown.ts:2 ni': 'packages/help/src/modules.d.ts',
    'packages/help/src/grown.ts:2 grown': null,
    'packages/help/src/more.ts:2 svg': 'packages/help/src/modules.d.ts',
    'packages/help/src/more.ts:2 inTs': 'packages/help/src/script.ts',
    'packages/other/src/aug.ts:3 real': null,
    'tests/t.ts:1 rootOnly': 'tests/mocks.d.ts',
  };
  const linked = { ...without, ...{
    'app/main.ts:3 track': 'app/state/track.ts',
    'app/lib/cjs.js:1 track': 'app/state/track.ts',
    'app/lib/use.ts:14 mocked': 'app/mocked.ts',
    'app/lib/use.ts:14 real': 'app/extra.ts',
    'app/lib/use.ts:14 augmented': 'packages/other/src/aug.ts',
    'app/lib/use.ts:14 track': 'app/state/track.ts',
    'app/lib/re.ts:1 again': 'app/state/track.ts',
    'app/lib/re.ts:1 track': 'app/state/track.ts',
    'packages/help/src/index.ts:3 track': null,
    'packages/other/src/aug.ts:3 real': 'app/extra.ts',
  } };
  expect(run(prepared, 'without', { links: null, generated: true }), without, 'without links');
  expect(run(prepared, 'linked', { generated: true }), linked, 'with links');
  // Not a generated project: TypeScript decides, and the other package's block hides the file.
  expect(run(prepared, 'unscoped', {}), { 'app/main.ts:3 track': 'packages/help/src/modules.d.ts' }, 'own config');
  const table = { ...prepared.table, version: 1, generated: false };
  delete table.links;
  assert.equal(run(prepared, 'not-true', {}, null, JSON.stringify(table)).child.status, 2);
}

const named = {
  generated_project_scopes_ambient_modules: () => { ambientModules(); ambientWithoutPlainFile(); ambientInFoundFile(); },
  real_paths_are_looked_up_once: realPathsOnce,
  strict_pinned_producer: () => { rows(['G01', 'B01']); rootFallbackRuntime(); },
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
  manifest_paths_that_can_leave_the_member_refuse_links: memberPaths,
  ignore_lines_match_without_backtracking: ignoreLines,
  link_counts_only_if_every_install_place_gives_one_file: everyPlace,
  options_that_can_reach_the_link_by_path_refuse_it: optionPaths,
  deeply_nested_manifest_refuses_link: deepManifest,
  importer_outside_checkout_is_counted_without_its_folder: outsideImporter,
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
