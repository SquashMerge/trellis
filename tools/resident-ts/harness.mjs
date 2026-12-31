// The resident scip-typescript driver's equality harness (#1417; #1416 qualification).
//
// usage: node tools/resident-ts/harness.mjs --package <scip-typescript package dir>
//          --out <result.json> --scratch <dir> --corpus <name>=<dir>[:<steps.json>] ...
//
// For every corpus it copies the sources into a scratch server worktree (adding the generated
// tsconfig.json Trellis writes when there is none, and then running both drivers for a generated
// project (#2058), as Trellis does: "the CLI" below is then Trellis's batch driver around it),
// starts the driver Trellis compiles in, asks
// for a full emission and checks it equals the scip-typescript CLI byte for byte, document by
// document and in order. Then, for every step, it edits the worktree, asks the driver for a delta
// on its base and runs the CLI at the same revision. A delta passes when it would admit exactly
// the evidence a full run would (owner ruling 2026-12-02, #1485 and #1490), compared per document
// as Trellis admits it: the multiset of the document's claims, each by its content alone (an
// occurrence's range, enclosing range, symbol, roles and syntax kind; a symbol information's
// symbol, kind, display name and enclosing symbol; a relationship's endpoints and flags). Trellis
// reads a document's claims in canonical order, keys none by its position in the artifact, and a
// merged reference cites its claim by factDigest (#1490), so equal claim multisets admit equal
// evidence; presentation fields (documentation, signatures, diagnostics) never enter a fact:
// - every emitted document's claims equal the CLI's;
// - a re-emitted document the delta does not emit is absent from the CLI's output;
// - every other document's CLI claims at this revision equal the CLI's at the base (closed).
// A full emission (asked for or escalated) must equal the CLI's output file byte for byte, so in
// document order too, and becomes the base.
// Steps come from a JSON file or, without one, are generated from the corpus (`genericSteps`),
// and always include order-coupling probes. The result names no host path.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

export const HARNESS_VERSION = 4;
const DRIVER = fileURLToPath(new URL('../../src/producer/drivers/scip-typescript-resident.cjs', import.meta.url));
const BATCH_DRIVER = fileURLToPath(new URL('../../src/producer/drivers/scip-typescript-packages.cjs', import.meta.url));
const GENERATED_TABLE = { version: 1, producer: '0.4.0', members: [], candidates: [], configs: [], replaces: [], overlay: [], configsLeft: 256, generated: true };
const TSCONFIG = '{"compilerOptions":{"allowJs":true,"jsx":"preserve","target":"es2022","module":"commonjs"}}';
const SOURCE = /\.(?:[cm]?[jt]sx?)$/;

function parseArgs(argv) {
  const args = { corpora: [] };
  for (let at = 0; at < argv.length; at += 2) {
    const [flag, value] = [argv[at], argv[at + 1]];
    if (flag === '--package') args.package = value;
    else if (flag === '--out') args.out = value;
    else if (flag === '--scratch') args.scratch = value;
    else if (flag === '--corpus') {
      const [name, rest] = [value.slice(0, value.indexOf('=')), value.slice(value.indexOf('=') + 1)];
      const [dir, steps] = rest.split(':');
      args.corpora.push({ name, dir, steps });
    } else throw new Error(`unknown argument ${flag}`);
  }
  if (!args.package || !args.out || !args.scratch || !args.corpora.length) throw new Error('usage: see the header');
  return args;
}

function listFiles(dir) {
  if (fs.existsSync(path.join(dir, '.git'))) {
    return execFileSync('git', ['ls-files'], { cwd: dir, encoding: 'utf8' }).split('\n').filter(Boolean);
  }
  const walk = (prefix) =>
    fs.readdirSync(path.join(dir, prefix), { withFileTypes: true }).flatMap((entry) =>
      entry.isDirectory() ? (entry.name === 'node_modules' ? [] : walk(path.join(prefix, entry.name))) : [path.join(prefix, entry.name)],
    );
  return walk('');
}

/** Steps generated from a corpus: body-only and shape edits to a few modules, an early and a
 * late reader of a lib type literal and an object literal (the order-coupling probes), a revert
 * and a deletion. */
