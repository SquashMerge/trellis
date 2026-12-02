'use strict';
// Trellis's resident scip-typescript driver (#1417). Trellis compiles this file in, writes it into
// a resident server's directory and pins its SHA-256 (build.rs). It loads the pinned
// @sourcegraph/scip-typescript package's own FileIndexer, Packages, Input and scip modules, and
// the TypeScript that package's main.js resolves, and nothing else but node: built-ins. It never
// requires anything from the worktree, runs no child process and loads no tsconfig plugin.
//
// Protocol: one NDJSON request at a time on stdin, one NDJSON reply on stdout. stdout carries
// only protocol lines; everything else goes to stderr. End of input exits 0; a malformed or
// oversized request, or an internal failure, writes one `error` reply and exits non-zero.
//
// - ready: written once the modules are loaded.
// - full: emit every document of the project at `revision`, as `scip-typescript index` does.
// - delta: move from `from` to `revision` and re-emit only the documents whose output can differ
//   from the base revision's full output (the dependents rule), or escalate to a full emission.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const util = require('node:util');
const { createRequire } = require('node:module');

const PROTOCOL = 1;
const MAX_LINE = 1024 * 1024;
const MAX_HISTORY = 64;
const OUTPUT = /^out\/[A-Za-z0-9_-]{1,64}\.scip$/;

// Only protocol lines reach stdout.
for (const name of ['log', 'info', 'debug', 'warn', 'error', 'trace']) {
  console[name] = (...args) => writeAll(2, `${util.format(...args)}\n`);
}

function writeAll(fd, text) {
  const bytes = Buffer.from(text, 'utf8');
  let at = 0;
  while (at < bytes.length) {
    try {
      at += fs.writeSync(fd, bytes, at, bytes.length - at);
    } catch (error) {
      if (error.code !== 'EAGAIN') throw error;
      pause();
    }
  }
}

function pause() {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 5);
}

function send(reply) {
  writeAll(1, `${JSON.stringify({ v: PROTOCOL, ...reply })}\n`);
}

class ProtocolError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

function fail(id, code, message) {
  try {
    send({ id, type: 'error', code, message: String(message).slice(0, 4096) });
  } finally {
    process.exit(2);
  }
}

function sha256(bytes) {
  return crypto.createHash('sha256').update(bytes).digest('hex');
}

function parseArgs(argv) {
  const args = {};
  for (let at = 0; at < argv.length; at += 2) {
    const [flag, value] = [argv[at], argv[at + 1]];
    if (value === undefined) fail(null, 'arguments', `missing value for ${flag}`);
    if (flag === '--package') args.package = value;
    else if (flag === '--driver-sha256') args.driverSha256 = value;
    else fail(null, 'arguments', `unknown argument ${flag}`);
  }
  if (!args.package || !args.driverSha256) fail(null, 'arguments', 'missing --package or --driver-sha256');
  return args;
}

const args = parseArgs(process.argv.slice(2));
const driverSha256 = sha256(fs.readFileSync(__filename));
if (driverSha256 !== args.driverSha256) fail(null, 'driver', 'driver bytes do not match --driver-sha256');

let ts, FileIndexer, Packages, Input, scip, maxFileByteSize, scipVersion;
try {
  const load = createRequire(path.join(args.package, 'dist', 'src', 'main.js'));
  ts = load('typescript');
  ({ FileIndexer } = load('./FileIndexer'));
  ({ Packages } = load('./Packages'));
  ({ Input } = load('./Input'));
  scip = load('./scip');
  maxFileByteSize = load('./parseHumanByteSizeIntoNumber').parseHumanByteSizeIntoNumber('1mb');
  scipVersion = load('../package.json').version;
} catch (error) {
  fail(null, 'modules', error && error.message);
}

// The CLI's project root and working directory: the worktree the server runs in.
const cwd = process.cwd();
const serverDir = path.dirname(cwd);

// --- Project, as scip-typescript's main.js reads it ---

