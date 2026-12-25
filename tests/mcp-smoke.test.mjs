import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, mkdtempSync, writeFileSync, chmodSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {spawnSync} from 'node:child_process';
import {createRequire} from 'node:module';
import {dependencies, exercise, parseArgs, ready} from '../tools/mcp-smoke.mjs';

const require = createRequire(new URL('./mcp/package.json', import.meta.url));
const tools = JSON.parse(readFileSync(new URL('./fixtures/mcp/default-catalog-full.json', import.meta.url)));
const basis = {indexGeneration: '11111111-1111-1111-1111-111111111111', indexRevision: 1};
const rulesBasis = {...basis, indexRevision: 3};
const sid = `sid:v1:${'a'.repeat(32)}`;
const instance = {rule: '$layers', target: {path: 'src/main.rs'}, destination: {path: 'src/core.rs'}};
const nextCall = {tool: 'trellis_explore', arguments: {schemaVersion: 1, target: '$layers', kind: 'rule', instance, expectedBasis: rulesBasis}};
const rust = {language: 'rust', semantic: {producerId: 'rust-analyzer', available: true, freshness: 'fresh'}};
// Every call of the recipe, in order, by its step.
const steps = ['workspace', 'meaning', 'name', 'symbol', 'source', 'references', 'governance', 'rules', 'rule',
  'new_file', 'endpoints', 'metrics', 'structure', 'show'];
function stepOf(name, args) {
  if (name === 'trellis_show') return 'show';
  if (name === 'trellis_search') return args.match;
  if (args.kind === 'symbol') return args.aspects ? 'source' : 'symbol';
  if (args.kind === 'rule') return 'rule';
  if (args.kind === 'file' && args.aspects[0] === 'rules') return args.target === 'src/main.rs' ? 'governance' : 'new_file';
  return args.aspects?.[0] ?? 'workspace';
}
const section = rows => ({sections: [{rows, page: {offset: 0, nextOffset: null, total: rows.length}}]});
const promptName = 'trellis_propose_rules';
const promptResult = {description: 'proposal', messages: [{role: 'user', content: {type: 'text', text: 'SECRET prompt text'}}]};
function response(name, args = {}) {
  if (name === promptName) return structuredClone(promptResult);
  const step = stepOf(name, args);
  let data = section([]);
  if (step === 'workspace') data = section([
    {type: 'workspace_status', row: {indexState: 'ready', watcherDegraded: false}}, {type: 'language', row: rust}]);
  if (step === 'meaning') data = {hits: [], searchIndex: {state: 'complete', unavailableReason: null}};
  // `kind` and `symbolKind` are shared, so only `defaults` holds them.
  if (step === 'name') data = {defaults: {kind: 'symbol', symbolKind: 'function'}, hits: [{target: sid, path: 'src/main.rs'}]};
  // The compact form: the rows share their type, and only a row with evidence left out has a call.
  if (step === 'rules') {
    data = section([{row: {target: {path: 'src/a.rs'}}}, {row: {target: {path: 'src/b.rs'}, nextCall}}]);
    data.sections[0].meta = {defaults: {type: 'rule_instance', rule: '$layers'}};
  }
  if (step === 'show') data = {outcome: 'not_found', candidates: []};
  const evidence = name === 'trellis_explore' ? {basis} : {evidenceBasis: basis};
  return structuredClone({content: [{type: 'text', text: 'SECRET content must never be printed'}],
    structuredContent: {liveMarker: true, ...evidence, data}});
}
// Deliberately different live output schemas: the smoke must use advertised
// schemas, not load the checked-in catalog to validate server responses.
const liveTools = tools.map(tool => ({...tool, outputSchema: {
  type: 'object', required: ['liveMarker', 'data'], properties: {liveMarker: {const: true}, data: {type: 'object'}},
}}));
// The mock's first answer to each call of the recipe.
const responses = Object.fromEntries([
  ['workspace', 'trellis_explore', {}], ['meaning', 'trellis_search', {match: 'meaning'}],
  ['name', 'trellis_search', {match: 'name'}], ['rules', 'trellis_explore', {aspects: ['rules']}],
  ['show', 'trellis_show', {}],
].map(([step, name, args]) => [step, response(name, args)]));
for (const step of steps) responses[step] ??= response('trellis_explore', {aspects: ['structure']});
function clientFor(transform = (_, result) => result, promptTransform = result => result) {
  const calls = [];
  return {calls, async request(request) {
    const {name, arguments: args} = request.params;
    if (request.method === 'prompts/get') {
      calls.push({name, args, method: request.method});
      return promptTransform(response(name));
    }
    const step = stepOf(name, args);
    calls.push({name, step, args});
    return transform(step, response(name, args), args);
  }};
}
const called = (client, step) => client.calls.filter(call => call.step === step);

