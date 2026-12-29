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
const TYPESCRIPT = '5.9.3';
const MAX_LINK_ENTRIES = 65536;
const MAX_RELIED_ON = 262144;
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

const byteOrder = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const under = (file, folder) => folder === '' || file === folder || file.startsWith(`${folder}/`);
const inModules = (file) => file.split(/[\\/]/).includes('node_modules');
const text = (value) => typeof value === 'string' && !value.includes('\0')
  && Buffer.from(value).toString('utf8') === value;
const packageName = (value) => typeof value === 'string'
  && /^(?:@[^/@\s\\]+\/)?[^/@\s\\]+$/.test(value)
  && !value.split('/').some((part) => part === '.' || part === '..' || part === 'node_modules')
  && !value.startsWith('#') && text(value);

function sorted(values, valid) {
  return Array.isArray(values) && values.every((value, index) =>
    valid(value) && (index === 0 || byteOrder(values[index - 1], value) < 0));
}

function validateLinks(links, members) {
  if (links === null) return;
  object(links, ['typescript', 'declared', 'single', 'rootDeclared', 'rootFallbackDenied', 'mentions',
    'boundaries', 'ignore', 'symlinks', 'notCaptured'], 'links');
  if (links.typescript !== TYPESCRIPT) throw new Error(`links require TypeScript ${TYPESCRIPT}`);
  const importer = (file) => file === '' || normalized(file);
  let entries = 0;
  const map = (value, key, item, label) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)
        || !Object.entries(value).every(([name, target]) => key(name) && item(target))) {
      throw new Error(`invalid links ${label}`);
    }
  };
  const targets = (value) => map(value, packageName, (member) => {
    entries++;
    return members.has(member);
  }, 'package targets');
  map(links.declared, importer, (value) => { targets(value); return true; }, 'declared');
  targets(links.single);
  targets(links.rootDeclared);
  map(links.rootFallbackDenied, (member) => members.has(member), (names) => {
    if (!sorted(names, (name) => packageName(name) && Object.hasOwn(links.rootDeclared, name))) return false;
    entries += names.length;
    return true;
  }, 'rootFallbackDenied');
  map(links.mentions, importer, (names) => {
    if (!sorted(names, packageName)) return false;
    entries += names.length;
    return true;
  }, 'mentions');
  for (const field of ['boundaries', 'symlinks', 'notCaptured']) {
    if (!sorted(links[field], normalized)) throw new Error(`invalid links ${field}`);
    entries += links[field].length;
  }
  if (!Array.isArray(links.ignore) || !links.ignore.every((row, index, rows) =>
    Array.isArray(row) && row.length === 2 && (row[0] === '' || normalized(row[0]))
      && (index === 0 || byteOrder(rows[index - 1][0], row[0]) < 0)
      && Array.isArray(row[1]) && row[1].every(text))) {
    throw new Error('invalid links ignore');
  }
  entries += links.ignore.reduce((total, [, lines]) => total + 1 + lines.length, 0);
  if (entries > MAX_LINK_ENTRIES) throw new Error('links exceed 65536 entries');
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
  const tableBytes = readBounded(tableFile, MAX_TABLE_BYTES);
  if (!isUtf8(tableBytes)) throw new Error('table is not UTF-8');
  const table = JSON.parse(tableBytes.toString('utf8'));
  const fields = ['version', 'producer', 'members', 'candidates', 'configs', 'replaces', 'overlay', 'configsLeft'];
  if (table.version === 2) fields.push('links');
  object(table, fields, 'table');
  if (table.version !== 1 && table.version !== 2) throw new Error(`unsupported version ${table.version}`);
  if (table.producer !== PRODUCER) throw new Error(`made for scip-typescript ${table.producer}`);
  for (const field of ['members', 'candidates', 'configs', 'replaces']) {
    if (!Array.isArray(table[field]) || !table[field].every((file, index, list) =>
      normalized(file) && (index === 0 || Buffer.compare(Buffer.from(list[index - 1]), Buffer.from(file)) < 0))) {
      throw new Error(`${field} is not a sorted unique list of normalized paths`);
    }
  }
  const members = new Set(table.members);
  if (table.version === 2) validateLinks(table.links, members);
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
  let links;
  if (table.version === 2 && table.links !== null) {
    if (ts.version !== TYPESCRIPT) throw new Error(`requires TypeScript ${TYPESCRIPT}, found ${ts.version}`);
    links = new WorkspaceLinks(ts, table.links, members);
    // TypeScript's exports are accessors. Install the project-host adapter before the
    // producer loads it, rather than modifying TypeScript or the producer's source.
    load.cache[load.resolve('typescript')].exports = {
      ...ts,
      createCompilerHost: (...parameters) => links.createCompilerHost(...parameters),
    };
  }
  return {
    ts, realpathErrors, links, table, members, configs, overlay,
    scip: load('./scip').scip,
    cli: load('./CommandLineOptions'),
    main: load('./main'),
    indexer: load('./ProjectIndexer'),
    files: load('./FileIndexer'),
    Packages: load('./Packages').Packages,
  };
}

