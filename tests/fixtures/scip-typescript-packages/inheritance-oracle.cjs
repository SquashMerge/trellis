'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createRequire } = require('node:module');

const [packageDirectory, scratch] = process.argv.slice(2);
assert.ok(packageDirectory && scratch, 'expected verified package and scratch directories');
assert.equal(process.env.HOME, path.join(scratch, 'home'));
for (const name of [
  'TRELLIS_SEARCH_MODEL',
  'TRELLIS_SEARCH_BACKEND',
  'TRELLIS_INDEX_DIAGNOSTICS',
]) {
  assert.equal(process.env[name], undefined, `${name} must not reach the oracle`);
}

const manifest = JSON.parse(fs.readFileSync(path.join(packageDirectory, 'package.json'), 'utf8'));
assert.equal(manifest.name, '@sourcegraph/scip-typescript');
assert.equal(manifest.version, '0.4.0');
const producerRequire = createRequire(path.join(packageDirectory, 'package.json'));
const ts = producerRequire('typescript');
assert.equal(producerRequire('typescript/package.json').version, '5.9.3');
assert.equal(ts.version, '5.9.3');

if (process.argv[4] === '--complete-package-overlay') {
  completePackageOverlay();
  return;
}

function relative(view, filename) {
  assert.equal(typeof filename, 'string', 'TypeScript must retain the option origin');
  assert.ok(path.isAbsolute(filename), `expected absolute TypeScript path: ${filename}`);
  const result = path.relative(view, filename).split(path.sep).join('/');
  assert.ok(result !== '..' && !result.startsWith('../'), 'fixture path escaped its view');
  return result || '.';
}

function snapshot(name) {
  const view = path.join(scratch, name);
  const configPath = path.join(view, 'packages/a/tsconfig.json');
  const read = ts.readConfigFile(configPath, ts.sys.readFile);
  assert.equal(read.error, undefined, `${name}: readConfigFile failed`);
  const parsed = ts.parseJsonConfigFileContent(
    read.config,
    ts.sys,
    path.dirname(configPath),
    undefined,
    configPath,
  );
  assert.deepEqual(
    parsed.errors.map((error) => ({
      code: error.code,
      message: ts.flattenDiagnosticMessageText(error.messageText, '\n'),
    })),
    [],
    `${name}: config parsing must succeed before comparing semantics`,
  );
  const shared = ts.resolveModuleName(
    '@shared/value',
    path.join(view, 'packages/a/types/public.d.ts'),
    parsed.options,
    ts.sys,
  ).resolvedModule;
  assert.ok(shared, `${name}: the inherited relative paths target must resolve`);
  return {
    roots: parsed.fileNames.map((filename) => relative(view, filename)).sort(),
    baseUrl: relative(view, parsed.options.baseUrl),
    paths: parsed.options.paths,
    pathsBasePath: relative(view, parsed.options.pathsBasePath),
    sharedTarget: relative(view, shared.resolvedFileName),
  };
}

const original = snapshot('original');
const widened = snapshot('widened');
const prepared = snapshot('prepared');
const originalRoots = ['packages/a/types/public.d.ts'];
assert.deepEqual(original.roots, originalRoots, 'the unwidened package must see only its declarations');
assert.ok(widened.roots.includes('packages/a/src/extra.ts'), 'the widened control must expose the leak');
assert.notDeepEqual(widened.roots, original.roots, 'the control must differ before testing preparation');
for (const [name, view] of Object.entries({ original, widened, prepared })) {
  assert.equal(view.baseUrl, 'config', `${name}: baseUrl retains its root-config origin`);
  assert.deepEqual(view.paths, { '@shared/*': ['../shared/*'] }, `${name}: paths are unchanged`);
  assert.equal(view.pathsBasePath, '.', `${name}: paths retain their root-config origin`);
  assert.equal(view.sharedTarget, 'shared/value.ts', `${name}: the relative target is unchanged`);
}
console.log(JSON.stringify({
  marker: 'C16_ORACLE_CONTROLS_VERIFIED',
  producer: manifest.version,
  typescript: ts.version,
  original,
  widened,
  prepared,
}));
assert.deepEqual(
  prepared,
  original,
  'C16_ORACLE_PREPARED_MATCHES_ORIGINAL: preparation must restore the unwidened TypeScript view',
);