function defaultCompilerOptions(file) {
  return path.basename(file) === 'jsconfig.json'
    ? { allowJs: true, maxNodeModuleJsDepth: 2, allowSyntheticDefaultImports: true, skipLibCheck: true, noEmit: true }
    : {};
}

function loadConfigFile(file) {
  const absolute = path.resolve(file);
  const read = ts.readConfigFile(absolute, (p) => ts.sys.readFile(p));
  if (read.error) throw new ProtocolError('config', ts.flattenDiagnosticMessageText(read.error.messageText, '\n'));
  const config = read.config;
  if (config.compilerOptions !== undefined) {
    config.compilerOptions = { ...config.compilerOptions, ...defaultCompilerOptions(file) };
  }
  const result = ts.parseJsonConfigFileContent(config, ts.sys, path.dirname(absolute));
  const errors = result.errors.filter((error) => error.code !== 18003);
  if (errors.length > 0) {
    console.log(ts.formatDiagnostics(errors, ts.createCompilerHost({})));
    return undefined;
  }
  return result;
}

function loadProject() {
  let config = ts.parseCommandLine(['-p', cwd], (relative) => path.resolve(cwd, relative));
  if (config.options.project) {
    const projectPath = path.resolve(config.options.project);
    const file = ts.sys.directoryExists(projectPath) ? path.join(projectPath, 'tsconfig.json') : projectPath;
    if (!ts.sys.fileExists(file)) throw new ProtocolError('config', 'missing tsconfig.json');
    const loaded = loadConfigFile(file);
    if (loaded !== undefined) config = loaded;
  }
  if ((config.projectReferences || []).length > 0) {
    throw new ProtocolError('projectReferences', 'project references are not supported');
  }
  if (config.fileNames.length === 0) throw new ProtocolError('noFiles', 'no indexable files');
  return config;
}

// --- Server state ---

// `null` until the first full emission, and again after a failed one.
let state = null;

function newState(revision) {
  const config = loadProject();
  const s = {
    config,
    fileNames: config.fileNames,
    fileSet: new Set(config.fileNames),
    versions: new Map(),
    invalidate: false,
    revision,
    // revision X -> A_X, the union of the step sets from X to `revision` (at most MAX_HISTORY).
    history: new Map([[revision, new Set()]]),
    packages: new Packages(cwd),
  };
  const host = {
    getScriptFileNames: () => s.fileNames,
    getScriptVersion: (file) => String(s.versions.get(file) ?? 0),
    // A text snapshot has no change range, so every edit parses a new source file and the
    // previous program's source files stay intact until the step is decided.
    getScriptSnapshot: (file) => {
      const text = ts.sys.readFile(file);
      return text === undefined ? undefined : ts.ScriptSnapshot.fromString(text);
    },
    getCurrentDirectory: () => cwd,
    getCompilationSettings: () => s.config.options,
    getProjectReferences: () => s.config.projectReferences,
    getDefaultLibFileName: (options) => ts.getDefaultLibFilePath(options),
    useCaseSensitiveFileNames: () => ts.sys.useCaseSensitiveFileNames,
    getNewLine: () => ts.sys.newLine,
    fileExists: ts.sys.fileExists,
    readFile: ts.sys.readFile,
    readDirectory: ts.sys.readDirectory,
    directoryExists: ts.sys.directoryExists,
    getDirectories: ts.sys.getDirectories,
    realpath: ts.sys.realpath,
    // Set for a step that adds or deletes a file: every module resolution is redone, as a
    // fresh program at the new revision would do it.
    hasInvalidatedResolutions: () => s.invalidate,
  };
  s.ls = ts.createLanguageService(host, ts.createDocumentRegistry());
  return s;
}

// --- Emission ---

function relative(file) {
  return path.relative(cwd, file);
}

function outputPath(request) {
  return path.join(serverDir, request.output);
}

/** Write what the CLI writes: the metadata Index, then one Index per document with occurrences,
 * in program order, restricted to `only` when given. Returns the emitted relative paths. */
