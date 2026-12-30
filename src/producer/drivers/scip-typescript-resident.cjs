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
//   from the base revision's full output (the dependents rule, extended by order replay), or
//   escalate to a full emission.
//
// Order replay. scip-typescript names an anonymous type-literal member or an object-literal
// property with the counter of the document that first reaches it, and caches that name for the
// rest of the run (FileIndexer's shared symbol table). A document's output therefore depends on
// what earlier documents, in program order, read and filled in that cache. The driver records,
// per document, every read and fill of the shared table. A step replays those records in program
// order against a cache rebuilt as the CLI would build it: a document outside the dependents set
// whose recorded reads still see the same values keeps its output and contributes its recorded
// fills; any other document is indexed again at its position, and the cascade continues. Past
// the replay cap the step escalates to a full emission.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const util = require('node:util');
const { createRequire } = require('node:module');

const PROTOCOL = 1;
const MAX_LINE = 1024 * 1024;
const MAX_HISTORY = 64;
// The replay cap is a quarter of the project's documents, and never below this (order replay).
const REPLAY_CAP_FLOOR = 64;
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
    else if (flag === '--generated-project') args.generated = value === 'true';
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
  if (args.generated) {
    // The plan passes the argument only for these versions.
    if (ts.version !== '5.9.3' || scipVersion !== '0.4.0') throw new Error('--generated-project requires scip-typescript 0.4.0 and TypeScript 5.9.3');
    hideAmbientMarks(FileIndexer);
  }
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

// --- Ambient modules of a generated project (#2058); both scip-typescript drivers hold this part ---
// One generated project holds the whole checkout, so a block `declare module 'x'` of one package
// applies to every file, and the checker prefers it to the file that an import finds. The checker
// asks for ambient modules only by names that aren't relative. So an import that must not get the
// block carries a relative-looking name while the checker lives, and `getResolvedModule` answers
// for that name. Creating the checker already merges the augmentations of other modules into them,
// by the names the imports have then. So the program must not have a checker yet, and may have
// only one. `ts.createProgram` makes none; a language service does before it returns the program.
// This relies on internals of the pinned TypeScript.
const AMBIENT_MARK = /^\.\/trellis-ambient:(file|none):/;

/** Give each import of an ambient module's exact name the block, the file it finds, or nothing.
 * The program must not have a checker yet. Returns the decisions, and the renamed literals as
 * [literal, name, marked name]. */