function completePackageOverlay() {
  const fixtures = JSON.parse(fs.readFileSync(path.join(scratch, 'complete-overlay-cases.json'), 'utf8'));
  assert.deepEqual(fixtures.map((fixture) => fixture.name), ['nested', 'child-first']);
  const results = [];
  for (const fixture of fixtures) {
    const directory = (name) => path.join(scratch, fixture.name, name, 'worktree');
    const parse = (name, config) => {
      const view = directory(name);
      const configPath = path.join(view, config);
      const read = ts.readConfigFile(configPath, ts.sys.readFile);
      assert.equal(read.error, undefined, `${fixture.name}/${name}: config read`);
      const parsed = ts.parseJsonConfigFileContent(
        read.config, ts.sys, path.dirname(configPath), undefined, configPath,
      );
      assert.deepEqual(
        parsed.errors.map((error) => ({
          code: error.code,
          message: ts.flattenDiagnosticMessageText(error.messageText, '\n'),
        })),
        [],
        `${fixture.name}/${name}: config parsing must succeed`,
      );
      return { parsed, roots: parsed.fileNames.map((filename) => relative(view, filename)).sort() };
    };
    const child = (name) => {
      const view = directory(name);
      const { parsed, roots } = parse(name, fixture.childConfig);
      const shared = ts.resolveModuleName(
        '@shared/value', path.join(view, fixture.types), parsed.options, ts.sys,
      ).resolvedModule;
      assert.ok(shared, `${fixture.name}/${name}: inherited paths must resolve`);
      return {
        roots,
        baseUrl: relative(view, parsed.options.baseUrl),
        paths: parsed.options.paths,
        pathsBasePath: relative(view, parsed.options.pathsBasePath),
        sharedTarget: relative(view, shared.resolvedFileName),
      };
    };
    const originalChild = child('original');
    const widenedChild = child('widened');
    const preparedChild = child('prepared');
    assert.deepEqual(originalChild.roots, [fixture.types], 'original child has only its declarations');
    assert.ok(widenedChild.roots.includes(fixture.leak), 'removing only the protective copy must expose widening');
    assert.notDeepEqual(widenedChild.roots, originalChild.roots, 'the complete-overlay control must differ');
    for (const view of [originalChild, widenedChild, preparedChild]) {
      assert.equal(view.baseUrl, `${fixture.origin}/config`);
      assert.deepEqual(view.paths, { '@shared/*': ['../shared/*'] });
      assert.equal(view.pathsBasePath, fixture.origin);
      assert.equal(view.sharedTarget, `${fixture.origin}/shared/value.ts`);
    }
    const originalParent = parse('original', fixture.parentConfig);
    const preparedParent = parse('prepared', fixture.parentConfig);
    assert.ok(originalParent.roots.includes(fixture.entry));
    assert.ok(!originalParent.roots.includes(fixture.entryExtra));
    assert.ok(preparedParent.roots.includes(fixture.entry));
    assert.ok(preparedParent.roots.includes(fixture.entryExtra), 'the package keeps its own entry widening');
    for (const name of ['widened', 'prepared']) {
      assert.deepEqual(parse(name, 'tsconfig.json').roots, parse('original', 'tsconfig.json').roots);
      for (const file of ['tsconfig.json', 'root.ts', 'package.json']) {
        assert.deepEqual(
          fs.readFileSync(path.join(directory(name), file)),
          fs.readFileSync(path.join(directory('original'), file)),
          'authored bytes must not change',
        );
      }
    }
    console.log(JSON.stringify({
      marker: 'PLANNER_1_CONTROLS_VERIFIED',
      case: fixture.name,
      producer: manifest.version,
      typescript: ts.version,
      originalChild,
      widenedChild,
      preparedChild,
    }));
    assert.deepEqual(
      preparedChild,
      originalChild,
      'PLANNER_1_COMPLETE_OVERLAY_ROOTS_MATCH: every member must retain its unwidened TypeScript view',
    );
    results.push(fixture.name);
  }
  console.log(JSON.stringify({
    marker: 'PLANNER_1_COMPLETE_OVERLAY_ROOTS_MATCH',
    producer: manifest.version,
    typescript: ts.version,
    executed: results.length,
    cases: results,
  }));
}