function emit(program, only, request) {
  const checker = program.getTypeChecker();
  const options = { cwd, projectRoot: cwd, maxFileByteSizeNumber: maxFileByteSize };
  const symbolCache = new Map();
  const hasConstructor = new Map();
  const fd = fs.openSync(outputPath(request), 'w', 0o600);
  const emitted = [];
  try {
    const metadata = new scip.scip.Index({
      metadata: new scip.scip.Metadata({
        project_root: request.projectRoot,
        text_document_encoding: scip.scip.TextEncoding.UTF8,
        tool_info: new scip.scip.ToolInfo({ name: 'scip-typescript', version: scipVersion, arguments: [] }),
      }),
    });
    fs.writeSync(fd, metadata.serializeBinary());
    for (const sourceFile of program.getSourceFiles()) {
      if (!state.fileSet.has(sourceFile.fileName)) continue;
      if (only && !only.has(sourceFile.fileName)) continue;
      const document = new scip.scip.Document({ relative_path: relative(sourceFile.fileName), occurrences: [] });
      const input = new Input(sourceFile.fileName, sourceFile.getText());
      const visitor = new FileIndexer(checker, options, input, document, symbolCache, hasConstructor, state.packages, sourceFile);
      try {
        visitor.index();
      } catch (error) {
        console.error(`unexpected error indexing project root '${cwd}'`, error);
      }
      if (visitor.document.occurrences.length > 0) {
        fs.writeSync(fd, new scip.scip.Index({ documents: [visitor.document] }).serializeBinary());
        emitted.push(document.relative_path);
      }
    }
  } finally {
    fs.closeSync(fd);
  }
  return emitted;
}

function full(request, reason) {
  // Drop the old program before building the new one.
  state = null;
  const next = newState(request.revision);
  state = next;
  const emitted = emit(state.ls.getProgram(), null, request);
  if (emitted.length === 0) {
    state = null;
    throw new ProtocolError('noFiles', 'no files got indexed');
  }
  const reply = { id: request.id, type: 'done', mode: 'full', typescript: ts.version, emitted };
  if (reason) reply.reason = reason;
  send(reply);
}

// --- The dependents rule ---

function containsOnlyAmbientModules(sourceFile) {
  return sourceFile.statements.every((statement) => ts.isModuleWithStringLiteralName(statement));
}

/** TypeScript's `isFileAffectingGlobalScope` (BuilderState). */
function affectsGlobalScope(sourceFile) {
  const augmentsGlobal = (sourceFile.moduleAugmentations || []).some((name) => ts.isGlobalScopeAugmentation(name.parent));
  return augmentsGlobal || (!ts.isExternalOrCommonJsModule(sourceFile) && !ts.isJsonSourceFile(sourceFile) && !containsOnlyAmbientModules(sourceFile));
}

/** A module augmentation merges declarations into the module it names, so that module's own
 * output can change although it references nothing that changed. The reference graph cannot
 * bound that, so a step that adds, removes or edits one is escalated. */
function augmentsModule(sourceFile) {
  return (sourceFile.moduleAugmentations || []).some((name) => ts.isStringLiteral(name));
}

/** TypeScript's builder signature: a forced declaration-only emit of `sourceFile`, with its
 * declaration diagnostics (BuilderState.computeDtsSignature). */
function shape(program, sourceFile) {
  if (sourceFile.isDeclarationFile) return `dts:${sha256(sourceFile.text)}`;
  let signature;
  ts.BuilderState.computeDtsSignature(program, sourceFile, undefined, { createHash: sha256 }, (value) => {
    signature = value;
  });
  return signature ?? `text:${sha256(sourceFile.text)}`;
}

/** `file -> files it references`, by TypeScript's `getReferencedFiles` rules: imports, import()
 * and JSDoc import types, triple-slash and type-reference directives, module augmentations, and
 * ambient modules declared in more than one file. */