export function genericSteps(root, files) {
  const modules = files
    .filter((file) => /\.(?:ts|js|mjs|mts)$/.test(file) && !file.endsWith('.d.ts'))
    .filter((file) => /^\s*(?:export|import)\s/m.test(fs.readFileSync(path.join(root, file), 'utf8')))
    .sort()
    .slice(0, 3);
  const steps = [];
  modules.forEach((file, i) => {
    steps.push({ name: `body-only edit ${i}`, ops: [{ op: 'append', path: file, text: `\nfunction trellisProbeBody${i}() { return ${i}; }\n` }] });
    steps.push({ name: `exported object literal ${i}`, ops: [{ op: 'append', path: file, text: `\nexport const trellisProbeShape${i} = { first: ${i}, retries: 1 };\n` }] });
  });
  steps.push({
    name: 'order: an early file reads a lib type literal',
    ops: [{ op: 'write', path: '0-trellis-probe/early.ts', text: 'export const early = AbortSignal.timeout(1);\nexport const shape = { retries: 1, label: "x" };\n' }],
  });
  steps.push({
    name: 'order: a late reader of the early object literal',
    ops: [{ op: 'write', path: 'zzzz-trellis-probe/late.ts', text: 'import { shape } from "../0-trellis-probe/early";\nexport const late = shape.retries + Number(AbortSignal.timeout(2).aborted);\n' }],
  });
  steps.push({
    name: 'order: the early file stops reading it',
    ops: [{ op: 'replace', path: '0-trellis-probe/early.ts', from: 'export const early = AbortSignal.timeout(1);', to: 'export const early = 1;' }],
  });
  steps.push({
    name: 'order: the early object literal gains a property first',
    ops: [{ op: 'replace', path: '0-trellis-probe/early.ts', from: '{ retries: 1,', to: '{ zero: 0, retries: 1,' }],
  });
  modules.forEach((file, i) => {
    steps.push({ name: `revert ${i}`, ops: [{ op: 'restore', path: file }] });
  });
  steps.push({ name: 'delete the late reader', ops: [{ op: 'delete', path: 'zzzz-trellis-probe/late.ts' }] });
  return steps;
}

/** Per document, the bytes the artifact holds for it, in artifact order. */
function documentBytes(scip, file) {
  const index = scip.scip.Index.deserializeBinary(fs.readFileSync(file));
  return new Map(index.documents.map((d) => [d.relative_path, Buffer.from(d.serializeBinary()).toString('base64')]));
}

/** Per document, its claims as Trellis admits them: each by content, as a sorted multiset. */
function admittedClaims(scip, file) {
  const index = scip.scip.Index.deserializeBinary(fs.readFileSync(file));
  const out = new Map();
  for (const document of index.documents) {
    const claims = [];
    for (const o of document.occurrences) {
      claims.push(JSON.stringify(['occurrence', o.range, o.enclosing_range, o.symbol, o.symbol_roles, o.syntax_kind]));
    }
    for (const s of document.symbols) {
      claims.push(JSON.stringify(['symbol', s.symbol, s.kind, s.display_name, s.enclosing_symbol]));
      for (const r of s.relationships) {
        claims.push(JSON.stringify(['relationship', s.symbol, r.symbol, r.is_reference, r.is_implementation, r.is_type_definition, r.is_definition]));
      }
    }
    claims.sort();
    out.set(document.relative_path, claims.join('\n'));
  }
  return out;
}