function scopeAmbientModules(ts, program, root) {
  const packages = new Map();
  const packageOf = (dir) => {
    if (!packages.has(dir)) {
      packages.set(dir, dir === root || dir === path.dirname(dir) || fs.existsSync(path.join(dir, 'package.json'))
        ? dir : packageOf(path.dirname(dir)));
    }
    return packages.get(dir);
  };
  // If a package is installed twice, TypeScript stands a redirect in for the second copy of a file.
  // It shares the first copy's nodes and is never bound.
  const target = (source) => source?.redirectInfo?.redirectTarget ?? source;
  const sources = program.getSourceFiles().filter((source) => target(source) === source);
  const blocks = new Map();
  for (const source of sources) {
    // `ambientModuleNames` lists only the blocks of declaration files.
    if (ts.isExternalModule(source)) continue;
    const declared = source.statements.filter(ts.isModuleWithStringLiteralName);
    if (!declared.length) continue;
    // Only binding shows whether a JavaScript file is a CommonJS module, whose blocks don't count.
    // The checker would bind it the same way, and doesn't bind it again.
    if (ts.isSourceFileJS(source)) ts.bindSourceFile(source, program.getCompilerOptions());
    if (ts.isExternalOrCommonJsModule(source)) continue;
    for (const { name } of declared) {
      // TypeScript refuses a block with a relative name, and never uses it.
      if (ts.isExternalModuleNameRelative(name.text)) continue;
      if (!blocks.has(name.text)) blocks.set(name.text, { owners: new Set(), files: new Set() });
      const block = blocks.get(name.text);
      block.owners.add(packageOf(path.dirname(source.fileName)));
      block.files.add(source);
    }
  }
  const decisions = new Map();
  const marked = [];
  if (!blocks.size) return { decisions, marked };
  const resolve = program.getResolvedModule;
  // A file without a symbol ends the lookup. If nothing were found, the checker would go on to
  // patterns such as `declare module '*'`. No file of the program is sure to have no symbol, so
  // this one is made up. The checker finds it by its name, and never binds it.
  const getSourceFile = program.getSourceFile;
  const empty = ts.createSourceFile('/trellis-ambient:none.d.ts', '', ts.ScriptTarget.Latest);
  program.getSourceFile = (name) => (name === empty.fileName ? empty : getSourceFile(name));
  const nothing = { resolvedModule: { resolvedFileName: empty.fileName, extension: ts.Extension.Dts, isExternalLibraryImport: false } };
  for (const source of sources) {
    const own = packageOf(path.dirname(source.fileName));
    for (const literal of [...source.imports, ...source.moduleAugmentations.filter(ts.isStringLiteral)]) {
      const name = literal.text;
      const block = blocks.get(name);
      // The checker looks up an import that JSX implies by a name of its own.
      if (!block || ts.nodeIsSynthesized(literal)) continue;
      const { owners, files } = block;
      const mode = program.getModeForUsageLocation(source, literal);
      const found = resolve(source, name, mode)?.resolvedModule;
      const file = found && target(getSourceFile(found.resolvedFileName));
      // The file that the import finds may itself be the only one with blocks of that name. It isn't
      // a module, so its block is what the import gets.
      const decision = owners.has(own) ? (owners.size === 1 && !found ? 'block' : 'none')
        : !file ? 'none' : files.size === 1 && files.has(file) ? 'block' : 'file';
      decisions.set(JSON.stringify([source.fileName, name, mode]), decision);
      if (decision === 'block') continue;
      literal.text = `./trellis-ambient:${decision}:${name}`;
      marked.push([literal, name, literal.text]);
    }
  }
  program.getResolvedModule = (source, name, mode) => {
    const mark = AMBIENT_MARK.exec(name);
    if (!mark) return resolve(source, name, mode);
    return mark[1] === 'file' ? resolve(source, name.slice(mark[0].length), mode) : nothing;
  };
  return { decisions, marked };
}

/** TypeScript can print a marked name in a signature. */
function hideAmbientMarks(FileIndexer) {
  const hide = FileIndexer.prototype.hideWorkingDirectory;
  FileIndexer.prototype.hideWorkingDirectory = function (value) {
    return hide.call(this, value).replace(/\.\/trellis-ambient:(?:file|none):/g, '');
  };
}
// --- End of the shared part ---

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
    // file -> its source file, as last parsed.
    sources: new Map(),
    program: undefined,
    invalidate: false,
    revision,
    // revision X -> A_X, the union of the step sets from X to `revision` (at most MAX_HISTORY).
    history: new Map([[revision, new Set()]]),
    packages: new Packages(cwd),
    // file -> its record at `revision`: the shared-table reads and fills a full run makes for it.
    records: new Map(),
    // file -> the bytes a full run at `revision` writes for it, for every file indexed since the
    // last full emission (null: no occurrence).
    outputs: new Map(),
    // What `scopeAmbientModules` decided for the current program.
    ambient: { decisions: new Map(), marked: [] },
  };
  const host = ts.createCompilerHost(config.options);
  const parse = host.getSourceFile;
  // An edit parses a new source file, so the previous program's files stay intact until the step
  // is decided. A file that didn't change keeps its source file, and with it its symbols.
  host.getSourceFile = (file, options, onError) => {
    const key = `${s.versions.get(file) ?? 0}:${options.impliedNodeFormat}`;
    const known = s.sources.get(file);
    if (known && known.key === key) return known.source;
    const source = parse(file, options, onError);
    if (source) s.sources.set(file, { key, source });
    return source;
  };
  // Set for a step that adds or deletes a file: every module resolution is redone, as a fresh
  // program at the new revision would do it.
  host.hasInvalidatedResolutions = () => s.invalidate;
  s.host = host;
  return s;
}

/** The program at the current revision, made as scip-typescript makes it. It has no checker yet. */
function createProgram() {
  const { fileNames: rootNames, options, projectReferences } = state.config;
  const program = ts.createProgram({ rootNames, options, projectReferences, host: state.host, oldProgram: state.program });
  if (args.generated) state.ambient = scopeAmbientModules(ts, program, cwd);
  state.program = program;
  return program;
}