function referenceGraph(program) {
  const checker = program.getTypeChecker();
  const graph = new Map();
  const multiAmbient = checker.getAmbientModules().filter((module) => module.declarations && module.declarations.length > 1);
  for (const sourceFile of program.getSourceFiles()) {
    const targets = new Set();
    const addSymbol = (symbol, own) => {
      for (const declaration of (symbol && symbol.declarations) || []) {
        const file = ts.getSourceFileOfNode(declaration);
        if (file && (!own || file !== sourceFile)) targets.add(file.fileName);
      }
    };
    for (const name of sourceFile.imports || []) addSymbol(checker.getSymbolAtLocation(name), false);
    const directory = path.dirname(sourceFile.fileName);
    for (const reference of sourceFile.referencedFiles || []) {
      const redirect = program.getRedirectFromSourceFile && program.getRedirectFromSourceFile(reference.fileName);
      targets.add(path.resolve(directory, (redirect && redirect.outputDts) || reference.fileName));
    }
    program.forEachResolvedTypeReferenceDirective(({ resolvedTypeReferenceDirective }) => {
      if (resolvedTypeReferenceDirective && resolvedTypeReferenceDirective.resolvedFileName) {
        targets.add(path.resolve(directory, resolvedTypeReferenceDirective.resolvedFileName));
      }
    }, sourceFile);
    for (const name of sourceFile.moduleAugmentations || []) {
      if (ts.isStringLiteral(name)) addSymbol(checker.getSymbolAtLocation(name), true);
    }
    for (const module of multiAmbient) addSymbol(module, true);
    graph.set(sourceFile.fileName, targets);
  }
  return graph;
}

/** Every file that reaches one of `roots` through `graph`, transitively. */
function reverseClosure(graph, roots, into) {
  const referencedBy = new Map();
  for (const [file, targets] of graph) {
    for (const target of targets) {
      if (!referencedBy.has(target)) referencedBy.set(target, []);
      referencedBy.get(target).push(file);
    }
  }
  const queue = [...roots];
  const seen = new Set(roots);
  while (queue.length > 0) {
    for (const file of referencedBy.get(queue.pop()) || []) {
      if (!seen.has(file)) {
        seen.add(file);
        into.add(file);
        queue.push(file);
      }
    }
  }
}

class Escalation extends Error {}

function delta(request) {
  if (state === null || state.revision !== request.from) {
    send({ id: request.id, type: 'stateMismatch', revision: state ? state.revision : null });
    return;
  }
  if (request.typescript !== ts.version) return full(request, 'typescript version');
  try {
    const { reemitted, emitted } = step(request);
    send({ id: request.id, type: 'done', mode: 'delta', typescript: ts.version, reemitted, emitted });
  } catch (error) {
    if (!(error instanceof Escalation)) throw error;
    full(request, error.message);
  }
}

