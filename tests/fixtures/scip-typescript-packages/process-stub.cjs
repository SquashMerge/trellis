'use strict';
// A process stand-in, not a compiler. exec's test-support seam supplies the original
// TypeScript argv; the native Node executable, controlled cwd and all run gates stay real.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const mode = JSON.parse(fs.readFileSync(process.env.TRELLIS_TEST_PACKAGE_PROCESS_MODE, 'utf8'));
function installCompilerFault() {
  // With --require this fixture leaves the real producer in charge. Observe one earlier
  // completed file, then throw at the later file or project, after it has buffered output.
  const Module = require('node:module');
  const load = Module._load;
  const patched = new WeakSet();
  const log = (event, file) => {
    const relative = path.relative(process.cwd(), file);
    if (!relative.startsWith('../')) fs.appendFileSync(mode.log, `${event}:${relative}\n`);
  };
  Module._load = function (request, ...rest) {
    const loaded = load.call(this, request, ...rest);
    for (const name of ['FileIndexer', 'ProjectIndexer']) {
      const type = loaded?.[name];
      if (!type || patched.has(type)) continue;
      patched.add(type);
      const index = type.prototype.index;
      type.prototype.index = function (...args) {
        const file = name === 'FileIndexer' ? this.input.path
          : this.config.fileNames.find((file) => file.endsWith(`/${mode.path}`));
        if (file?.endsWith(`/${mode.path}`)
            && ((name === 'FileIndexer' && mode.compilerFault === 'file')
              || (name === 'ProjectIndexer' && mode.compilerFault === 'project'))) {
          log('fault', file);
          throw new Error(`injected package ${mode.compilerFault} failure`);
        }
        const result = index.apply(this, args);
        if (name === 'FileIndexer') log('file', file);
        return result;
      };
    }
    return loaded;
  };
}

function files(dir, prefix = '') {
  const result = {};
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const name = prefix + entry.name;
    if (entry.isDirectory()) Object.assign(result, files(path.join(dir, entry.name), `${name}/`));
    else result[name] = fs.readFileSync(path.join(dir, entry.name)).toString('hex');
  }
  return result;
}

function runProcess() {
  const args = process.argv.slice(2);
  const wrapped = path.basename(args[0]) === 'driver.cjs';
  const table = wrapped ? JSON.parse(fs.readFileSync(args[2], 'utf8')) : null;
  const report = wrapped ? args[3] : null;
  const output = args[args.indexOf('--output') + 1];
  const hash = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');
  try {
    if (mode.dump) {
      fs.writeFileSync(mode.dump, JSON.stringify({
        argv: args, execArgv: process.execArgv, cwd: process.cwd(), files: files(process.cwd()),
        table, packageInputs: fs.existsSync(path.resolve(process.cwd(), '../producer-config/package-projects')),
        overlay: table?.overlay.map((entry) => ({
          to: entry.to,
          bytes: fs.readFileSync(path.resolve(path.dirname(args[2]), entry.from)).toString('hex'),
          sha256: hash(fs.readFileSync(path.resolve(path.dirname(args[2]), entry.from))),
        })),
      }));
    }
    if (mode.fault === 'output') {
      fs.mkdirSync(output);
      fs.writeFileSync(output, 'not writable as a file');
    }
    fs.writeFileSync(output, Buffer.from(mode.artifact, 'hex'));
    if (mode.fault === 'EIO' || mode.fault === 'ENOSPC') {
      const error = new Error(`injected ${mode.fault}`);
      error.code = mode.fault;
      throw error;
    }
    if (mode.grow) fs.appendFileSync(output, Buffer.alloc(mode.grow));
    if (mode.hang) {
      setInterval(() => {}, 1000);
    } else {
      if (wrapped && mode.fault !== 'missingReport') {
        const result = mode.report ?? {
          version: 1, authored: 'documents', tried: table.candidates.length,
          configs: table.candidates.length, nothingToAdd: table.candidates.length,
          ran: [], skipped: [],
        };
        if (mode.fault === 'report') fs.mkdirSync(report);
        fs.writeFileSync(report, mode.fault === 'malformedReport' ? '{' : JSON.stringify(result));
      }
      process.exitCode = mode.exit ?? 0;
    }
  } catch (error) {
    console.error(error.code ?? error.message);
    process.exitCode = 1;
  }
}

if (mode.compilerFault) installCompilerFault();
else runProcess();