test('the three tools are exercised with discovered targets, one pin and the rule row\'s own next call', async () => {
  const client = clientFor();
  const report = await exercise(client, liveTools, '/fixture', 'fixtureMain');
  assert.equal(report.ok, true, JSON.stringify(report));
  assert.deepEqual(tools.map(tool => tool.name), ['trellis_explore', 'trellis_search', 'trellis_show']);
  assert.deepEqual(client.calls.slice(0, -1).map(call => call.step), steps);
  assert.deepEqual(report.results.slice(0, -1).map(row => row.step), steps);
  assert.deepEqual(client.calls.at(-1), {name: promptName, args: {}, method: 'prompts/get'});
  assert.equal(report.calls, steps.length);
  assert.equal(report.distinctToolsCalled, 3);
  const args = step => called(client, step)[0].args;
  const common = {schemaVersion: 1, workspace: '/fixture'};
  assert.deepEqual(args('workspace'), {...common, target: '.', kind: 'workspace', detail: 'full'});
  assert.deepEqual(args('symbol'), {...common, expectedBasis: basis, target: sid, kind: 'symbol', limit: 1});
  assert.deepEqual(args('references'), {...common, expectedBasis: basis, target: 'src/main.rs', kind: 'file',
    aspects: ['references'], limit: 1});
  assert.deepEqual(args('rule'), {...nextCall.arguments, workspace: '/fixture'});
  assert.deepEqual(args('new_file'), {...common, target: '.trellis-smoke/new.rs', kind: 'file', aspects: ['rules']});
  // A path no checkout indexes: the live smoke never moves the user's open viewers.
  assert.deepEqual(args('show'), {...common, expectedBasis: basis, target: '.trellis-smoke/absent', kind: 'file', line: 1});
  for (const step of steps.filter(step => !['workspace', 'rule', 'new_file'].includes(step))) {
    assert.deepEqual(args(step).expectedBasis, basis, step);
  }
  assert.ok(report.results.every(row => row.elapsedMs >= 0 && row.resultBytes > 0));
  assert.ok(!JSON.stringify(report).includes('SECRET'));
});

test('schema-valid typed failures remain failures and every catalog recipe is accounted for', async () => {
  const client = clientFor((name) => ({isError: true, content: [{type: 'text', text: 'SECRET'}], structuredContent: {
    schemaVersion: 1, requestId: 1, workspace: '/fixture', catchingUp: false,
    error: {code: 'deadline_exceeded', message: 'SECRET token', retryable: true, currentBasis: null, currentContentHash: null},
  }}));
  const report = await exercise(client, tools, '/fixture', 'main');
  assert.equal(report.ok, false);
  assert.equal(new Set(report.results.map(row => row.tool)).size, tools.length + 1);
  assert.ok(report.results.filter(row => row.reason === 'tool_error').length >= 5);
  assert.ok(report.results.filter(row => row.reason === 'tool_error').every(row => row.code === 'deadline_exceeded'));
  assert.ok(!JSON.stringify(report).includes('SECRET'));
});

test('live schema mismatches, thrown transport errors and lexical-only search fail without hiding unrelated calls', async () => {
  for (const mode of ['schema', 'transport', 'model']) {
    const client = clientFor((step, result) => {
      if (step === 'symbol' && mode === 'schema') delete result.structuredContent.liveMarker;
      if (step === 'symbol' && mode === 'transport') throw Error('SECRET token');
      if (step === 'meaning' && mode === 'model') result.structuredContent.data.searchIndex.unavailableReason = 'model_not_configured';
      return result;
    });
    const report = await exercise(client, liveTools, '/fixture', 'main');
    assert.equal(report.ok, false);
    const failed = report.results.filter(row => row.status === 'fail');
    assert.equal(failed.length, 1, JSON.stringify(report));
    assert.equal(failed[0].reason, {schema: 'output_schema_mismatch', transport: 'transport_error', model: 'missing_search_capability'}[mode]);
    assert.equal(client.calls.length, steps.length + 1);
    assert.ok(!JSON.stringify(report).includes('SECRET'));
  }
});

