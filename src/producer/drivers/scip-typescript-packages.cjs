'use strict';
// Batch-only package projects (#1873). The stock command owns the authored prefix, including
// its caches, messages, order and duplicate documents. Observers do not replace that traversal.
// The validated overlay and isolated package programs become visible only after it returns.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const { isUtf8 } = require('node:buffer');
const { createRequire } = require('node:module');
const { pathToFileURL } = require('node:url');

const PRODUCER = '0.4.0';
const MAX_CONFIGS = 256;
const MAX_OVERLAY_BYTES = 16 * 1024 * 1024;
const MAX_TABLE_BYTES = 16 * 1024 * 1024;
const MAX_DETAIL_CHARS = 200;
const SOURCE = /\.([cm]?[jt]s|[jt]sx)$/;
// Emission matches capture_records::SCRIPT_EXTENSIONS; SOURCE also observes JSX reads.
const CAPTURED_SOURCE = /\.(js|mjs|cjs|ts|tsx|mts|cts)$/;
const [, , launcher, tableFile, reportFile, ...args] = process.argv;

class Skip extends Error {
  constructor(reason, detail) {
    super(detail);
    this.reason = reason;
  }
}

function sha256(bytes) {
  return crypto.createHash('sha256').update(bytes).digest('hex');
}

function object(value, fields, label) {
  if (!value || typeof value !== 'object' || Array.isArray(value)
      || Object.keys(value).length !== fields.length
      || !fields.every((field) => Object.hasOwn(value, field))) {
    throw new Error(`${label} has unexpected or missing fields`);
  }
}

function normalized(file) {
  return typeof file === 'string' && file.length > 0
    && !file.includes('\\') && !file.includes('\0')
    && Buffer.from(file).toString('utf8') === file
    && !path.posix.isAbsolute(file) && path.posix.normalize(file) === file
    && !file.split('/').some((part) => part === '.' || part === '..' || part === '');
}

function readBounded(file, maximum) {
  if (fs.statSync(file).size > maximum) throw new Error(`${path.basename(file)} exceeds its byte limit`);
  const bytes = fs.readFileSync(file);
  if (bytes.length > maximum) throw new Error(`${path.basename(file)} exceeds its byte limit`);
  return bytes;
}

// TypeScript selects and caches a realpath callback while loading: native on POSIX,
// normal without native support, or a native/normal dispatch on Windows. Capture an
// observer before that selection; enable its error sink only for a synchronous phase.
// Also cover the dynamic dispatch without leaving either global entry point replaced.
function withRealpathObserver(observer, action) {
  const original = fs.realpathSync;
  const wrap = (read) => function (...args) {
    try {
      return read.apply(this, args);
    } catch (error) {
      observer.onError?.(error);
      throw error;
    }
  };
  const observed = wrap(original);
  if (original.native) observed.native = wrap(original.native);
  fs.realpathSync = observed;
  try {
    return action();
  } finally {
    fs.realpathSync = original;
  }
}

