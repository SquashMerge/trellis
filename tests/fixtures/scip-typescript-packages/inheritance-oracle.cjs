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