function linkState() {
  return { bound: 0, refused: new Map(), projectsWithout: 0, reliedOn: new Map(), overflow: false };
}

function emptyLinkReport() {
  return { bound: 0, refused: [], projectsWithout: 0, reliedOn: [], withoutLinks: [], rejected: null };
}

class WorkspaceLinks {
  constructor(ts, table, members) {
    Object.assign(this, { ts, table, members });
    this.root = fs.realpathSync(process.cwd());
    this.names = new Set([...Object.values(table.declared).flatMap(Object.keys),
      ...Object.keys(table.single), ...Object.keys(table.rootDeclared)]);
    this.retained = linkState();
    this.state = this.retained;
    this.owners = new Map();
    this.withoutLinks = new Set();
    // A preload-only test seam exercises overflow without production-sized source trees.
    this.maximum = globalThis[Symbol.for('trellis.test.workspaceLinks')]?.maxReliedOn ?? MAX_RELIED_ON;
    this.ignored = table.ignore.map(([folder, lines]) => [folder, lines.flatMap((line) => {
      line = line.trim();
      if (!line || line.startsWith('#') || line.startsWith('!')) return [];
      const anchored = line.replace(/\/$/, '').includes('/');
      const pattern = line.replace(/^\//, '').replace(/\/+$/, '')
        .replace(/\[[^\]]*\]|\\./g, '?').replace(/[.+^${}()|[\]\\]/g, '\\$&')
        .replace(/\*\*\/|\*\*|\*|\?/g, (part) =>
          part === '**/' ? '(?:.*/)?' : part === '**' ? '.*' : part === '*' ? '[^/]*' : '[^/]');
      return [new RegExp(`${anchored ? '^' : '(?:^|/)'}${pattern}(?:/|$)`)];
    })]);
  }

  owner(dir) {
    if (this.owners.has(dir)) return this.owners.get(dir);
    const relative = path.relative(this.root, dir);
    let owner = null;
    if (inside(relative) && !this.table.boundaries.some((folder) => under(relative, folder))) {
      if (relative === '' || this.members.has(relative)) owner = relative;
      else {
        const file = path.join(dir, 'package.json');
        let manifest = {};
        try {
          const stat = fs.lstatSync(file);
          if (!stat.isFile() || stat.isSymbolicLink()) throw new Error('unreadable manifest');
          const bytes = readBounded(file, MAX_TABLE_BYTES);
          manifest = isUtf8(bytes) ? JSON.parse(bytes.toString('utf8')) : null;
          if (!manifest || typeof manifest !== 'object' || Array.isArray(manifest)) manifest = null;
        } catch (error) {
          if (fatal(error)) throw error;
          if (error.code !== 'ENOENT' && error.code !== 'ENOTDIR') manifest = null;
        }
        if (manifest && !['dependencies', 'devDependencies', 'optionalDependencies',
          'peerDependencies', 'workspaces'].some((field) => Object.hasOwn(manifest, field))) {
          owner = this.owner(path.dirname(dir));
        }
      }
    }
    this.owners.set(dir, owner);
    return owner;
  }