// Load only the verified launcher's modules, never dependencies from the captured checkout.
function validateTable() {
  const load = createRequire(fs.realpathSync(launcher));
  const version = load('../package.json').version;
  if (version !== PRODUCER) throw new Error(`requires scip-typescript ${PRODUCER}, found ${version}`);
  const realpathErrors = { onError: undefined };
  const ts = withRealpathObserver(realpathErrors, () => load('typescript'));
  const modules = {
    ts,
    realpathErrors,
    scip: load('./scip').scip,
    cli: load('./CommandLineOptions'),
    main: load('./main'),
    indexer: load('./ProjectIndexer'),
    files: load('./FileIndexer'),
    Packages: load('./Packages').Packages,
  };
  const tableBytes = readBounded(tableFile, MAX_TABLE_BYTES);
  if (!isUtf8(tableBytes)) throw new Error('table is not UTF-8');
  const table = JSON.parse(tableBytes.toString('utf8'));
  object(table, ['version', 'producer', 'members', 'candidates', 'configs', 'replaces', 'overlay', 'configsLeft'], 'table');
  if (table.version !== 1) throw new Error(`unsupported version ${table.version}`);
  if (table.producer !== PRODUCER) throw new Error(`made for scip-typescript ${table.producer}`);
  for (const field of ['members', 'candidates', 'configs', 'replaces']) {
    if (!Array.isArray(table[field]) || !table[field].every((file, index, list) =>
      normalized(file) && (index === 0 || Buffer.compare(Buffer.from(list[index - 1]), Buffer.from(file)) < 0))) {
      throw new Error(`${field} is not a sorted unique list of normalized paths`);
    }
  }
  const members = new Set(table.members);
  const configs = new Set(table.configs);
  if (!table.configs.every((file) => /\/tsconfig(\.[^/]+)?\.json$/.test(file)
      && table.members.some((member) => file.startsWith(`${member}/`)))) {
    throw new Error('configs contains a file that is not a member project config');
  }
  if (table.candidates.length > MAX_CONFIGS) throw new Error('more than 256 candidates');
  if (!table.candidates.every((member) => members.has(member) && configs.has(`${member}/tsconfig.json`))) {
    throw new Error('a candidate is not a member or has no listed own config');
  }
  if (!table.replaces.every((file) => configs.has(file))) throw new Error('replaces is not a subset of configs');
  if (!Number.isInteger(table.configsLeft) || table.configsLeft < 0 || table.configsLeft > MAX_CONFIGS) {
    throw new Error('configsLeft is not an integer from 0 to 256');
  }
  if (!Array.isArray(table.overlay)) throw new Error('overlay is not a list');
  const destinations = new Set();
  const overlay = [];
  let total = 0;
  for (const entry of table.overlay) {
    object(entry, ['from', 'to', 'sha256'], 'overlay entry');
    if (!normalized(entry.from) || !normalized(entry.to)
        || typeof entry.sha256 !== 'string' || !/^[a-f0-9]{64}$/.test(entry.sha256)) {
      throw new Error('invalid overlay path or hash');
    }
    if (destinations.has(entry.to)) throw new Error(`${entry.to} is supplied twice`);
    destinations.add(entry.to);
    if (!entry.to.split('/').slice(0, -1).includes('node_modules') && !table.replaces.includes(entry.to)) {
      throw new Error(`${entry.to} may not be written`);
    }
    const bytes = readBounded(path.resolve(path.dirname(tableFile), entry.from), MAX_OVERLAY_BYTES - total);
    total += bytes.length;
    if (sha256(bytes) !== entry.sha256) throw new Error(`${entry.to} has other bytes than planned`);
    overlay.push({ to: entry.to, bytes });
  }
  return { ...modules, table, members, configs, overlay };
}

function inside(relative) {
  return relative !== '..' && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative);
}

function real(file) {
  try {
    return fs.realpathSync.native(file);
  } catch (error) {
    if (error.code !== 'ENOENT' && error.code !== 'ENOTDIR') throw error;
    return path.resolve(file);
  }
}

function detail(error, root) {
  return Array.from(String(error?.message ?? error).split('\n')[0].replaceAll(`${root}/`, ''))
    .slice(0, MAX_DETAIL_CHARS).join('');
}

function fatal(error) {
  return ['EIO', 'ENOSPC', 'EDQUOT', 'ENOMEM', 'EFBIG', 'EMFILE', 'ENFILE',
    'ERR_BUFFER_TOO_LARGE', 'ERR_STRING_TOO_LONG'].includes(error?.code)
    || (error instanceof RangeError && /Invalid (string|array|typed array) length|allocation|memory/i.test(error.message));
}

class PackageProjects {
  constructor(validated) {
    Object.assign(this, validated);
    this.root = fs.realpathSync(process.cwd());
    this.Stock = this.indexer.ProjectIndexer;
    this.seenConfigs = new Set();
    this.authoredRoots = new Set();
    this.reserved = new Set();
    this.outside = new Set();
    this.fatalFailure = undefined;
    this.report = {
      version: 1,
      authored: null,
      tried: 0,
      configs: 0,
      ran: [],
      nothingToAdd: 0,
      skipped: [],
    };
  }

  owner(file) {
    const relative = path.relative(this.root, real(file));
    if (!inside(relative)) return null;
    for (let dir = path.dirname(relative); dir !== '.'; dir = path.dirname(dir)) {
      if (this.members.has(dir)) return dir;
    }
    return '';
  }

  observeFile(file) {
    if (SOURCE.test(file) && !inside(path.relative(this.root, real(file)))) {
      this.outside.add(path.dirname(real(file)));
    }
  }

  observeProgramFiles(program) {
    for (const source of program.getSourceFiles()) this.observeFile(source.fileName);
  }

  rememberFatal(error) {
    if (fatal(error)) this.fatalFailure ??= error;
  }

  throwIfFatal() {
    if (this.fatalFailure) throw this.fatalFailure;
  }