test('the smoke waits for the index and its vectors, and reports how long and for what', async () => {
  const index = (state, embedded, unavailableReason = null) =>
    ({data: section([{type: 'workspace_status', row: {searchIndex: {state, embedded, declarations: 9, unavailableReason}}}])});
  const failed = (code, retryable = true) => ({error: {code, retryable}});
  // A clock that each call moves by 5 s, and each wait by its length.
  const run = async (answers, options = {}) => {
    let time = 0;
    const said = [];
    const client = {callTool: async ({name}) => {
      // A search here would hide a slow first one from the smoke.
      assert.equal(name, 'trellis_explore');
      time += 5_000;
      const answer = answers.length > 1 ? answers.shift() : answers[0];
      if (answer instanceof Error) throw answer;
      return {structuredContent: answer};
    }};
    const wait = await ready(client, '/fixture', {now: () => time, log: line => said.push(line),
      sleep: async ms => { time += ms; }, ...options});
    return {said, ...wait};
  };
  const passing = ['deadline_exceeded', 'rebuild_in_progress', 'storage_busy'];
  assert.deepEqual(await run([failed('index_not_ready'), ...passing.map(code => failed(code)),
    index('unavailable', 0, 'matrix_not_resident'), index('building', null), index('building', 4), index('complete', 9)]), {
    said: ['index_not_ready', ...passing, 'matrix_not_resident', 'search_coverage_building, ? of 9',
      'search_coverage_building, 4 of 9'].map(reason => `waiting: ${reason}`),
    elapsedMs: 110_000, reasons: ['index_not_ready', ...passing, 'matrix_not_resident', 'search_coverage_building'],
  });
  // Nothing to wait for: ready, a failure that stays, no model, and a client that gives up.
  const ends = {elapsedMs: 5_000, said: []};
  assert.deepEqual(await run([index('complete', 9)]), {...ends, reasons: []});
  assert.deepEqual(await run([failed('invalid_request', false)]), {...ends, reasons: []});
  assert.deepEqual(await run([index('unavailable', 0, 'model_not_configured')]), {...ends, reasons: []});
  assert.deepEqual(await run([Object.assign(new Error('SECRET'), {code: -32001})]), {...ends, reasons: ['client_timeout']});
  // Vectors that stay unloaded or missing get three polls in a row, not the whole budget.
  for (const [answer, reason] of [[index('unavailable', 0, 'matrix_not_resident'), 'matrix_not_resident'],
    [index('partial', 4), 'search_coverage_partial']]) {
    assert.deepEqual(await run([answer]), {said: [`waiting: ${reason}`, `waiting: ${reason}`], elapsedMs: 35_000, reasons: [reason]});
    assert.equal((await run([answer, answer, index('building', 4), answer, answer, index('complete', 9)])).elapsedMs, 80_000);
  }
  // The calls count against the budget: three of them and two waits fill 35 s.
  const never = await run([failed('SECRET')], {budgetMs: 40_000});
  assert.deepEqual(never, {said: ['waiting: tool_error', 'waiting: tool_error'], elapsedMs: 35_000, reasons: ['tool_error']});
});

test('rules discovery pages until a row has its next call', async () => {
  const client = clientFor((step, result, args) => {
    if (step === 'rules') {
      const [only] = result.structuredContent.data.sections;
      only.page.nextOffset = args.offset ? null : 5;
      delete only.meta;
      only.rows = args.offset ? [{type: 'rule_test_only', row: {nextCall}}] : [{type: 'rule_unassigned', row: {}}];
    }
    return result;
  });
  const report = await exercise(client, liveTools, '/fixture', 'main');
  assert.equal(report.ok, true, JSON.stringify(report));
  assert.deepEqual(called(client, 'rules').map(call => call.args.offset), [undefined, 5]);
  assert.equal(called(client, 'rule').length, 1);
});

