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
const MAX_REFUSAL_SAMPLES = 20;
const SOURCE = /\.([cm]?[jt]s|[jt]sx)$/;
// Emission matches capture_records::SCRIPT_EXTENSIONS.
const CAPTURED_SOURCE = /\.(js|mjs|cjs|jsx|ts|tsx|mts|cts)$/;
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
const inModules = (file) => file.split(/[\\/]/).some((part) => part.toUpperCase() === 'NODE_MODULES');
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

function invalidEntryText(manifest) {
  const pending = ['main', 'types', 'typings', 'typesVersions', 'exports', 'imports']
    .map((field) => manifest[field]);
  while (pending.length) {
    const value = pending.pop();
    if (typeof value === 'string' && !text(value)) return true;
    if (value && typeof value === 'object') {
      for (const [key, entry] of Object.entries(value)) {
        if (!text(key)) return true;
        pending.push(entry);
      }
    }
  }
  return false;
}

// A component that stays one component when TypeScript fills a wildcard with it and normalizes
// the path. `\` is a slash to TypeScript, `c:/` and URLs are absolute, and `$` can stand for
// other text, because TypeScript fills the wildcards of `typesVersions` and `paths` with
// `String.replace`.
const plainPart = (part) => part !== '' && part !== '.' && part !== '..' && !/[\\:$*]/.test(part)
  && part.toUpperCase() !== 'NODE_MODULES';