  // TypeScript turns read/stat/directory exceptions into missing inputs; Packages.js turns
  // manifest exceptions into anonymous identities. Observe beneath those catches for just
  // this synchronous phase, without changing their ordinary errors or successful results.
  withFatalReads(action) {
    const driver = this;
    const originals = new Map();
    const previous = this.realpathErrors.onError;
    this.realpathErrors.onError = (error) => this.rememberFatal(error);
    try {
      for (const name of ['readFileSync', 'statSync', 'lstatSync', 'readdirSync', 'existsSync']) {
        const original = fs[name];
        originals.set(name, original);
        fs[name] = function (...args) {
          try {
            return original.apply(this, args);
          } catch (error) {
            driver.rememberFatal(error);
            throw error;
          }
        };
      }
      return withRealpathObserver(this.realpathErrors, action);
    } finally {
      for (const [name, original] of originals) fs[name] = original;
      this.realpathErrors.onError = previous;
      this.throwIfFatal();
    }
  }

  // Every hook forwards the same receiver, arguments and result. In particular, the stock
  // compiler host and cache objects are left alone. A root file is reserved even without a
  // document, and outside reads survive a subsequently failed program or skipped package.
  indexAuthored(projects, options) {
    const driver = this;
    const readFile = this.ts.sys.readFile;
    const fileIndex = this.files.FileIndexer.prototype.index;
    const configReads = new Map();
    let broken;
    this.ts.sys.readFile = function (...args) {
      const result = readFile.apply(this, args);
      if (args[0].endsWith('.json')) configReads.set(real(args[0]), result);
      if (result !== undefined) driver.observeFile(args[0]);
      return result;
    };
    this.files.FileIndexer.prototype.index = function (...args) {
      try {
        return fileIndex.apply(this, args);
      } catch (error) {
        driver.rememberFatal(error);
        if (!fatal(error)) broken ??= error;
        throw error;
      }
    };
    this.indexer.ProjectIndexer = class extends this.Stock {
      constructor(config, projectOptions, ...rest) {
        driver.authoredRoots.add(path.resolve(projectOptions.projectRoot));
        for (const file of config.fileNames) driver.reserved.add(real(file));
        super(config, projectOptions, ...rest);
        driver.observeProgramFiles(this.program);
      }
    };
    try {
      this.main.indexCommand(projects, options);
    } finally {
      this.ts.sys.readFile = readFile;
      this.files.FileIndexer.prototype.index = fileIndex;
      this.indexer.ProjectIndexer = this.Stock;
    }
    this.throwIfFatal();
    if (fs.existsSync(options.output)) {
      this.report.authored = 'documents';
    } else {
      const observed = {
        ...this.ts.sys,
        readFile: (file) => configReads.get(real(file)),
      };
      this.report.authored = !broken && projects.every((project) =>
        this.authoredValid(path.resolve(project), new Set(), observed)) ? 'empty' : 'invalid';
    }
  }