function step(request) {
  const absolute = (file) => path.resolve(cwd, file);
  const changed = request.changed.map(absolute);
  const added = request.added.map(absolute);
  const deleted = request.deleted.map(absolute);
  const touched = [...changed, ...added, ...deleted];
  const oldProgram = state.ls.getProgram();
  for (const file of touched) state.versions.set(file, (state.versions.get(file) ?? 0) + 1);
  const structural = added.length > 0 || deleted.length > 0;
  if (structural) {
    const config = loadProject();
    state.config = config;
    state.fileNames = config.fileNames;
    state.fileSet = new Set(config.fileNames);
    state.invalidate = true;
  }
  let program;
  try {
    program = state.ls.getProgram();
  } finally {
    state.invalidate = false;
  }
  // The step is applied; whatever is decided now, the server is at `revision`.
  state.revision = request.revision;
  const roots = new Set([...added, ...deleted]);
  for (const file of touched) {
    const before = oldProgram.getSourceFile(file);
    const after = program.getSourceFile(file);
    if ((before && augmentsModule(before)) || (after && augmentsModule(after))) {
      throw new Escalation('module augmentation');
    }
    const globalBefore = before && affectsGlobalScope(before);
    const globalAfter = after && affectsGlobalScope(after);
    if (globalBefore || globalAfter) {
      // Only a global script that stays one, with the same shape, keeps the step a delta.
      if (!(globalBefore && globalAfter && shape(oldProgram, before) === shape(program, after))) {
        throw new Escalation('global scope');
      }
      continue;
    }
    if (before && after && shape(oldProgram, before) === shape(program, after)) continue;
    roots.add(file);
  }
  const stepSet = new Set(touched);
  if (roots.size > 0) {
    reverseClosure(referenceGraph(oldProgram), roots, stepSet);
    reverseClosure(referenceGraph(program), roots, stepSet);
  }
  for (const affected of state.history.values()) for (const file of stepSet) affected.add(file);
  state.history.delete(request.revision);
  state.history.set(request.revision, new Set());
  while (state.history.size > MAX_HISTORY) state.history.delete(state.history.keys().next().value);
  const base = state.history.get(request.base);
  if (base === undefined) throw new Escalation('unknown base');
  const present = [...base].filter((file) => ts.sys.fileExists(file));
  if (state.fileNames.every((file) => base.has(file))) throw new Escalation('everything affected');
  const only = new Set(present.filter((file) => state.fileSet.has(file)));
  const emitted = only.size > 0 ? emit(program, only, request) : [];
  if (emitted.length === 0) throw new Escalation('empty delta');
  return { reemitted: present.map(relative).sort(), emitted };
}

// --- Requests ---

function relativePaths(value) {
  return (
    Array.isArray(value) &&
    value.every((item) => typeof item === 'string' && item.length > 0 && !path.isAbsolute(item) && !item.split('/').includes('..'))
  );
}

function parse(line) {
  let request;
  try {
    request = JSON.parse(line);
  } catch {
    throw new ProtocolError('request', 'malformed request');
  }
  const text = (value) => typeof value === 'string' && value.length > 0 && value.length <= 4096;
  const valid =
    request !== null &&
    typeof request === 'object' &&
    request.v === PROTOCOL &&
    text(request.id) &&
    text(request.revision) &&
    typeof request.output === 'string' &&
    OUTPUT.test(request.output) &&
    text(request.projectRoot) &&
    (request.op === 'full' ||
      (request.op === 'delta' &&
        text(request.from) &&
        text(request.base) &&
        text(request.typescript) &&
        relativePaths(request.changed) &&
        relativePaths(request.added) &&
        relativePaths(request.deleted)));
  if (!valid) throw new ProtocolError('request', 'invalid request');
  return request;
}

function handle(line) {
  let request = null;
  try {
    request = parse(line);
    if (request.op === 'full') full(request);
    else delta(request);
  } catch (error) {
    const code = error instanceof ProtocolError ? error.code : 'internal';
    fail(request && request.id, code, (error && error.stack) || error);
  }
}

send({ type: 'ready', driverSha256, scipTypescript: scipVersion, typescript: ts.version, node: process.version });

// Read stdin synchronously: one request is handled at a time, and end of input exits 0.
const chunk = Buffer.alloc(64 * 1024);
let pending = Buffer.alloc(0);
for (;;) {
  let read;
  try {
    read = fs.readSync(0, chunk, 0, chunk.length, null);
  } catch (error) {
    if (error.code === 'EAGAIN') {
      pause();
      continue;
    }
    if (error.code === 'EOF') break;
    throw error;
  }
  if (read === 0) break;
  pending = Buffer.concat([pending, chunk.subarray(0, read)]);
  for (let end = pending.indexOf(10); end >= 0; end = pending.indexOf(10)) {
    if (end > MAX_LINE) fail(null, 'request', 'request line over 1 MiB');
    const line = pending.subarray(0, end).toString('utf8');
    pending = pending.subarray(end + 1);
    if (line.trim().length > 0) handle(line);
  }
  if (pending.length > MAX_LINE) fail(null, 'request', 'request line over 1 MiB');
}
process.exit(0);