test('missing symbols, empty rules, a next call to an unlisted tool and unknown advertised tools are explicit failures, not fake calls', async () => {
  for (const [rows, reason] of [[[], 'missing_rule_instance'],
    [[{type: 'rule_instance', row: {nextCall: {...nextCall, tool: 'SECRET other tool'}}}], 'next_call_tool_unknown']]) {
    const client = clientFor((step, result) => {
      if (step === 'name') result.structuredContent.data.hits = [];
      if (step === 'rules') result.structuredContent.data.sections[0].rows = rows;
      return result;
    });
    const report = await exercise(client, [...liveTools, {...liveTools[0], name: 'SECRET unknown tool'}], '/fixture', 'main');
    assert.equal(report.ok, false);
    assert.equal(report.results.filter(row => row.reason === 'missing_callable_symbol').length, 4);
    assert.ok(report.results.some(row => row.reason === reason));
    assert.ok(report.results.some(row => row.reason === 'missing_tool_recipe'));
    assert.ok(!JSON.stringify(report).includes('SECRET'));
    assert.equal(called(client, 'rule').length, 0);
  }
});

test('installed-binary stdio entry point suppresses child stderr, tool text and exception text', () => {
  // The recipe's order is fixed, so the fixture answers the calls one after another, after the
  // Explore call that asks whether the index is ready.
  const temporary = mkdtempSync(join(tmpdir(), 'trellis-mcp-smoke-test-'));
  try {
    const binary = join(temporary, 'installed-trellis');
    const fixture = join(temporary, 'responses.json');
    writeFileSync(fixture, JSON.stringify({tools: liveTools, prompt: promptResult, responses: ['workspace', ...steps].map(step => responses[step])}));
    writeFileSync(binary, `#!/usr/bin/env node
const {createInterface} = require('node:readline');
const fixture = JSON.parse(require('node:fs').readFileSync(${JSON.stringify(fixture)}));
if (JSON.stringify(process.argv.slice(2)) !== JSON.stringify(['mcp','--workspace',${JSON.stringify(temporary)},'--full-output-schemas'])) process.exit(3);
let answered = 0;
process.stderr.write('SECRET token\\n');
createInterface({input: process.stdin}).on('line', line => {
 const request = JSON.parse(line);
 if (!('id' in request)) return;
 let result;
 if (request.method === 'initialize') result = {protocolVersion:'2025-11-25',capabilities:{tools:{},prompts:{}},serverInfo:{name:'fixture',version:'1'}};
 if (request.method === 'prompts/get') result = fixture.prompt;
 if (request.method === 'tools/list') result = {tools:fixture.tools};
 if (request.method === 'tools/call') result = fixture.responses[answered++];
 process.stdout.write(JSON.stringify({jsonrpc:'2.0',id:request.id,result})+'\\n');
});
`);
    chmodSync(binary, 0o755);
    const result = spawnSync(fileURLToPath(new URL('../tools/mcp-smoke', import.meta.url)), ['--binary', binary, '--workspace', temporary], {encoding: 'utf8', timeout: 20_000});
    assert.equal(result.status, 0, result.stdout + result.stderr);
    const report = JSON.parse(result.stdout);
    assert.equal(report.ok, true);
    assert.deepEqual(report.wait.reasons, []);
    assert.ok(report.wait.elapsedMs >= 0);
    assert.equal(report.results.length, steps.length + 1);
    assert.equal(report.results.at(-1).tool, promptName);
    assert.equal(report.results.at(-1).status, 'pass');
    for (const loads of Object.values(report.loadAverage)) {
      assert.equal(loads.length, 3);
      assert.ok(loads.every(value => Number.isFinite(value) && value >= 0));
    }
    assert.equal(result.stderr, '');
    assert.ok(!result.stdout.includes('SECRET'));
  } finally { rmSync(temporary, {recursive: true, force: true}); }
});