  hint(file, kind, dotfile) {
    const relative = path.relative(this.root, file);
    if (!inside(relative) || relative === '' || inModules(relative)) return 'uncaptured';
    if (this.table.symlinks.some((folder) => under(relative, folder))) return 'symlink';
    if (this.table.notCaptured.some((omitted) => under(omitted, relative))) return 'uncaptured';
    if (relative.split('/').some((part) => ['dist', 'target'].includes(part)
        || (part.startsWith('.') && !(dotfile && file === dotfile)))) return 'uncaptured';
    // These are conservative refusal hints, not a second capture matcher or an absence
    // proof. Capture rechecks every retained pair against its own rules and the checkout.
    if (this.ignored.some(([folder, patterns]) => under(relative, folder)
        && patterns.some((pattern) => pattern.test(folder ? relative.slice(folder.length + 1) : relative)))) {
      return 'ignored';
    }
    if (kind === 'file' && path.extname(relative) && !SOURCE.test(relative)
        && path.basename(relative) !== 'package.json' && !dotfile
        && path.extname(relative).length < 6) return 'uncaptured';
    return null;
  }

  rely(state, file, kind) {
    const key = `${file}\0${kind}`;
    if (state.reliedOn.has(key) || state.overflow) return;
    if (state.reliedOn.size === this.maximum) state.overflow = true;
    else state.reliedOn.set(key, [file, kind]);
  }

  retain(state) {
    if (state === this.retained) return;
    const kept = this.retained;
    kept.bound += state.bound;
    kept.projectsWithout += state.projectsWithout;
    for (const [key, row] of state.refused) {
      const previous = kept.refused.get(key);
      if (previous) previous[3] += row[3];
      else kept.refused.set(key, [...row]);
    }
    for (const [file, kind] of state.reliedOn.values()) this.rely(kept, file, kind);
    kept.overflow ||= state.overflow;
  }

  get rejection() {
    return this.rejected ?? (this.retained.overflow ? 'limit' : null);
  }

  inModules(file) {
    const relative = path.relative(this.root, file);
    return inModules(inside(relative) ? relative : file);
  }

  report() {
    const state = this.retained;
    return {
      bound: state.bound,
      refused: [...state.refused.values()].sort((a, b) =>
        byteOrder(a[0], b[0]) || byteOrder(a[1], b[1]) || byteOrder(a[2], b[2])),
      projectsWithout: state.projectsWithout,
      reliedOn: state.overflow ? [] : [...state.reliedOn.values()].sort((a, b) =>
        byteOrder(a[0], b[0]) || byteOrder(a[1], b[1])),
      withoutLinks: [...this.withoutLinks].sort(byteOrder),
      rejected: this.rejection,
    };
  }