/** The next program for a step. TypeScript compares and resolves imports by their own names, and
 * the two programs share the files that didn't change. A file that only the old program has gets
 * its marks back, so that its checker answers as before. Escalates if an untouched file's import
 * has another decision now: its bound symbols and output may no longer hold. */
function nextProgram(touched) {
  const before = state.ambient;
  for (const [literal, name] of before.marked) literal.text = name;
  const program = createProgram();
  for (const [literal, name, mark] of before.marked) if (literal.text === name) literal.text = mark;
  const now = state.ambient.decisions;
  const moved = [...new Set([...before.decisions.keys(), ...now.keys()])].some((key) =>
    before.decisions.get(key) !== now.get(key) && !touched.includes(JSON.parse(key)[0]));
  return { program, moved };
}

// --- Emission ---

function relative(file) {
  return path.relative(cwd, file);
}

function outputPath(request) {
  return path.join(serverDir, request.output);
}

/** The run's shared symbol table, as FileIndexer uses it (`get` and `set` only), recording every
 * read and fill into `events` while a document is indexed: a flat list of [fill?, node, value]. */
function sharedTable() {
  const map = new Map();
  let events = null;
  return {
    map,
    record(into) {
      events = into;
    },
    get(node) {
      const value = map.get(node);
      if (events) events.push(false, node, value);
      return value;
    },
    set(node, value) {
      map.set(node, value);
      if (events) events.push(true, node, value);
      return this;
    },
  };
}

/** Index one document as the CLI does, against `table`. Returns its record and the bytes the
 * CLI writes for it (an Index holding the document), or `null` bytes when it has no occurrence. */
function indexDocument(checker, sourceFile, table, constructors) {
  const options = { cwd, projectRoot: cwd, maxFileByteSizeNumber: maxFileByteSize };
  const document = new scip.scip.Document({ relative_path: relative(sourceFile.fileName), occurrences: [] });
  const input = new Input(sourceFile.fileName, sourceFile.getText());
  const events = [];
  table.record(events);
  const visitor = new FileIndexer(checker, options, input, document, table, constructors, state.packages, sourceFile);
  try {
    visitor.index();
  } catch (error) {
    console.error(`unexpected error indexing project root '${cwd}'`, error);
  } finally {
    table.record(null);
  }
  const files = new Set();
  for (let at = 1; at < events.length; at += 3) {
    const file = ts.getSourceFileOfNode(events[at]);
    if (file) files.add(file.fileName);
  }
  const bytes = visitor.document.occurrences.length > 0 ? new scip.scip.Index({ documents: [visitor.document] }).serializeBinary() : null;
  return { record: { events, files }, bytes };
}

/** Whether `record`'s reads see the same values in `table` now, its own fills included. */
function sameView(record, table) {
  const own = new Map();
  const { events } = record;
  for (let at = 0; at < events.length; at += 3) {
    const node = events[at + 1];
    const value = events[at + 2];
    if (events[at]) {
      own.set(node, value);
      continue;
    }
    const now = own.has(node) ? own.get(node) : table.map.get(node);
    if (value === undefined ? now !== undefined : now === undefined || now.value !== value.value) return false;
  }
  return true;
}

function applyFills(record, table) {
  const { events } = record;
  for (let at = 0; at < events.length; at += 3) if (events[at]) table.map.set(events[at + 1], events[at + 2]);
}

/** The project's documents in program order, as the CLI visits them. */
function documents(program) {
  return program.getSourceFiles().filter((sourceFile) => state.fileSet.has(sourceFile.fileName));
}

/** Write the metadata Index, then the given per-document bytes in order. */
function writeOutput(request, parts) {
  const fd = fs.openSync(outputPath(request), 'w', 0o600);
  try {
    const metadata = new scip.scip.Index({
      metadata: new scip.scip.Metadata({
        project_root: request.projectRoot,
        text_document_encoding: scip.scip.TextEncoding.UTF8,
        tool_info: new scip.scip.ToolInfo({ name: 'scip-typescript', version: scipVersion, arguments: [] }),
      }),
    });
    fs.writeSync(fd, metadata.serializeBinary());
    for (const bytes of parts) fs.writeSync(fd, bytes);
  } finally {
    fs.closeSync(fd);
  }
}