test('known unavailable capabilities fail while watcher degradation does not', async () => {
  for (const mode of ['search_unavailable', 'search_building', 'semantic_missing', 'semantic_stale', 'indexing', 'watcher']) {
    const client = clientFor((step, result) => {
      const {data} = result.structuredContent;
      if (step === 'meaning' && mode.startsWith('search_')) data.searchIndex.state = mode === 'search_building' ? 'building' : 'unavailable';
      if (step === 'workspace') {
        const [status, language] = data.sections[0].rows.map(item => item.row);
        if (mode === 'semantic_missing') language.semantic.available = false;
        if (mode === 'semantic_stale') language.semantic.freshness = 'stale';
        if (mode === 'indexing') status.indexState = 'indexing';
        if (mode === 'watcher') status.watcherDegraded = true;
      }
      return result;
    });
    const report = await exercise(client, liveTools, '/fixture', 'main');
    assert.equal(report.ok, mode === 'watcher', `${mode}: ${JSON.stringify(report)}`);
    assert.equal(report.catalogTools, tools.length);
    assert.equal(report.distinctToolsCalled, tools.length);
    assert.equal(report.blockedTools, 0);
    assert.equal(report.calls, steps.length);
    if (mode === 'watcher') assert.equal(report.results[0].watcherDegraded, true);
    if (mode === 'search_building') {
      assert.equal(report.results.find(row => row.step === 'meaning').reason, 'search_coverage_building');
    }
  }
});

test('an arbitrary error code advertised in the live schema never reaches the report', async () => {
  const secretTools = liveTools.map(tool => ({...tool, outputSchema: {...tool.outputSchema,
    $defs: {SecretCode: {enum: ['SECRET_TOKEN']}}}}));
  const client = clientFor((step, result) => {
    if (step === 'symbol') result.structuredContent.error = {code: 'SECRET_TOKEN'};
    return result;
  });
  const report = await exercise(client, secretTools, '/fixture', 'main');
  assert.equal(report.ok, false);
  assert.equal(report.results.find(row => row.reason === 'tool_error').code, 'other');
  assert.ok(!JSON.stringify(report).includes('SECRET_TOKEN'));
});

test('the probe prefers a callable in a configured language', async () => {
  const other = `sid:v1:${'b'.repeat(32)}`;
  const client = clientFor((step, result) => {
    const {data} = result.structuredContent;
    if (step === 'workspace') {
      data.sections[0].rows.push({type: 'language', row: {language: 'python', semantic: {producerId: null, available: false, freshness: 'unavailable'}}});
    }
    if (step === 'name') {
      data.hits.unshift({target: `sid:v1:${'c'.repeat(32)}`, symbolKind: 'struct', path: 'src/main.rs'}, {target: other, path: 'tools/main.py'});
    }
    return result;
  });
  const report = await exercise(client, liveTools, '/fixture', 'main');
  assert.equal(report.ok, true, JSON.stringify(report));
  assert.equal(called(client, 'symbol')[0].args.target, sid);
  assert.deepEqual(report.semanticCapabilities.find(row => row.language === 'python'), {language: 'python', status: 'not_configured'});
});

test('each language reports its selected producer as ready, unavailable or not configured', async () => {
  for (const [semantic, status] of [
    [{producerId: 'scip-typescript', available: true, freshness: 'fresh'}, 'ready'],
    [{producerId: 'scip-typescript', available: false, freshness: 'stale'}, 'unavailable'],
    [{producerId: null, available: false, freshness: 'unavailable'}, 'not_configured'],
  ]) {
    for (const language of ['javascript', 'typescript']) {
      const client = clientFor((step, result) => {
        if (step === 'workspace') result.structuredContent.data.sections[0].rows.push({type: 'language', row: {language, semantic}});
        return result;
      });
      const report = await exercise(client, liveTools, '/fixture', 'main');
      assert.equal(report.ok, status !== 'unavailable', JSON.stringify(report));
      assert.deepEqual(report.semanticCapabilities.map(row => row.language),
        ['java', 'rust', 'python', 'javascript', 'typescript']);
      assert.equal(report.semanticCapabilities.find(row => row.language === language).status, status);
      assert.equal(report.results.some(row => row.reason === 'missing_semantic_capability'), status === 'unavailable');
    }
  }
});