  resolve(spec, file, options, redirect, mode, slot, name, member, state) {
    const { ts, root } = this;
    const at = path.join(root, slot, 'node_modules');
    const link = path.join(at, name);
    const target = path.join(root, member);
    const linked = (file) => under(file, link);
    const map = (file) => linked(file) ? target + file.slice(link.length) : file;
    const single = Object.hasOwn(this.table.single, name);
    const types = `@types/${name.startsWith('@') ? name.slice(1).replace('/', '__') : name}`;
    const expected = new Set();
    const otherSlots = [];
    let above = false;
    for (let dir = path.dirname(real(file)); ; dir = path.dirname(dir)) {
      const nm = path.join(dir, 'node_modules');
      if (nm === at) above = true;
      else if (!above || single) expected.add(nm);
      if (single && nm !== at && inside(path.relative(root, dir))) otherSlots.push(`${nm}/${name}`);
      if (single) {
        expected.add(`${nm}/@types`);
        expected.add(`${nm}/${types}`);
        otherSlots.push(`${nm}/${types}`);
      }
      if (dir === path.dirname(dir)) break;
    }
    if (spec === name) {
      for (const ext of ['.ts', '.tsx', '.d.ts', '.js', '.jsx']) expected.add(link + ext);
    }
    const dots = new Set(spec === `${name}/`
      ? ['.ts', '.tsx', '.d.ts', '.js', '.jsx'].map((ext) => `${link}/${ext}`) : []);
    const missed = [];
    const relied = [];
    let chosen;
    let before = 0;
    let reliedBefore = 0;
    const see = (file, exists, kind) => {
      if (!exists && !expected.has(file) && !otherSlots.some((slot) =>
        under(file, slot) || file.startsWith(`${slot}.`))) {
        const mapped = map(file).replace(/\/$/, '');
        const why = this.inModules(mapped) ? 'otherPackageMiss'
          : this.hint(mapped, kind, dots.has(file) ? mapped : null);
        if (why) missed.push(why);
        else relied.push([path.relative(root, mapped), kind]);
      }
      return exists;
    };
    const host = {
      fileExists: (file) => {
        const exists = see(file, ts.sys.fileExists(map(file)), 'file');
        if (exists && SOURCE.test(file)) {
          chosen = file;
          before = missed.length;
          reliedBefore = relied.length;
        }
        return exists;
      },
      readFile: (file) => ts.sys.readFile(map(file)),
      directoryExists: (file) => file === at || file === path.dirname(link)
        || see(file, ts.sys.directoryExists(map(file)), 'folder'),
      realpath: (file) => ts.sys.realpath(map(file)),
      getCurrentDirectory: () => root,
      useCaseSensitiveFileNames: ts.sys.useCaseSensitiveFileNames,
    };
    const result = ts.resolveModuleName(spec, file, options, host, undefined, redirect, mode);
    const resolved = result.resolvedModule;
    const selected = resolved && chosen === (resolved.originalPath || resolved.resolvedFileName);
    const failure = (selected ? missed.slice(0, before) : missed)[0];
    if (!resolved) return { why: failure || 'uncaptured' };
    if (!resolved.originalPath || !linked(resolved.originalPath)) return { why: 'notThroughMember' };
    if (failure) return { why: failure };
    if (!resolved.resolvedFileName.startsWith(`${target}/`) || this.inModules(resolved.resolvedFileName)) {
      return { why: 'outsideMember' };
    }
    if (!SOURCE.test(resolved.resolvedFileName)) return { why: 'uncaptured' };
    if (!/\.([cm]?ts|tsx)$/.test(resolved.resolvedFileName) && !single) return { why: 'notSingle' };
    for (const [file, kind] of selected ? relied.slice(0, reliedBefore) : relied) this.rely(state, file, kind);
    return { result };
  }