function full(request, reason) {
  // Drop the old program before building the new one.
  state = null;
  const next = newState(request.revision);
  state = next;
  const program = createProgram();
  const checker = program.getTypeChecker();
  const table = sharedTable();
  const constructors = new Map();
  const parts = [];
  const emitted = [];
  for (const sourceFile of documents(program)) {
    const { record, bytes } = indexDocument(checker, sourceFile, table, constructors);
    state.records.set(sourceFile.fileName, record);
    if (bytes) {
      parts.push(bytes);
      emitted.push(relative(sourceFile.fileName));
    }
  }
  if (emitted.length === 0) {
    state = null;
    throw new ProtocolError('noFiles', 'no files got indexed');
  }
  writeOutput(request, parts);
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
  const oldProgram = state.program;
  for (const file of touched) state.versions.set(file, (state.versions.get(file) ?? 0) + 1);
  const structural = added.length > 0 || deleted.length > 0;
  if (structural) {
    const config = loadProject();
    if (!util.isDeepStrictEqual(config.options, state.config.options)) throw new Escalation('compiler options');
    state.config = config;
    state.fileNames = config.fileNames;
    state.fileSet = new Set(config.fileNames);
    state.invalidate = true;
  }
  let program, moved;
  try {
    ({ program, moved } = nextProgram(touched));
  } finally {
    state.invalidate = false;
  }
  // The step is applied; whatever is decided now, the server is at `revision`.
  state.revision = request.revision;
  for (const file of deleted) state.sources.delete(file);
  if (moved) throw new Escalation('ambient module');
  // Binds the new files. Before that, a CommonJS module looks like a global script.
  program.getTypeChecker();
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
  const replayed = replay(program, stepSet, new Set([...changed, ...deleted]));
  for (const file of replayed) stepSet.add(file);
  for (const affected of state.history.values()) for (const file of stepSet) affected.add(file);
  state.history.delete(request.revision);
  state.history.set(request.revision, new Set());
  while (state.history.size > MAX_HISTORY) state.history.delete(state.history.keys().next().value);
  const base = state.history.get(request.base);
  if (base === undefined) throw new Escalation('unknown base');
  if (state.fileNames.every((file) => base.has(file))) throw new Escalation('everything affected');
  const present = [...base].filter((file) => ts.sys.fileExists(file));
  const parts = [];
  const emitted = [];
  for (const sourceFile of documents(program)) {
    if (!base.has(sourceFile.fileName)) continue;
    // Every file of a step set was indexed at that step; a missing output is a driver bug.
    if (!state.outputs.has(sourceFile.fileName)) throw new Escalation('replay state');
    const bytes = state.outputs.get(sourceFile.fileName);
    if (bytes) {
      parts.push(bytes);
      emitted.push(relative(sourceFile.fileName));
    }
  }
  if (emitted.length === 0) throw new Escalation('empty delta');
  writeOutput(request, parts);
  return { reemitted: present.map(relative).sort(), emitted };
}

/** The most documents one step may index again before it escalates to a full emission. */
function replayCap() {
  return Math.max(REPLAY_CAP_FLOOR, Math.ceil(state.fileNames.length / 4));
}

/** Replay the step in program order (see the header). `dependents`: the step's dependents set;
 * `stale`: files whose nodes changed identity. Returns the files indexed again, after updating
 * their records and outputs. */
function replay(program, dependents, stale) {
  const checker = program.getTypeChecker();
  const table = sharedTable();
  const constructors = new Map();
  const cap = replayCap();
  const records = new Map();
  const outputs = new Map();
  const indexed = [];
  for (const sourceFile of documents(program)) {
    const file = sourceFile.fileName;
    const record = state.records.get(file);
    const keep =
      record !== undefined &&
      !dependents.has(file) &&
      ![...record.files].some((touched) => stale.has(touched)) &&
      sameView(record, table);
    if (keep) {
      applyFills(record, table);
      records.set(file, record);
      continue;
    }
    if (indexed.length >= cap) throw new Escalation('replay cap');
    const { record: next, bytes } = indexDocument(checker, sourceFile, table, constructors);
    records.set(file, next);
    outputs.set(file, bytes);
    indexed.push(file);
  }
  state.records = records;
  for (const [file, bytes] of outputs) state.outputs.set(file, bytes);
  return indexed;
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