// The run's copy holds a member's link in another folder than an install may, so a path that
// climbs out of the member means different files in the two. Accept a manifest only if all its
// entries have forms that can't leave the member, whichever of them TypeScript takes.
//
// A wildcard stands for part of the import's subpath, or of `main` or a types entry. Those
// consist of plain parts, and a key that is `*` or ends in `/*` takes whole parts of them. A
// target that puts whole parts at the start of a component can then only lead further down.
// `exports` may have its star anywhere, as in `./*.js` or `./icons/icon-*.js`: TypeScript rejects
// a `.` or `..` part in what a wildcard of `exports` takes, so only a part with dots beside the
// star could still become one.
function entriesStayInMember(manifest, inside) {
  const map = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
  if (!map(manifest)) return false;
  const fixed = (value) => !/[\\:$*]/.test(value) && !value.startsWith('/')
    // A path may not leave the member on the way either: it could only come back in one place.
    && value.split('/').every((_, index, parts) => inside(parts.slice(0, index + 1).join('/')));
  const target = (value) => {
    if (typeof value !== 'string') return false;
    if (!value.includes('*')) return fixed(value);
    const [before, after, ...more] = value.split('*');
    return !more.length && !/[\\:$]/.test(value) && !after.split('/').includes('..')
      && (before === '' || before === './'
        || (before.endsWith('/') && before.replace(/^\.\//, '').slice(0, -1).split('/').every(plainPart)));
  };
  const key = (value) => !value.includes('*') || /^(?:[^*]*\/)?\*$/.test(value);
  const exportKey = (value) => value.split('*').length <= 2;
  const exportTarget = (value) => {
    if (typeof value !== 'string' || !value.includes('*')) return target(value);
    return value.startsWith('./') && value.split('*').length === 2
      && value.slice(2).split('/').every((part) => part.includes('*')
        ? !/[\\:$]/.test(part) && part.split('*').every((piece) => !/^\.+$/.test(piece)) : plainPart(part));
  };
  const plain = [manifest.main, manifest.types, manifest.typings].filter((value) => value !== undefined);
  if (!plain.every((value) => typeof value === 'string' && fixed(value))) return false;
  const versions = manifest.typesVersions;
  if (versions !== undefined && !(map(versions)
    && plain.every((value) => !value.split('/').includes('..'))
    && Object.values(versions).every((paths) => map(paths) && Object.entries(paths).every(([from, list]) =>
      key(from) && Array.isArray(list) && list.every(target))))) return false;
  const pending = manifest.exports === undefined ? [] : [manifest.exports];
  while (pending.length) {
    const value = pending.pop();
    if (Array.isArray(value)) {
      for (const entry of value) pending.push(entry);
    } else if (map(value)) {
      if (!Object.keys(value).every(exportKey)) return false;
      for (const entry of Object.values(value)) pending.push(entry);
    } else if (value !== null && value !== false && !exportTarget(value)) return false;
  }
  return true;
}

// Whether a wildcard in a `paths` target can complete a `node_modules` component for an import
// of a linked name. The wildcard takes plain parts of the import, but the key can cut the first
// and the last of them. If the star begins within the name and nothing cuts its end, the first
// part is known.
function wildcardMakesModules(key, value, names) {
  const [start, end = ''] = key.split('*');
  const first = [...names].flatMap((name) =>
    start === name || start.startsWith(`${name}/`) ? ['']
      : name.startsWith(start) ? [end ? '' : name.slice(start.length).split('/')[0].toUpperCase()] : []);
  if (!first.length) return false;
  const cutsFirst = start !== '' && !start.endsWith('/');
  const cutsLast = end !== '' && !end.startsWith('/');
  return value.toUpperCase().split(/[\\/]/).some((part) => {
    const star = part.indexOf('*');
    if (star < 0) return false;
    const [before, after] = [part.slice(0, star), part.slice(star + 1)];
    return ((before !== '' || cutsFirst) && first.some((text) => 'NODE_MODULES'.startsWith(before + text)))
      || ('NODE_MODULES'.endsWith(after) && (after !== '' || cutsLast));
  });
}

const MAX_IGNORE_PATTERN = 1024;
// About a minute of matching. Ordinary ignore files need far less.
const MAX_IGNORE_STEPS = 200_000_000;

// A matcher for the refusal hints of one ignore line: `?` and `*` stay in a path component, and
// a match may end at any component. A regular expression can backtrack over the path once per
// star, so it only serves patterns with few of them. For the others, the set of reachable
// pattern positions is kept: at most the pattern's length times the path's. A longer pattern
// matches every path, which refuses the link. So does every pattern once the run's budget of
// steps is used up.
function ignoreMatcher(line, budget) {
  if (line.length > MAX_IGNORE_PATTERN) return () => true;
  const anchored = line.replace(/\/$/, '').includes('/');
  const parts = line.replace(/^\//, '').replace(/\/+$/, '').replace(/\[[^\]]*\]|\\./g, '?')
    .match(/\*\*\/|\*\*|[^]/g) || [];
  if (parts.filter((part) => part.startsWith('*')).length + (anchored ? 0 : 1) <= 2) {
    const source = parts.map((part) => part === '**/' ? '(?:.*/)?' : part === '**' ? '.*'
      : part === '*' ? '[^/]*' : part === '?' ? '[^/]' : part.replace(/[.+^${}()|[\]\\]/, '\\$&'));
    const pattern = new RegExp(`${anchored ? '^' : '(?:^|/)'}${source.join('')}(?:/|$)`);
    // Two places to backtrack can cost the square of the path's length, but at far less than a
    // step each.
    const wide = parts.some((part) => part.startsWith('**'));
    const square = parts.filter((part) => part.startsWith('*')).length + (wide && !anchored ? 1 : 0) > 1;
    return (file) => (budget.steps -= 1 + Math.floor(file.length * (square ? file.length : 1) / 64)) < 0
      || pattern.test(file);
  }
  // '**/' is empty or ends at a slash: its second position waits for that slash.
  const tokens = parts.flatMap((part) => part === '**/' ? ['**/', 'slash'] : [part]);
  return (file) => {
    if (budget.steps < 0) return true;
    let live = new Set();
    const add = (set, at) => {
      for (;;) {
        if (set.has(at)) return;
        set.add(at);
        if (tokens[at] === '**/') {
          set.add(at + 1);
          at += 2;
        } else if (tokens[at] === '*' || tokens[at] === '**') at++;
        else return;
      }
    };
    add(live, 0);
    for (let index = 0; index < file.length; index++) {
      const char = file[index];
      if (char === '/' && live.has(tokens.length)) return true;
      const next = new Set();
      budget.steps -= 1 + live.size;
      if (budget.steps < 0) return true;
      for (const at of live) {
        const token = tokens[at];
        if (token === 'slash') {
          next.add(at);
          if (char === '/') add(next, at + 1);
        } else if (token === '**' || (token === '*' && char !== '/')) add(next, at);
        else if (token === char || (token === '?' && char !== '/')) add(next, at + 1);
      }
      if (char === '/' && !anchored) add(next, 0);
      live = next;
    }
    return live.has(tokens.length);
  };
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
  if (Object.hasOwn(table, 'generated')) fields.push('generated');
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
  if (Object.hasOwn(table, 'generated') && table.generated !== true) throw new Error('generated is not true');
  if (table.generated && ts.version !== TYPESCRIPT) throw new Error(`requires TypeScript ${TYPESCRIPT}, found ${ts.version}`);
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
  }
  if (links || table.generated) {
    // TypeScript's exports are accessors. Install the project-host adapters before the
    // producer loads it, rather than modifying TypeScript or the producer's source.
    const root = fs.realpathSync(process.cwd());
    load.cache[load.resolve('typescript')].exports = {
      ...ts,
      ...(links && { createCompilerHost: (...parameters) => links.createCompilerHost(...parameters) }),
      ...(table.generated && {
        createProgram: (...parameters) => {
          const program = ts.createProgram(...parameters);
          scopeAmbientModules(ts, program, root);
          return program;
        },
      }),
    };
  }
  const files = load('./FileIndexer');
  if (table.generated) hideAmbientMarks(files.FileIndexer);
  return {
    ts, realpathErrors, links, table, members, configs, overlay,
    scip: load('./scip').scip,
    cli: load('./CommandLineOptions'),
    main: load('./main'),
    indexer: load('./ProjectIndexer'),
    files,
    Packages: load('./Packages').Packages,
  };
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

function linkState() {
  return { bound: 0, refusedTotals: new Map(), refused: new Map(),
    projectsWithout: 0, reliedOn: new Map(), overflow: false };
}

function emptyLinkReport() {
  return { bound: 0, refusedTotals: {}, refused: [], projectsWithout: 0,
    reliedOn: [], withoutLinks: [], rejected: null };
}

const refusalOrder = (a, b) => byteOrder(a[0], b[0]) || byteOrder(a[1], b[1]) || byteOrder(a[2], b[2]);

function sampleRefusal(state, row) {
  const key = JSON.stringify(row.slice(0, 3));
  const previous = state.refused.get(key);
  if (previous) {
    previous[3] += row[3];
    return;
  }
  if (state.refused.size === MAX_REFUSAL_SAMPLES) {
    let last;
    for (const entry of state.refused) {
      if (!last || refusalOrder(entry[1], last[1]) > 0) last = entry;
    }
    if (refusalOrder(row, last[1]) >= 0) return;
    state.refused.delete(last[0]);
  }
  state.refused.set(key, [...row]);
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
    const seam = globalThis[Symbol.for('trellis.test.workspaceLinks')];
    this.maximum = seam?.maxReliedOn ?? MAX_RELIED_ON;
    const budget = { steps: seam?.maxIgnoreSteps ?? MAX_IGNORE_STEPS };
    this.ignoredPaths = new Map();
    this.ignored = table.ignore.map(([folder, lines]) => [folder, lines.flatMap((line) => {
      line = line.trim();
      if (!line || line.startsWith('#') || line.startsWith('!')) return [];
      return [ignoreMatcher(line, budget)];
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
    if (!this.ignoredPaths.has(relative)) {
      this.ignoredPaths.set(relative, this.ignored.some(([folder, patterns]) => under(relative, folder)
        && patterns.some((matches) => matches(folder ? relative.slice(folder.length + 1) : relative))));
    }
    if (this.ignoredPaths.get(relative)) return 'ignored';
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
    for (const [reason, count] of state.refusedTotals) {
      kept.refusedTotals.set(reason, (kept.refusedTotals.get(reason) || 0) + count);
    }
    for (const row of state.refused.values()) sampleRefusal(kept, row);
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
      refusedTotals: Object.fromEntries([...state.refusedTotals].sort(([a], [b]) => byteOrder(a, b))),
      refused: [...state.refused.values()].sort(refusalOrder),
      projectsWithout: state.projectsWithout,
      reliedOn: state.overflow ? [] : [...state.reliedOn.values()].sort((a, b) =>
        byteOrder(a[0], b[0]) || byteOrder(a[1], b[1])),
      withoutLinks: [...this.withoutLinks].sort(byteOrder),
      rejected: this.rejection,
    };
  }

  // Yarn can put a member's link in the importer's own `node_modules` or hoist it to a folder
  // above, usually the root. That also holds for a name that only the root declares, because of
  // peer dependencies. An import that reads past the link can get another file in each place, so
  // it counts only if every place gives the same one.
  resolve(spec, file, options, redirect, mode, slot, name, member, state) {
    const slots = [slot];
    for (let dir = slot; dir !== '';) {
      dir = dir.includes('/') ? path.dirname(dir) : '';
      if (dir === '' || this.members.has(dir)) slots.push(dir);
    }
    const found = [];
    for (const at of slots) {
      let attempt;
      try {
        attempt = this.resolveAt(spec, file, options, redirect, mode, at, name, member);
        // For the file's module format, TypeScript later reads the manifest nearest to it.
        if (attempt.result) {
          this.ts.getPackageScopeForPath(path.dirname(attempt.result.resolvedModule.resolvedFileName),
            this.ts.getTemporaryModuleResolutionState(undefined, this.ts.sys, options));
        }
      } catch (error) {
        // TypeScript reads JSON with comments, and `exports`, by recursion.
        if (!(error instanceof RangeError) || !/call stack/i.test(error.message)) throw error;
        attempt = { why: 'outsideMember' };
      }
      if (attempt.why) return attempt;
      found.push(attempt);
    }
    const identity = ({ result: { resolvedModule: to } }) =>
      JSON.stringify([to.resolvedFileName, to.extension, to.packageId]);
    if (found.some((attempt) => identity(attempt) !== identity(found[0]))) return { why: 'outsideMember' };
    for (const { relied } of found) for (const [path, kind] of relied) this.rely(state, path, kind);
    return found[0];
  }

  resolveAt(spec, file, options, redirect, mode, slot, name, member) {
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
      if (single && nm !== at && inside(path.relative(root, dir))) {
        otherSlots.push(`${nm}/${name}`);
        // TypeScript asks for the scope's folder first, if a preset has made this `node_modules`.
        expected.add(path.dirname(`${nm}/${name}`));
      }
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
    let unproven;
    const see = (file, exists, kind) => {
      if (!text(file)) {
        missed.push('uncaptured');
        return false;
      }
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
        const exists = see(file, text(file) && ts.sys.fileExists(map(file)), 'file');
        if (exists && SOURCE.test(file)) {
          chosen = file;
          before = missed.length;
          reliedBefore = relied.length;
        }
        return exists;
      },
      readFile: (file) => {
        if (!text(file)) {
          missed.push('uncaptured');
          return undefined;
        }
        const bytes = ts.sys.readFile(map(file));
        if (bytes !== undefined && linked(file) && path.basename(file) === 'package.json') {
          let manifest = null;
          try {
            manifest = JSON.parse(bytes);
          } catch {
            // TypeScript also reads entries from JSON with comments or trailing commas.
          }
          if (manifest && invalidEntryText(manifest)) unproven ??= 'uncaptured';
          else if (!entriesStayInMember(manifest, (entry) =>
            linked(path.resolve(path.dirname(file), entry)))) unproven ??= 'outsideMember';
        }
        return bytes;
      },
      directoryExists: (file) => file === at || file === path.dirname(link)
        || see(file, text(file) && ts.sys.directoryExists(map(file)), 'folder'),
      realpath: (file) => ts.sys.realpath(map(file)),
      getCurrentDirectory: () => root,
      useCaseSensitiveFileNames: ts.sys.useCaseSensitiveFileNames,
    };
    const result = ts.resolveModuleName(spec, file, options, host, undefined, redirect, mode);
    const resolved = result.resolvedModule;
    const selected = resolved && chosen === (resolved.originalPath || resolved.resolvedFileName);
    const failure = (selected ? missed.slice(0, before) : missed)[0];
    if (!resolved) return { why: unproven || failure || 'uncaptured' };
    if (!resolved.originalPath || !linked(resolved.originalPath)) return { why: 'notThroughMember' };
    if (unproven || failure) return { why: unproven || failure };
    if (!resolved.resolvedFileName.startsWith(`${target}/`) || this.inModules(resolved.resolvedFileName)) {
      return { why: 'outsideMember' };
    }
    if (!SOURCE.test(resolved.resolvedFileName)) return { why: 'uncaptured' };
    const relative = path.relative(root, resolved.resolvedFileName);
    if (this.table.notCaptured.some((omitted) => under(relative, omitted))) return { why: 'uncaptured' };
    if (!/\.([cm]?ts|tsx)$/.test(resolved.resolvedFileName) && !single) return { why: 'notSingle' };
    return { result, relied: selected ? relied.slice(0, reliedBefore) : relied };
  }

  createCompilerHost(options, ...rest) {
    const { ts, root, state } = this;
    const host = ts.createCompilerHost(options, ...rest);
    if (!state) return host;
    const from = options.baseUrl || options.pathsBasePath || root;
    const effective = (file) => path.resolve(root, from, file);
    const disabled = options.preserveSymlinks ? 'preserveSymlinks'
      : options.baseUrl && this.inModules(effective('.')) ? 'baseUrl'
        // TypeScript reports a `paths` value that isn't a list of strings, but keeps it.
        : Object.entries(options.paths || {}).some(([key, paths]) => !Array.isArray(paths)
          || paths.some((file) => typeof file !== 'string' || this.inModules(effective(file))
            || wildcardMakesModules(key, file, this.names)))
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
      if (text(spec) && !this.names.has(name) && !spec.startsWith('#')) return ordinary();
      const dir = path.dirname(real(file));
      const key = `${dir}\0${spec}\0${mode}`;
      if (!memo.has(key)) {
        let why = !text(spec) ? 'importText' : disabled || (spec.startsWith('#') ? 'imports'
          : spec !== `${name}/` && !parts.every(plainPart) ? 'importText' : null);
        let decision;
        if (!why) {
          const owner = this.owner(dir);
          const declared = Object.hasOwn(this.table.declared, owner) ? this.table.declared[owner] : {};
          const mentions = Object.hasOwn(this.table.mentions, owner) ? this.table.mentions[owner] : [];
          let member;
          if (owner === null) why = 'boundary';
          else if (Object.hasOwn(declared, name)) {
            member = declared[name];
          } else if (Object.hasOwn(this.table.rootDeclared, name)
              && !mentions.includes(name)
              && !(Object.hasOwn(this.table.rootFallbackDenied, owner)
                && this.table.rootFallbackDenied[owner].includes(name))) {
            member = this.table.rootDeclared[name];
          } else why = 'undeclared';
          if (!why) {
            decision = this.resolve(spec, file, opts, redirect, mode, owner, name, member, state);
            why = decision.why;
          }
        }
        if (why) {
          // A folder outside the checkout has no path in the report.
          const relative = path.relative(root, dir);
          const folder = inside(relative) ? relative : '';
          const displayed = Buffer.from(spec, 'utf8').toString('utf8').replaceAll('\0', '\uFFFD');
          state.refusedTotals.set(why, (state.refusedTotals.get(why) || 0) + 1);
          sampleRefusal(state, [why, displayed, folder, 1]);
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

/** The real path of `file`. `known`, if given, remembers it, but never the fallback of a failed lookup. */
function real(file, known) {
  try {
    const answer = fs.realpathSync.native(file);
    known?.set(file, answer);
    return answer;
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
      // The hook runs for every named symbol, so it looks each path up once (#2111). The answers
      // can't change here: the checkout is this run's private copy, and the overlay comes later.
      const known = new Map();
      const realOnce = (file) => known.get(file) ?? real(file, known);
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
              const file = realOnce(source.fileName);
              if (!origins.has(file)) origins.set(file, new Set());
              origins.get(file).add(realOnce(this.sourceFile.fileName));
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