  createCompilerHost(options, ...rest) {
    const { ts, root, state } = this;
    const host = ts.createCompilerHost(options, ...rest);
    if (!state) return host;
    const from = options.baseUrl || options.pathsBasePath || root;
    const effective = (file) => path.resolve(root, from, file);
    const disabled = options.preserveSymlinks ? 'preserveSymlinks'
      : options.baseUrl && this.inModules(effective('.')) ? 'baseUrl'
        : Object.values(options.paths || {}).some((paths) => paths.some((file) => this.inModules(effective(file))))
          ? 'paths' : null;
    if (disabled) state.projectsWithout++;
    const cache = ts.createModuleResolutionCache(root,
      (file) => ts.sys.useCaseSensitiveFileNames ? file : file.toLowerCase(), options);
    const memo = new Map();
    host.getModuleResolutionCache = () => cache;
    host.resolveModuleNameLiterals = (literals, file, redirect, opts, source) => literals.map((literal) => {
      const spec = literal.text;
      const mode = ts.getModeForUsageLocation(source, literal, opts);
      const ordinary = () => ts.resolveModuleName(spec, file, opts, host, cache, redirect, mode);
      const parts = spec.split('/');
      const name = spec.startsWith('@') ? parts.slice(0, 2).join('/') : parts[0];
      if (!this.names.has(name) && !spec.startsWith('#')) return ordinary();
      const dir = path.dirname(real(file));
      const key = `${dir}\0${spec}\0${mode}`;
      if (!memo.has(key)) {
        let why = disabled || (spec.startsWith('#') ? 'imports'
          : parts.some((part) => part === '..' || part === 'node_modules') ? 'importText' : null);
        let decision;
        if (!why) {
          const owner = this.owner(dir);
          const declared = Object.hasOwn(this.table.declared, owner) ? this.table.declared[owner] : {};
          const mentions = Object.hasOwn(this.table.mentions, owner) ? this.table.mentions[owner] : [];
          let slot;
          let member;
          if (owner === null) why = 'boundary';
          else if (Object.hasOwn(declared, name)) {
            slot = owner;
            member = declared[name];
          } else if (Object.hasOwn(this.table.rootDeclared, name)
              && !mentions.includes(name)
              && !(Object.hasOwn(this.table.rootFallbackDenied, owner)
                && this.table.rootFallbackDenied[owner].includes(name))) {
            slot = '';
            member = this.table.rootDeclared[name];
          } else why = 'undeclared';
          if (!why) {
            decision = this.resolve(spec, file, opts, redirect, mode, slot, name, member, state);
            why = decision.why;
          }
        }
        if (why) {
          const folder = path.relative(root, dir);
          const refusedKey = JSON.stringify([why, spec, folder]);
          const row = state.refused.get(refusedKey);
          if (row) row[3]++;
          else state.refused.set(refusedKey, [why, spec, folder, 1]);
          memo.set(key, null);
        } else {
          state.bound++;
          memo.set(key, decision.result);
        }
      }
      return memo.get(key) || ordinary();
    });
    return host;
  }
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
      version: this.table.version,
      authored: null,
      tried: 0,
      configs: 0,
      ran: [],
      nothingToAdd: 0,
      skipped: [],
    };
    if (this.table.version === 2) this.report.links = emptyLinkReport();
    this.authoredDefinitions = new Map();
    this.authoredDocuments = new Set();
    this.authoredProjects = [];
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
    const symbolOf = this.files.FileIndexer.prototype.scipSymbol;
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
    if (this.links) {
      this.files.FileIndexer.prototype.scipSymbol = function (node) {
        const symbol = symbolOf.call(this, node);
        const project = driver.authoredProject;
        if (project && !symbol.isEmpty() && !symbol.isLocal()) {
          const source = node.getSourceFile();
          const own = this.globalSymbolTable.get(source);
          if (own && symbol.value.startsWith(own.value)) {
            // The producer asks for a class symbol when naming its constructor.
            for (const name of [symbol.value, `${symbol.value}\`<constructor>\`().`]) {
              if (!project.origins.has(name)) project.origins.set(name, new Map());
              const origins = project.origins.get(name);
              const file = real(source.fileName);
              if (!origins.has(file)) origins.set(file, new Set());
              origins.get(file).add(real(this.sourceFile.fileName));
            }
          }
        }
        return symbol;
      };
    }
    this.indexer.ProjectIndexer = class extends this.Stock {
      constructor(config, projectOptions, ...rest) {
        driver.authoredRoots.add(path.resolve(projectOptions.projectRoot));
        for (const file of config.fileNames) driver.reserved.add(real(file));
        let project;
        const bound = driver.links?.retained.bound;
        if (driver.links) {
          project = { said: new Map(), origins: new Map(), linked: false };
          driver.authoredProjects.push(project);
          const writeIndex = projectOptions.writeIndex;
          projectOptions = {
            ...projectOptions,
            globalCaches: false,
            writeIndex: (index) => {
              driver.observeAuthored(index, projectOptions.cwd, project);
              return writeIndex(index);
            },
          };
        }
        super(config, projectOptions, ...rest);
        if (project) {
          this.authoredProject = project;
          project.linked = driver.links.retained.bound > bound;
        }
        driver.observeProgramFiles(this.program);
      }

      index(...args) {
        driver.authoredProject = this.authoredProject;
        try {
          return super.index(...args);
        } finally {
          driver.authoredProject = undefined;
        }
      }
    };
    try {
      this.main.indexCommand(projects, options);
    } finally {
      this.ts.sys.readFile = readFile;
      this.files.FileIndexer.prototype.index = fileIndex;
      this.files.FileIndexer.prototype.scipSymbol = symbolOf;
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

  observeAuthored(index, cwd, project) {
    for (const document of index.documents) {
      const file = real(path.resolve(cwd, document.relative_path));
      const first = !this.authoredDocuments.has(file);
      this.authoredDocuments.add(file);
      const names = new Set();
      project.said.set(file, names);
      for (const occurrence of document.occurrences) {
        names.add(occurrence.symbol);
        if (first && (occurrence.symbol_roles & 1)) {
          if (!this.authoredDefinitions.has(occurrence.symbol)) {
            this.authoredDefinitions.set(occurrence.symbol, new Set());
          }
          this.authoredDefinitions.get(occurrence.symbol).add(file);
        }
      }
      for (const symbol of document.symbols) {
        for (const relationship of symbol.relationships) names.add(relationship.symbol);
      }
    }
  }

  checkAuthoredIdentities() {
    if (!this.links) return;
    for (const project of this.authoredProjects) {
      if (!project.linked) continue;
      for (const [name, origins] of project.origins) {
        // Meta is a descriptor suffix, not a colon inside a backtick-escaped name.
        const descriptors = name.replace(/^\S+ \S+ \S* \S* /, '').replace(/`(?:[^`]|``)*`/g, '');
        if (descriptors.includes(':')) continue;
        const definitions = this.authoredDefinitions.get(name);
        if (!definitions) continue;
        for (const [file, asked] of origins) {
          if (!definitions.has(file) && [...asked].some((source) => project.said.get(source)?.has(name))) {
            this.links.rejected = 'identity';
            return;
          }
        }
      }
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
    this.checkAuthoredIdentities();
    if (this.links?.rejection) {
      process.exitCode = 0;
      return;
    }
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
        const beforeOutside = this.links ? new Set(this.outside) : null;
        let state;
        if (this.links) {
          state = linkState();
          this.links.state = state;
        }
        let result;
        try {
          try {
            result = this.indexPackage(member, options);
          } catch (error) {
            if (!(error instanceof Skip) || error.reason !== 'identity' || !state?.bound) throw error;
            // Select exactly one attempt. R8's discarded reads must not poison either
            // the no-link retry or another member; v1 deliberately keeps its old reads.
            this.outside = beforeOutside;
            this.fileFailure = undefined;
            this.links.withoutLinks.add(member);
            this.links.state = null;
            state = null;
            result = this.indexPackage(member, options);
          }
        } catch (error) {
          this.rememberFatal(error);
          this.throwIfFatal();
          this.report.skipped.push([member, error instanceof Skip ? error.reason : 'failed', detail(error, this.root)]);
          if (state) this.links.retain(state);
          if (this.links?.rejection) break;
          continue;
        }
        // No output or count changes occur inside the recoverable package-error boundary.
        this.commitPackage(member, result, options.output);
        if (state) this.links.retain(state);
        if (this.links?.rejection) break;
      }
    } finally {
      this.ts.sys.readFile = readFile;
      this.files.FileIndexer.prototype.index = fileIndex;
      if (this.links) this.links.state = this.links.retained;
    }
    process.exitCode = this.links?.rejection || fs.existsSync(options.output) ? 0 : 1;
  }

  writeReport() {
    this.throwIfFatal();
    if (this.links) this.report.links = this.links.report();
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