test('CLI requires explicit absolute installed binary and checkout', () => {
  assert.deepEqual(parseArgs(['--binary', '/installed/trellis', '--workspace', '/fixture']), {binary: '/installed/trellis', workspace: '/fixture', query: 'main'});
  assert.throws(() => parseArgs(['--binary', 'trellis', '--workspace', '/fixture']));
  assert.throws(() => parseArgs(['--workspace', '/fixture']));
});

test('the proposal prompt fails on a protocol error, an oversized frame or a missing message, with only bounded codes', async () => {
  for (const [mode, reason, code] of [
    ['too_large_error', 'prompt_error', 'response_too_large'],
    ['secret_error', 'prompt_error', 'other'],
    ['oversized', 'response_too_large', undefined],
    ['empty', 'prompt_shape_invalid', undefined],
  ]) {
    const client = clientFor(undefined, result => {
      if (mode.endsWith('_error')) {
        throw Object.assign(new Error('SECRET message'), {code: -32603,
          data: {code: mode === 'too_large_error' ? 'response_too_large' : 'SECRET_CODE'}});
      }
      if (mode === 'oversized') result.messages[0].content.text = `SECRET ${'x'.repeat(65_536)}`;
      if (mode === 'empty') result.messages = [];
      return result;
    });
    const report = await exercise(client, liveTools, '/fixture', 'main');
    assert.equal(report.ok, false, mode);
    const failed = report.results.filter(row => row.status === 'fail');
    assert.deepEqual(failed.map(row => [row.tool, row.kind, row.reason, row.code]),
      [[promptName, 'prompt', reason, code]], mode);
    assert.ok(!JSON.stringify(report).includes('SECRET'));
  }
});

// #798: a typed `building` answer is read again after `retryAfterMs`, then passes.
function building() {
  return {isError: true, content: [{type: 'text', text: 'SECRET'}], structuredContent: {
    schemaVersion: 1, requestId: 1, workspace: '/fixture', catchingUp: false,
    error: {code: 'building', message: 'SECRET', retryable: true, currentBasis: basis, currentContentHash: null,
      progress: {phase: 'measuring', completed: 3, total: 9}, retryAfterMs: 7},
  }};
}
const buildingSteps = ['references', 'rules', 'endpoints'];
// Explore's checked-in schema plus the live success branch, so a building answer is validated
// against the real `Failure` branch and the mock success still passes.
const buildingTools = liveTools.map(tool => {
  if (tool.name !== 'trellis_explore') return tool;
  const real = tools.find(entry => entry.name === tool.name).outputSchema;
  const {$schema, ...live} = tool.outputSchema;
  return {...tool, outputSchema: {...real, oneOf: [...real.oneOf, live]}};
});

test('architecture sections and the prompt that answer building are retried until they answer', async () => {
  const left = new Map([...buildingSteps, promptName].map(name => [name, 2]));
  const take = name => left.get(name) > 0 && left.set(name, left.get(name) - 1);
  const client = clientFor((step, result) => take(step) ? building() : result, result => {
    if (take(promptName)) throw Object.assign(Error('SECRET'), {code: -32603, data: building().structuredContent.error});
    return result;
  });
  const slept = [];
  const report = await exercise(client, buildingTools, '/fixture', 'main', {...dependencies(), sleep: async ms => { slept.push(ms); }});
  assert.equal(report.ok, true, JSON.stringify(report));
  for (const name of [...buildingSteps, promptName]) {
    assert.equal(report.results.find(row => (row.step ?? row.tool) === name).buildingRetries, 2, name);
    assert.equal(client.calls.filter(call => (call.step ?? call.name) === name).length, 3, name);
  }
  assert.deepEqual(slept, Array(8).fill(7));
  assert.ok(!JSON.stringify(report).includes('SECRET'));
});

test('a malformed building answer fails the call even when a retry would pass', async () => {
  for (const damage of [
    error => { delete error.progress; },
    error => { error.currentBasis = null; },
    error => { error.currentContentHash = 'a'.repeat(64); },
  ]) {
    let first = true;
    const client = clientFor((step, result) => {
      if (step !== 'rules' || !first) return result;
      first = false;
      const reply = building();
      damage(reply.structuredContent.error);
      return reply;
    });
    const report = await exercise(client, buildingTools, '/fixture', 'main', {...dependencies(), sleep: async () => {}});
    const row = report.results.find(item => item.step === 'rules');
    assert.equal(row.reason, 'output_schema_mismatch', JSON.stringify(row));
    assert.equal(called(client, 'rules').length, 1);
  }
});