  readConfig(file, system = this.ts.sys) {
    const { config, error } = this.ts.readConfigFile(file, system.readFile);
    this.throwIfFatal();
    if (error) throw new Skip('config', this.diagnostic(error));
    const parsed = this.ts.parseJsonConfigFileContent(config, system, path.dirname(file));
    this.throwIfFatal();
    // Empty files and no inputs are valid package projects, not compiler failures.
    const bad = parsed.errors.find((diagnostic) => diagnostic.code !== 18003 && diagnostic.code !== 18002);
    if (bad) {
      const message = this.diagnostic(bad);
      const missing = /File '([^']+)' not found/.exec(message);
      const preset = bad.file?.fileName.split(path.sep).includes('node_modules')
        || (missing && !missing[1].startsWith('.') && !path.isAbsolute(missing[1]));
      throw new Skip(preset ? 'preset' : 'config', message);
    }
    return parsed;
  }

  diagnostic(diagnostic) {
    return this.ts.flattenDiagnosticMessageText(diagnostic.messageText, ' ').replaceAll(`${this.root}/`, '');
  }

  // This is only an empty-result classification, after stock indexing and before the overlay.
  // It cannot change stock traversal or recover a crashed authored command.
  authoredValid(project, seen, observed) {
    const file = this.ts.sys.directoryExists(project) ? path.join(project, 'tsconfig.json') : project;
    if (seen.has(file)) return true;
    seen.add(file);
    try {
      return (this.readConfig(file, observed).projectReferences || []).every((reference) => {
        const target = this.ts.resolveProjectReferencePath(reference);
        return !this.ts.sys.fileExists(target) || this.authoredValid(target, seen, observed);
      });
    } catch (error) {
      if (fatal(error)) throw error;
      return false;
    }
  }

  collect(member, file, seen, projects) {
    if (seen.has(file)) return;
    seen.add(file);
    if (!this.seenConfigs.has(file)) {
      if (this.seenConfigs.size === this.table.configsLeft) {
        throw new Skip('limit', `more than ${this.table.configsLeft} package configs`);
      }
      this.seenConfigs.add(file);
      this.report.configs = this.seenConfigs.size;
    }
    const config = this.readConfig(file);
    for (const reference of config.projectReferences || []) {
      const target = real(this.ts.resolveProjectReferencePath(reference));
      const owner = this.owner(target);
      // Test ownership before existence or membership in configs: an absent other-member
      // config is still that member's responsibility.
      if (owner && owner !== member) continue;
      if (owner !== member || !this.configs.has(path.relative(this.root, target))) {
        throw new Skip('reference', `references ${path.relative(this.root, target)}, which is ${
          owner === null ? 'outside the checkout' : owner === '' ? 'in no package' : 'not captured'}`);
      }
      this.collect(member, target, seen, projects);
    }
    projects.push([file, config]);
  }

  // Packages.js supplies both the identity and its folder boundary. Do not substitute a
  // manifest parser: missing/nontext fields and authored reference roots have upstream rules.
  identify(folders, projectRoots) {
    const into = new Map();
    const log = console.error;
    console.error = () => {};
    try {
      for (const root of projectRoots) {
        const packages = new this.Packages(root);
        for (let dir of folders) {
          while (path.dirname(dir) !== dir
              && packages.symbol(dir).value !== packages.symbol(path.dirname(dir)).value
              && packages.symbol(dir).value.startsWith(packages.symbol(path.dirname(dir)).value)) {
            dir = path.dirname(dir);
          }
          const identity = this.plain(packages.symbol(dir).value);
          if (!into.has(identity)) into.set(identity, new Set());
          into.get(identity).add(dir);
        }
      }
    } finally {
      console.error = log;
    }
    this.throwIfFatal();
    return into;
  }

  plain(symbol) {
    // Empty fields are distinct from missing fields upstream, but compare as "." on admission.
    return symbol.replace(/^(scip-typescript npm )(\S*) (\S*) /,
      (_, prefix, name, version) => `${prefix}${name || '.'} ${version || '.'} `);
  }

  capturedIdentities() {
    const folders = [];
    const pending = [this.root];
    while (pending.length) {
      const dir = pending.pop();
      let source = false;
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        if (entry.isDirectory()) {
          if (entry.name !== 'node_modules') pending.push(path.join(dir, entry.name));
        } else if (entry.isFile() && SOURCE.test(entry.name)) {
          source = true;
        }
      }
      if (source) folders.push(dir);
    }
    return this.identify(folders, new Set([this.root, ...this.authoredRoots]));
  }

  checkPackageIdentities(names) {
    const outside = this.identify(this.outside, [this.root]);
    const shared = [...this.captured].filter(([identity, folders]) =>
      folders.size > 1 || outside.has(identity)).map(([identity]) => identity);
    for (const [symbol, file] of names) {
      if (shared.some((identity) => this.plain(symbol).startsWith(identity))) {
        throw new Skip('identity', `${file} names ${symbol}`);
      }
    }
  }

  installOverlay() {
    for (const { to, bytes } of this.overlay) {
      const destination = path.join(this.root, to);
      fs.mkdirSync(path.dirname(destination), { recursive: true });
      fs.writeFileSync(destination, bytes);
    }
  }

  indexPackage(member, options) {
    const projects = [];
    const chunks = [];
    const added = new Set();
    const names = new Map();
    let documents = 0;
    this.collect(member, path.join(this.root, member, 'tsconfig.json'), new Set(), projects);
    const writeIndex = (index) => {
      for (const document of index.documents) {
        for (const occurrence of document.occurrences) names.set(occurrence.symbol, document.relative_path);
        for (const symbol of document.symbols) {
          names.set(symbol.symbol, document.relative_path);
          for (const relationship of symbol.relationships) names.set(relationship.symbol, document.relative_path);
        }
      }
      documents += index.documents.length;
      chunks.push(index.serializeBinary());
    };
    for (const [file, config] of projects) {
      const available = config.fileNames.filter((source) =>
        this.owner(source) === member && !this.reserved.has(real(source)) && !added.has(real(source)));
      if (!available.length) continue;
      const wanted = available.filter((source) => CAPTURED_SOURCE.test(source));
      const run = new this.Stock(config, {
        ...options,
        globalCaches: false,
        cwd: this.root,
        projectRoot: this.root,
        projectDisplayName: path.relative(this.root, file),
        writeIndex,
      }, { sources: new Map(), parsedCommandLines: new Map() });
      this.throwIfFatal();
      this.observeProgramFiles(run.program);
      if (!wanted.length) continue;
      // Construct the complete program, but emit only effective roots belonging to this member.
      run.config = { ...config, fileNames: wanted };
      run.index();
      this.throwIfFatal();
      if (this.fileFailure) throw this.fileFailure;
      for (const source of wanted) added.add(real(source));
    }
    this.checkPackageIdentities(names);
    return { chunks, added, documents };
  }

  header() {
    return new this.scip.Index({
      metadata: new this.scip.Metadata({
        project_root: pathToFileURL(this.root).toString(),
        text_document_encoding: this.scip.TextEncoding.UTF8,
        tool_info: new this.scip.ToolInfo({ name: 'scip-typescript', version: PRODUCER, arguments: [] }),
      }),
    }).serializeBinary();
  }

  commitPackage(member, result, output) {
    this.throwIfFatal();
    if (!result.documents) {
      this.report.nothingToAdd++;
      return;
    }
    // All package checks have finished. A write failure here is fatal, even after a partial
    // append: without the final report no prefix or partially appended artifact is usable.
    if (!fs.existsSync(output)) fs.writeFileSync(output, this.header(), { flag: 'wx' });
    for (const chunk of result.chunks) fs.appendFileSync(output, chunk);
    this.throwIfFatal();
    for (const file of result.added) this.reserved.add(file);
    this.report.ran.push([member, result.documents]);
  }

  runPackages(options) {
    this.throwIfFatal();
    if (this.report.authored === 'invalid') return;
    this.captured = this.capturedIdentities();
    this.installOverlay();
    const driver = this;
    const readFile = this.ts.sys.readFile;
    const fileIndex = this.files.FileIndexer.prototype.index;
    this.ts.sys.readFile = function (...args) {
      const result = readFile.apply(this, args);
      if (result !== undefined) driver.observeFile(args[0]);
      return result;
    };
    this.files.FileIndexer.prototype.index = function (...args) {
      try {
        return fileIndex.apply(this, args);
      } catch (error) {
        driver.rememberFatal(error);
        if (!fatal(error)) driver.fileFailure ??= error;
        throw error;
      }
    };
    try {
      for (const member of this.table.candidates) {
        this.report.tried++;
        this.fileFailure = undefined;
        let result;
        try {
          result = this.indexPackage(member, options);
        } catch (error) {
          this.rememberFatal(error);
          this.throwIfFatal();
          this.report.skipped.push([member, error instanceof Skip ? error.reason : 'failed', detail(error, this.root)]);
          continue;
        }
        // No output or count changes occur inside the recoverable package-error boundary.
        this.commitPackage(member, result, options.output);
      }
    } finally {
      this.ts.sys.readFile = readFile;
      this.files.FileIndexer.prototype.index = fileIndex;
    }
    process.exitCode = fs.existsSync(options.output) ? 0 : 1;
  }

  writeReport() {
    this.throwIfFatal();
    const temporary = `${reportFile}.${process.pid}.tmp`;
    try {
      fs.writeFileSync(temporary, JSON.stringify(this.report, null, 1), { flag: 'wx' });
      this.throwIfFatal();
      fs.renameSync(temporary, reportFile);
    } finally {
      removeFile(temporary);
    }
  }
}

function removeFile(file) {
  try {
    fs.unlinkSync(file);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
  }
}

let validated;
try {
  validated = validateTable();
} catch (error) {
  console.error(`package table refused: ${error.message}`);
  process.exit(2);
}

try {
  // A previous invocation's report must never make a failed invocation appear complete.
  removeFile(reportFile);
  const driver = new PackageProjects(validated);
  driver.cli.mainCommand((projects, options) => {
    driver.withFatalReads(() => driver.indexAuthored(projects, options));
    driver.withFatalReads(() => driver.runPackages(options));
    driver.writeReport(); // Last: only a complete run has a usable report.
  }).parse(['node', launcher, ...args]);
} catch (error) {
  process.exitCode = 1;
  console.error(`package projects failed: ${error.message}`);
}