/** The end of a failed run's log. Never throws: the failure it explains must be the one reported. */
function printTail(file) {
  let fd;
  try {
    fd = fs.openSync(file, 'r');
    const buffer = Buffer.alloc(16384);
    const start = Math.max(0, fs.fstatSync(fd).size - buffer.length);
    const text = buffer.toString('utf8', 0, fs.readSync(fd, buffer, 0, buffer.length, start));
    if (text) console.error(`--- the end of ${path.basename(file)}:\n${text.trimEnd().split('\n').slice(-60).join('\n')}`);
  } catch {
    // The log is a help, not a result.
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

async function runCorpus(args, corpus, scip) {
  const scratch = path.resolve(args.scratch, corpus.name);
  fs.rmSync(scratch, { recursive: true, force: true });
  const server = path.join(scratch, 'server');
  for (const dir of ['worktree', 'out', 'driver']) fs.mkdirSync(path.join(server, dir), { recursive: true });
  const worktree = path.join(server, 'worktree');
  const files = listFiles(corpus.dir);
  for (const file of files) {
    const from = path.join(corpus.dir, file);
    if (!fs.existsSync(from) || fs.lstatSync(from).isSymbolicLink()) continue;
    fs.mkdirSync(path.dirname(path.join(worktree, file)), { recursive: true });
    fs.copyFileSync(from, path.join(worktree, file));
  }
  const generated = !fs.existsSync(path.join(worktree, 'tsconfig.json')) && !fs.existsSync(path.join(worktree, 'jsconfig.json'));
  const table = path.join(scratch, 'table.json');
  if (generated) {
    fs.writeFileSync(path.join(worktree, 'tsconfig.json'), TSCONFIG);
    fs.writeFileSync(table, JSON.stringify(GENERATED_TABLE));
  }
  const root = fs.realpathSync(worktree);
  const originals = new Map();
  const steps = corpus.steps ? JSON.parse(fs.readFileSync(corpus.steps, 'utf8')) : genericSteps(root, files.filter((f) => SOURCE.test(f)));
  fs.copyFileSync(DRIVER, path.join(server, 'driver', path.basename(DRIVER)));
  const sha = crypto.createHash('sha256').update(fs.readFileSync(DRIVER)).digest('hex');
  const child = spawn(process.execPath, ['--max-old-space-size=6553', `../driver/${path.basename(DRIVER)}`, '--package', args.package, '--driver-sha256', sha, ...(generated ? ['--generated-project', 'true'] : [])], {
    cwd: root,
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  const lines = readline.createInterface({ input: child.stdout });
  const queue = [];
  const waiters = [];
  lines.on('line', (line) => (waiters.length ? waiters.shift()(line) : queue.push(line)));
  const next = () => new Promise((resolve) => (queue.length ? resolve(queue.shift()) : waiters.push(resolve)));
  let ids = 0;
  const projectRoot = new URL(`file://${root}`).toString();
  const call = async (request) => {
    const id = `u${++ids}`;
    const started = performance.now();
    child.stdin.write(`${JSON.stringify({ v: 1, id, output: `out/${id}.scip`, projectRoot, ...request })}\n`);
    const reply = JSON.parse(await next());
    reply.ms = performance.now() - started;
    reply.file = path.join(server, 'out', `${id}.scip`);
    return reply;
  };
  const cli = (name) => {
    const output = path.join(scratch, `${name}.scip`);
    const log = path.join(scratch, `${name}.log`);
    const fd = fs.openSync(log, 'w');
    const main = path.join(args.package, 'dist/src/main.js');
    const command = generated ? [BATCH_DRIVER, main, table, path.join(scratch, `${name}.report`)] : [main];
    try {
      execFileSync(process.execPath, ['--max-old-space-size=6553', ...command, 'index', '--output', output, '--no-progress-bar'], { cwd: root, stdio: ['ignore', fd, fd] });
    } catch (error) {
      printTail(log);
      throw error;
    } finally {
      fs.closeSync(fd);
    }
    return output;
  };
  const rss = () => {
    try {
      return Number(execFileSync('ps', ['-o', 'rss=', '-p', String(child.pid)], { encoding: 'utf8' }).trim()) * 1024;
    } catch {
      return null;
    }
  };
  const ready = JSON.parse(await next());
  const result = { corpus: corpus.name, generated, typescript: ready.typescript, scipTypescript: ready.scipTypescript, steps: [], failures: [] };
  const full0 = await call({ op: 'full', revision: 'r0' });
  const cli0 = cli('cli-r0');
  const ours = fs.readFileSync(full0.file);
  const theirs = fs.readFileSync(cli0);
  const resident0 = documentBytes(scip, full0.file);
  const cliDocs0 = documentBytes(scip, cli0);
  result.full = {
    documents: cliDocs0.size,
    equal: [...cliDocs0].filter(([p, b]) => resident0.get(p) === b).length,
    sameOrder: JSON.stringify([...resident0.keys()]) === JSON.stringify([...cliDocs0.keys()]),
    ms: Math.round(full0.ms),
    rssBytes: rss(),
    bytes: [ours.length, theirs.length],
    identical: ours.equals(theirs),
  };
  if (!result.full.identical || result.full.equal !== cliDocs0.size || resident0.size !== cliDocs0.size || !result.full.sameOrder) {
    result.failures.push('full emission is not the CLI output byte for byte');
  }
  let base = { revision: 'r0', evidence: admittedClaims(scip, cli0) };
  let current = 'r0';
  let revision = 0;
  for (const step of steps) {
    const changed = [], added = [], deleted = [];
    for (const op of step.ops) {
      const file = path.join(root, op.path);
      if (!originals.has(op.path) && fs.existsSync(file)) originals.set(op.path, fs.readFileSync(file));
      if (op.op === 'append') { fs.appendFileSync(file, op.text); changed.push(op.path); }
      else if (op.op === 'replace') {
        const text = fs.readFileSync(file, 'utf8');
        if (!text.includes(op.from)) throw new Error(`${corpus.name}/${step.name}: ${op.from} not in ${op.path}`);
        fs.writeFileSync(file, text.replace(op.from, op.to)); changed.push(op.path);
      } else if (op.op === 'restore') { fs.writeFileSync(file, originals.get(op.path)); changed.push(op.path); }
      else if (op.op === 'write') {
        const existed = fs.existsSync(file);
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(file, op.text); (existed ? changed : added).push(op.path);
      } else if (op.op === 'delete') { fs.rmSync(file); deleted.push(op.path); }
      else if (op.op === 'rename') { fs.renameSync(file, path.join(root, op.to)); deleted.push(op.path); added.push(op.to); }
      else throw new Error(`unknown op ${op.op}`);
    }
    const rev = `r${++revision}`;
    const reply = await call({ op: 'delta', from: current, revision: rev, base: base.revision, typescript: ready.typescript, changed, added, deleted });
    current = rev;
    const cliN = cli(`cli-${rev}`);
    const entry = { name: step.name, mode: reply.mode ?? reply.type, reason: reply.reason ?? null, ms: Math.round(reply.ms), rssBytes: rss(), failures: [] };
    if (step.mode && entry.mode !== step.mode) entry.failures.push(`the step is ${entry.mode}, not ${step.mode}`);
    if (reply.type !== 'done') entry.failures.push(`reply ${reply.type} ${reply.code ?? ''}`);
    else if (reply.mode === 'delta') {
      const out = admittedClaims(scip, reply.file);
      const now = admittedClaims(scip, cliN);
      const reemitted = new Set(reply.reemitted);
      entry.reemitted = reemitted.size;
      entry.emitted = reply.emitted.length;
      for (const [p, b] of out) if (now.get(p) !== b) entry.failures.push(`emitted ${p} would admit other evidence than the CLI's`);
      for (const p of reemitted) if (!out.has(p) && now.has(p)) entry.failures.push(`re-emitted ${p} is missing but the CLI emits it`);
      for (const p of new Set([...now.keys(), ...base.evidence.keys()])) {
        // A document deleted since the base is not part of a delta (#1416).
        if (!fs.existsSync(path.join(root, p))) continue;
        if (!reemitted.has(p) && now.get(p) !== base.evidence.get(p)) entry.failures.push(`open: ${p} changed since the base but was not re-emitted`);
      }
    } else {
      // Raw bytes: every document, and their order, as the CLI writes them.
      entry.identical = fs.readFileSync(reply.file).equals(fs.readFileSync(cliN));
      if (!entry.identical) entry.failures.push('full emission is not the CLI output byte for byte');
      base = { revision: rev, evidence: admittedClaims(scip, cliN) };
    }
    result.steps.push(entry);
    for (const failure of entry.failures) result.failures.push(`${step.name}: ${failure}`);
    console.error(`${corpus.name}: ${step.name}: ${entry.mode}${entry.reason ? ` (${entry.reason})` : ''} ${entry.ms} ms, ${entry.failures.length} failures`);
  }
  child.stdin.end();
  return result;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === fs.realpathSync(process.argv[1])) {
  const args = parseArgs(process.argv.slice(2));
  const scip = createRequire(path.join(args.package, 'dist/src/main.js'))('./scip');
  const corpora = [];
  for (const corpus of args.corpora) corpora.push(await runCorpus(args, corpus, scip));
  const steps = corpora.reduce((n, c) => n + c.steps.length, 0);
  const failures = corpora.reduce((n, c) => n + c.failures.length, 0);
  const result = {
    harnessVersion: HARNESS_VERSION,
    driverSha256: crypto.createHash('sha256').update(fs.readFileSync(DRIVER)).digest('hex'),
    typescriptVersion: corpora[0]?.typescript,
    scipTypescript: corpora[0]?.scipTypescript,
    corpora: corpora.map((c) => c.corpus),
    steps,
    result: failures === 0 ? 'passed' : 'failed',
    details: corpora,
  };
  fs.writeFileSync(args.out, `${JSON.stringify(result, null, 1)}\n`);
  console.error(`${result.result}: ${steps} steps, ${failures} failures`);
  process.exitCode = failures === 0 ? 0 : 1;
}
