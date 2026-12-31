import {createRequire} from 'node:module';
import {isAbsolute, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {access, constants} from 'node:fs/promises';
import {loadavg} from 'node:os';

const require = createRequire(new URL('../tests/mcp/package.json', import.meta.url));
const explore = 'trellis_explore';
const search = 'trellis_search';
const show = 'trellis_show';
const names = [explore, search, show];
// The proposal prompt keeps its name (#770).
const promptName = 'trellis_propose_rules';
const callableKinds = new Set(['function', 'method', 'constructor']);
// A search hit has a path and no language (#1744), so its file name decides which language a
// probe reads. An unknown extension only loses its preference.
const extensions = {java: 'java', rs: 'rust', py: 'python', js: 'javascript', mjs: 'javascript',
  cjs: 'javascript', jsx: 'javascript', ts: 'typescript', tsx: 'typescript'};
const failureCodes = new Set(['invalid_request', 'range_too_large', 'unsupported_encoding',
  'revision_conflict', 'index_not_ready', 'not_found', 'too_many_requests', 'deadline_exceeded',
  'rebuild_in_progress', 'root_changed', 'store_unavailable', 'workspace_selection_failed',
  'checkout_capacity', 'daemon_unavailable', 'daemon_stopping', 'outcome_unknown',
  'input_bounds_exceeded',
  'invalid_rules',
  'rules_not_found', 'bounded_work', 'response_too_large', 'storage_busy', 'building']);
const modelReasons = new Set(['model_not_configured', 'model_load_failed', 'vector_budget_exceeded']);
// #798: an architecture section answers the typed `building` while the daemon computes the
// revision. The smoke reads again after `retryAfterMs`, for at most this long per call.
const buildingBudgetMs = 60_000;
const defaultSleep = ms => new Promise(done => setTimeout(done, ms));
function retryAfter(error) {
  const ms = error?.retryAfterMs;
  return Number.isSafeInteger(ms) && ms >= 0 ? Math.min(ms, 5_000) : 250;
}

// The sections' rows of a type. A compact section states a type that its rows share once, in
// `meta.defaults`.
function rowsOf(answer, type) {
  return (answer?.data?.sections ?? []).flatMap(section => (section.rows ?? [])
    .filter(item => (item.type ?? section.meta?.defaults?.type) === type).map(item => item.row));
}

export function dependencies() {
  return {
    Client: require('@modelcontextprotocol/sdk/client/index.js').Client,
    StdioClientTransport: require('@modelcontextprotocol/sdk/client/stdio.js').StdioClientTransport,
    CallToolResultSchema: require('@modelcontextprotocol/sdk/types.js').CallToolResultSchema,
    GetPromptResultSchema: require('@modelcontextprotocol/sdk/types.js').GetPromptResultSchema,
    Ajv2020: require('ajv/dist/2020.js').default,
  };
}

// What a wait can end, or null: a retryable error, or vectors still being built or loaded.
function notReady(error, index) {
  if (error) return error.retryable === true ? (failureCodes.has(error.code) ? error.code : 'tool_error') : null;
  if (index?.state === 'building') return 'search_coverage_building';
  return stuck(index);
}

// Vectors that aren't loaded, or missing with no job running. Either can pass, and either can
// stay, for example at a memory limit, so the wait gives them three polls in a row.
function stuck(index) {
  if (index?.unavailableReason === 'matrix_not_resident') return index.unavailableReason;
  return index?.state === 'partial' ? 'search_coverage_partial' : null;
}

// Waits until the checkout has its index and all its search vectors, or for `budgetMs`, calls
// included. Says on stderr what it waits for; the report has the wait's length and every reason once.
// It asks Explore, which counts the vectors, and never search: a first search would load the
// model, and one that is too slow is a failure that the smoke has to see.
export async function ready(client, workspace, {sleep = defaultSleep, log = console.error,
  now = () => performance.now(), budgetMs = 3_600_000} = {}) {
  const started = now();
  const reasons = new Set();
  let stuckPolls = 0;
  for (;;) {
    let next = null;
    let index;
    try {
      const answer = (await client.callTool({name: explore, arguments: {schemaVersion: 1, workspace,
        target: '.', kind: 'workspace', aspects: ['declaration'], detail: 'full'}})).structuredContent;
      index = rowsOf(answer, 'workspace_status')[0]?.searchIndex;
      next = notReady(answer?.error, index);
    } catch (error) { reasons.add(error?.code === -32001 ? 'client_timeout' : 'tool_error'); }
    if (next) reasons.add(next);
    stuckPolls = stuck(index) ? stuckPolls + 1 : 0;
    if (!next || stuckPolls === 3 || now() - started + 10_000 > budgetMs) break;
    log(`waiting: ${next}${next === 'search_coverage_building' ? `, ${index.embedded ?? '?'} of ${index.declarations}` : ''}`);
    await sleep(10_000);
  }
  return {elapsedMs: Math.round(now() - started), reasons: [...reasons]};
}

// Only closed local labels reach the report. Never print repository values,
// server messages, validator errors, exceptions, or the child's stderr.
export async function exercise(client, tools, workspace, query, deps = dependencies()) {
  const ajv = new deps.Ajv2020({strict: false, allErrors: true});
  const sleep = deps.sleep ?? defaultSleep;
  const buildingBudget = deps.buildingBudgetMs ?? buildingBudgetMs;
  const now = deps.now ?? (() => performance.now());
  // A retry starts only if its wait ends inside the budget, and its request is bounded by
  // what is left, so a call that answers building never runs past the budget.
  function retryFits(started, delay) {
    return now() - started + delay < buildingBudget;
  }
  // A timer can wake later than asked: after the wait, a retry starts only with budget left.
  const exhausted = started => now() - started >= buildingBudget;
  const remaining = started => ({timeout: Math.max(1, Math.floor(buildingBudget - (now() - started)))});
  const results = [];
  let calls = 0;
  const called = new Set();
  const catalog = new Map();
  for (const tool of tools) {
    const toolName = names.includes(tool.name) ? tool.name : 'unknown_tool';
    if (catalog.has(tool.name)) {
      results.push({tool: toolName, status: 'fail', reason: 'duplicate_catalog_tool'});
      continue;
    }
    try {
      if (!tool.inputSchema || !tool.outputSchema) throw new Error();
      catalog.set(tool.name, {
        input: ajv.compile(tool.inputSchema), output: ajv.compile(tool.outputSchema),
      });
    } catch {
      catalog.set(tool.name, null);
      results.push({tool: toolName, status: 'fail', reason: 'catalog_schema_invalid'});
    }
    if (toolName === 'unknown_tool') {
      results.push({tool: toolName, status: 'fail', reason: 'missing_tool_recipe'});
    }
  }
  for (const name of names) {
    if (!catalog.has(name)) results.push({tool: name, status: 'fail', reason: 'missing_catalog_tool'});
  }
  function missing(step, reason) {
    if (catalog.get(explore)) results.push({tool: explore, step, status: 'fail', reason, elapsedMs: 0});
  }
  // `step` is a closed local label: which of the recipe's calls the row reports.
  async function call(name, step, args) {
    const schema = catalog.get(name);
    if (!schema) return null;
    const input = {schemaVersion: 1, workspace, ...args};
    const started = now();
    const row = {tool: name, step, status: 'fail', reason: 'transport_error', elapsedMs: 0};
    results.push(row);
    try {
      if (!schema.input(input)) {
        row.reason = 'input_schema_mismatch';
        return null;
      }
      // request() leaves output validation here, so even isError results are checked.
      calls += 1;
      called.add(name);
      let result;
      for (;;) {
        result = await client.request({method: 'tools/call', params: {name, arguments: input}},
          deps.CallToolResultSchema, ...(row.buildingRetries ? [remaining(started)] : []));
        // #798: a building answer is checked like any other before the retry decision, so a
        // malformed or oversized one fails even when a later attempt would pass.
        if (!schema.output(result.structuredContent)) break;
        if (Buffer.byteLength(JSON.stringify(result)) > 65_536) break;
        const error = result.structuredContent?.error;
        if (error?.code !== 'building' || !retryFits(started, retryAfter(error))) break;
        await sleep(retryAfter(error));
        // The last building answer stands as the typed failure; nothing more is sent.
        if (exhausted(started)) break;
        row.buildingRetries = (row.buildingRetries ?? 0) + 1;
      }
      row.resultBytes = Buffer.byteLength(JSON.stringify(result));
      const value = result.structuredContent;
      if (!schema.output(value)) {
        row.reason = 'output_schema_mismatch';
        return null;
      }
      if (value.error) {
        row.reason = 'tool_error';
        row.code = failureCodes.has(value.error.code) ? value.error.code : 'other';
        return null;
      }
      if (result.isError) {
        row.reason = 'mcp_error';
        return null;
      }
      if (row.resultBytes > 65_536) {
        row.reason = 'response_too_large';
        return null;
      }
      row.status = 'pass';
      delete row.reason;
      if (step === 'workspace') {
        const status = rowsOf(value, 'workspace_status')[0];
        row.watcherDegraded = status?.watcherDegraded === true;
        if (status?.indexState !== 'ready') {
          row.status = 'fail';
          row.reason = 'workspace_not_ready';
        }
      }
      const index = name === search ? value.data.searchIndex : undefined;
      if (step === 'meaning' && index?.state !== 'complete' || modelReasons.has(index?.unavailableReason)) {
        row.status = 'fail';
        row.reason = index?.state === 'building' || index?.state === 'partial'
          ? 'search_coverage_building' : 'missing_search_capability';
        if (modelReasons.has(index?.unavailableReason)) {
          row.reason = 'missing_search_capability';
          row.code = index.unavailableReason;
        }
      }
      return value;
    } catch (error) {
      // SDK timeout code, not an untrusted exception string.
      if (error?.code === -32001) row.reason = 'client_timeout';
      return null;
    } finally {
      row.elapsedMs = Math.round((now() - started) * 100) / 100;
    }
  }
  // #770: the no-argument proposal prompt must fit the frame on a real checkout.
  async function prompt() {
    const started = now();
    const row = {tool: promptName, kind: 'prompt', status: 'fail', reason: 'transport_error', elapsedMs: 0};
    results.push(row);
    try {
      let result;
      for (;;) {
        try {
          result = await client.request({method: 'prompts/get', params: {name: promptName, arguments: {}}},
            deps.GetPromptResultSchema, ...(row.buildingRetries ? [remaining(started)] : []));
          break;
        } catch (error) {
          if (error?.code !== -32603 || error.data?.code !== 'building'
            || !retryFits(started, retryAfter(error.data))) throw error;
          await sleep(retryAfter(error.data));
          if (exhausted(started)) throw error;
          row.buildingRetries = (row.buildingRetries ?? 0) + 1;
        }
      }
      row.resultBytes = Buffer.byteLength(JSON.stringify(result));
      if (typeof result.messages?.[0]?.content?.text !== 'string') {
        row.reason = 'prompt_shape_invalid';
      } else if (row.resultBytes > 65_536) {
        row.reason = 'response_too_large';
      } else {
        row.status = 'pass';
        delete row.reason;
      }
    } catch (error) {
      if (error?.code === -32001) row.reason = 'client_timeout';
      if (error?.code === -32603) {
        row.reason = 'prompt_error';
        const code = error.data?.code;
        row.code = failureCodes.has(code) ? code : 'other';
      }
    } finally {
      row.elapsedMs = Math.round((now() - started) * 100) / 100;
    }
  }
  const workspaceTarget = {target: '.', kind: 'workspace'};
  // Full detail: a compact language row leaves out its `producerId` (#1852).
  const described = await call(explore, 'workspace', {...workspaceTarget, detail: 'full'});
  const pin = described?.basis ? {expectedBasis: described.basis} : {};
  const languages = rowsOf(described, 'language');
  const semanticCapabilities = ['java', 'rust', 'python', 'javascript', 'typescript'].map(language => {
    const semantic = languages.find(row => row.language === language)?.semantic;
    const ready = semantic?.available && semantic.freshness === 'fresh';
    return {language, status: !semantic?.producerId ? 'not_configured' : ready ? 'ready' : 'unavailable'};
  });
  if (semanticCapabilities.some(row => row.status === 'unavailable')) {
    results.push({tool: explore, step: 'workspace', status: 'fail', reason: 'missing_semantic_capability', elapsedMs: 0});
  }
  await call(search, 'meaning', {...pin, query, match: 'meaning', limit: 1});
  const found = await call(search, 'name', {...pin, query, match: 'name', limit: 20});
  const callables = (found?.data?.hits ?? [])
    // A hit whose target is a lookup key can leave its path out (#2103).
    .map(hit => ({path: hit.target.split('::')[0], ...found.data.defaults, ...hit}))
    .filter(hit => callableKinds.has(hit.symbolKind));
  const configured = hit => semanticCapabilities.some(row => row.status !== 'not_configured'
    && row.language === extensions[hit.path?.split('.').at(-1)]);
  const symbol = callables.find(configured) ?? callables[0];
  if (symbol) {
    const selected = {...pin, target: symbol.target, kind: 'symbol'};
    await call(explore, 'symbol', {...selected, limit: 1});
    await call(explore, 'source', {...selected, aspects: ['source'], limit: 5});
    const file = {...pin, target: symbol.path, kind: 'file'};
    await call(explore, 'references', {...file, aspects: ['references'], limit: 1});
    await call(explore, 'governance', {...file, aspects: ['rules'], limit: 1});
  } else {
    for (const step of ['symbol', 'source', 'references', 'governance']) missing(step, 'missing_callable_symbol');
  }
  const rules = {...pin, ...workspaceTarget, aspects: ['rules'], limit: 5};
  let checked = await call(explore, 'rules', rules);
  let next;
  let offset = 0;
  while (checked) {
    next = [...rowsOf(checked, 'rule_instance'), ...rowsOf(checked, 'rule_test_only')]
      .find(row => row.nextCall)?.nextCall;
    if (next) break;
    const nextOffset = checked.data.sections?.[0]?.page?.nextOffset ?? null;
    if (nextOffset === null) break;
    if (!Number.isSafeInteger(nextOffset) || nextOffset <= offset) {
      missing('rule', 'invalid_page_progress');
      return {ok: false, results};
    }
    offset = nextOffset;
    checked = await call(explore, 'rules', {...rules, offset});
  }
  // The answer's own next call, unchanged: it must be one this server lists.
  if (!next) missing('rule', 'missing_rule_instance');
  else if (next.tool !== explore) missing('rule', 'next_call_tool_unknown');
  else await call(explore, 'rule', next.arguments);
  // #1376: a file that does not exist yet has its rules too.
  await call(explore, 'new_file', {target: '.trellis-smoke/new.rs', kind: 'file', aspects: ['rules']});
  // #851: one page of endpoints; a checkout with fewer than two apps answers none.
  await call(explore, 'endpoints', {...pin, ...workspaceTarget, aspects: ['endpoints'], limit: 5});
  await call(explore, 'metrics', {...pin, ...workspaceTarget, aspects: ['metrics'], metric: 'cognitive', limit: 5});
  await call(explore, 'structure', {...pin, target: '.', kind: 'directory', aspects: ['structure'], limit: 5});
  // #818: a path no checkout indexes, so the live smoke never moves the user's open viewers;
  // `not_found` is a typed answer, so the call still passes.
  await call(show, 'show', {...pin, target: '.trellis-smoke/absent', kind: 'file', line: 1});
  await prompt();
  return {ok: results.length > 0 && results.every(row => row.status === 'pass'),
    catalogTools: tools.length, calls, distinctToolsCalled: called.size, semanticCapabilities,
    blockedTools: [...catalog.keys()].filter(name => !called.has(name)).length, results};
}

export function parseArgs(args) {
  const options = {query: 'main'};
  for (let i = 0; i < args.length; i += 2) {
    const flag = args[i];
    if (!['--binary', '--workspace', '--query'].includes(flag) || !args[i + 1] || options[flag.slice(2)] !== undefined && flag !== '--query') {
      throw new Error('usage');
    }
    options[flag.slice(2)] = args[i + 1];
  }
  if (!isAbsolute(options.binary ?? '') || !isAbsolute(options.workspace ?? '')) throw new Error('usage');
  return options;
}

export async function main(args) {
  let options;
  try {
    options = parseArgs(args);
    await access(options.binary, constants.X_OK);
    await access(options.workspace, constants.R_OK);
  } catch {
    console.log(JSON.stringify({ok: false, reason: 'usage', usage: 'tools/mcp-smoke --binary /absolute/installed/trellis --workspace /absolute/checkout [--query callable-name]'}));
    return 2;
  }
  let deps;
  try { deps = dependencies(); } catch {
    console.log(JSON.stringify({ok: false, reason: 'dependencies_missing', setup: 'npm ci --prefix tests/mcp --ignore-scripts'}));
    return 2;
  }
  const client = new deps.Client({name: 'trellis-installed-smoke', version: '1.0.0'}, {capabilities: {}});
  const transport = new deps.StdioClientTransport({
    // #1590: validate answers against the full, closed schemas, not the default envelopes.
    command: options.binary, args: ['mcp', '--workspace', options.workspace, '--full-output-schemas'],
    cwd: options.workspace, env: {...process.env}, stderr: 'ignore',
  });
  let report;
  let waited = null;
  const started = performance.now();
  const loadBefore = loadavg();
  try {
    await client.connect(transport);
    const tools = [];
    let cursor;
    const seen = new Set();
    do {
      const page = await client.listTools(cursor ? {cursor} : {});
      tools.push(...page.tools);
      cursor = page.nextCursor;
      if (cursor && seen.has(cursor)) throw new Error();
      seen.add(cursor);
    } while (cursor);
    waited = await ready(client, options.workspace);
    report = await exercise(client, tools, options.workspace, options.query, deps);
  } catch {
    report = {ok: false, reason: 'connection_or_catalog_error'};
  } finally {
    try { await client.close(); } catch {
      report = {...report, ok: false, reason: 'close_error'};
    }
  }
  report.wait = waited;
  report.elapsedMs = Math.round((performance.now() - started) * 100) / 100;
  report.loadAverage = {before: loadBefore, after: loadavg()};
  console.log(JSON.stringify(report, null, 2));
  return report.ok ? 0 : 1;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