// A fake clock the smoke reads, a client that advances it per request, and a watchdog: after
// five requests the mock answers normally, so a smoke that ignores the budget still ends at
// once and fails on the request count instead of hanging.
function budgetHarness({requestMs, sleep}) {
  const clock = {now: 0};
  const starts = {tool: [], prompt: []};
  const timeouts = [];
  const watchdog = 5;
  const client = clientFor(
    (step, result) => step === 'rules' && starts.tool.length <= watchdog ? building() : result,
    result => {
      if (starts.prompt.length <= watchdog) {
        throw Object.assign(Error('SECRET'), {code: -32603, data: building().structuredContent.error});
      }
      return result;
    });
  const request = client.request;
  client.request = async (req, schema, options) => {
    const path = req.method === 'prompts/get' ? 'prompt' : stepOf(req.params.name, req.params.arguments) === 'rules' ? 'tool' : null;
    if (path) {
      starts[path].push(clock.now);
      if (path === 'tool' && options) timeouts.push(options.timeout);
      clock.now += requestMs;
    }
    return request(req, schema, options);
  };
  const deps = {...dependencies(), buildingBudgetMs: 10_000, now: () => clock.now,
    sleep: async ms => { clock.now += sleep(ms); }};
  return {client, starts, timeouts, deps};
}

test('no building retry starts once its wait would end past the budget', async () => {
  const {client, starts, timeouts, deps} = budgetHarness({requestMs: 4_000, sleep: ms => ms});
  const report = await exercise(client, buildingTools, '/fixture', 'main', deps);
  const row = report.results.find(item => item.step === 'rules');
  assert.deepEqual([row.reason, row.code], ['tool_error', 'building']);
  // Requests start at 0, 4007 and 8014; a fourth would start at 12021, past 10000.
  assert.deepEqual(starts.tool, [0, 4_007, 8_014]);
  assert.deepEqual(timeouts, [5_993, 1_986]);
  assert.equal(row.buildingRetries, 2);
  const prompt = report.results.find(item => item.tool === promptName);
  assert.deepEqual([prompt.reason, prompt.code], ['prompt_error', 'building']);
  assert.deepEqual(starts.prompt, [0, 4_007, 8_014].map(at => at + starts.prompt[0]));
});

test('a retry wait that wakes past the budget sends nothing more', async () => {
  // The wait fits when it starts (4000 + 7 < 10000), but the timer wakes at 10007.
  const {client, starts, deps} = budgetHarness({requestMs: 4_000, sleep: ms => ms + 6_000});
  const report = await exercise(client, buildingTools, '/fixture', 'main', deps);
  const row = report.results.find(item => item.step === 'rules');
  assert.deepEqual([row.reason, row.code], ['tool_error', 'building']);
  assert.equal(starts.tool.length, 1, `tool requests started at ${starts.tool}`);
  assert.equal(row.buildingRetries, undefined);
  const prompt = report.results.find(item => item.tool === promptName);
  assert.deepEqual([prompt.reason, prompt.code], ['prompt_error', 'building']);
  assert.equal(starts.prompt.length, 1, `prompt requests started at ${starts.prompt}`);
  assert.equal(prompt.buildingRetries, undefined);
  assert.ok(!JSON.stringify(report).includes('SECRET'));
});

test('a building answer that outlasts the retry budget stays a typed failure', async () => {
  const client = clientFor((step, result) => step === 'rules' ? building() : result);
  const report = await exercise(client, buildingTools, '/fixture', 'main', {...dependencies(), sleep: async () => {}, buildingBudgetMs: 0});
  assert.equal(report.ok, false);
  const failed = report.results.filter(row => row.status === 'fail');
  assert.deepEqual(failed.map(row => [row.step, row.reason, row.code]),
    [['rules', 'tool_error', 'building'], ['rule', 'missing_rule_instance', undefined]]);
  assert.equal(called(client, 'rules').length, 1);
});
