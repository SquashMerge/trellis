"use strict";
const assert = require("node:assert/strict");
const test = require("node:test");
const {existsSync, mkdirSync, realpathSync, rmSync, writeFileSync} = require("node:fs");
const {dirname, join} = require("node:path");
const {fork, spawn} = require("node:child_process");
const {once} = require("node:events");
const H = require("./sequence-harness.cjs");

// Readiness is an IPC hook after index has elected a detached daemon and serve
// has attached. No elapsed-time guess decides when to interrupt the suite.
if (process.env.TRELLIS_SEQUENCE_CLEANUP_CHILD === "1") {
  test.before(() => H.setup());
  test.after(async () => { await H.cleanup(); process.disconnect(); });
  test("owned sequence fixture", async () => {
    const paths = H.fixture();
    const indexed = await H.run(H.binary, ["index", "--workspace", paths.workspace], {env:paths.env});
    const server = await H.startDaemon(paths, indexed.json().status.revision.indexRevision);
    const listed = await H.run("ps", ["-axww", "-o", "pid=,args="]);
    const commands = new Set([H.binary, realpathSync(H.binary)].map(path => `${path} daemon`));
    const pids = listed.stdout.split("\n").map(line => line.trim().match(/^(\d+) (.*)$/))
      .filter(match => match && commands.has(match[2])).map(match => Number(match[1]));
    assert.equal(pids.length, 1, "fixture elected exactly its own daemon");
    const action = once(process, "message");
    process.send({pid:pids[0], servePid:server.child.pid, binary:H.binary, temp:paths.temp});
    const [message] = await action;
    if (message === "fail") throw new Error("deliberate fixture failure");
  });
} else {
  const alive = pid => { try { process.kill(pid, 0); return true; } catch { return false; } };
  // #661: kill(pid, 0) also finds a dead process that is not yet reaped. Its ps
  // row, without the environment, says which: stat Z is an unreaped zombie.
  const processRow = async pid => {
    try {
      const row = (await H.run("ps", ["-o", "pid=,ppid=,lstart=,stat=,command=", "-p", String(pid)])).stdout.trim();
      const stat = row.match(/^\d+\s+\d+\s+(?:\S+\s+){5}(\S+)/)?.[1] ?? "";
      return `${stat.startsWith("Z") ? "unreaped zombie" : "running"} (${row})`;
    } catch (error) { return `no ps row (${error.message.split("\n")[0]})`; }
  };
  let unrelatedPaths;
  test.before(async () => {
    await H.setup();
    unrelatedPaths = H.fixture();
  }, {timeout:960000});
  test.after(async () => {
    await H.cleanup();
    if (unrelatedPaths) rmSync(unrelatedPaths.temp, {recursive:true,force:true,maxRetries:10,retryDelay:100});
  });
  // #475: a child's process exit can be observed before its stdout is read. Here the
  // shell exits first and its background writer finishes stdout afterwards, so a
  // result taken at exit misses output the child wrote; run() keeps all of it.
  test("run returns a child's whole stdout, including output read after its exit", async () => {
    const result = await H.run("/bin/sh", ["-c", "printf '{\"a\":'; (sleep 0.2; printf '1}') & exit 0"]);
    assert.equal(result.stdout, '{"a":1}');
    assert.deepEqual(result.json(), {a:1});
    const truncated = await H.run("/bin/sh", ["-c", "printf '{\"a\":'; echo 'to stderr' >&2"]);
    assert.throws(() => truncated.json(), /sh -c .* exited 0 with unparseable stdout \(5 chars: .*\):\nto stderr\n$/s);
  });

  test("CLI index then serve builds the dependency catalog without explicit refresh", {timeout:150000}, async () => {
    const paths = H.fixture("function measured() { return 1; }\n", "anchor.js");
    let server;
    try {
      const files = {
        "Cargo.toml": "[package]\nname='browser-app'\nversion='0.1.0'\n[dependencies]\nlocal-library={path='vendor/local-library'}\n",
        "Cargo.lock": "version=4\n[[package]]\nname='browser-app'\nversion='0.1.0'\ndependencies=['local-library']\n[[package]]\nname='local-library'\nversion='0.1.0'\n",
        "vendor/local-library/Cargo.toml": "[package]\nname='local-library'\nversion='0.1.0'\n",
        "vendor/local-library/src/lib.rs": "pub fn candidate_only() {}\n",
      };
      for (const [relative, text] of Object.entries(files)) {
        const destination = join(paths.workspace, relative);
        mkdirSync(dirname(destination), {recursive:true});
        writeFileSync(destination, text);
      }
      const indexed = await H.run(H.binary, ["index", "--workspace", paths.workspace], {env:paths.env});
      const pin = indexed.json().status.revision;
      server = await H.startDaemon(paths, pin.indexRevision);
      let catalog;
      const deadline = Date.now() + 120000;
      do {
        const response = await H.api(server.base, paths.token, "GET", H.scoped(server.rootKey, "dependencies"));
        assert.equal(response.status, 200);
        catalog = response.data;
        if (catalog.state !== "loading") break;
        await new Promise(resolve => setTimeout(resolve, 25));
      } while (Date.now() < deadline);
      assert.equal(catalog.state, "ready", JSON.stringify(catalog));
      assert.deepEqual(catalog.workspaceRevision, pin);
      assert.equal(catalog.symbolCount, 1);
      const library = catalog.packages.find(pkg => pkg.name === "local-library");
      assert.ok(library, JSON.stringify(catalog));
      assert.equal(library.indexState, "complete");
      assert.equal(library.sourceState, "present");
      assert.equal(library.source, "workspace-path:vendor/local-library");
    } finally {
      await H.stopDaemon(server);
      rmSync(paths.temp, {recursive:true,force:true,maxRetries:10,retryDelay:100});
    }
  });
  test("detached cleanup rejects changed, gone and wrong-HOME identities before signals", async () => {
    const home = "/tmp/sequence-identity-home";
    const row = (start, selectedHome=home) => `123 ${start} S ${H.binary} daemon HOME=${selectedHome} PATH=/bin\n`;
    const first = "Mon Nov 2 10:00:00 2026", changed = "Mon Nov 2 10:00:01 2026";
    for (const observed of [row(changed), "", row(first, home+"-other")]) {
      const calls = [];
      await H.stopSuiteDaemons({homes:new Set([home]),
        runCommand:async (_command,args) => ({stdout:args.includes("-A") ? row(first) : observed}),
        signal:(...args)=>calls.push(args)});
      assert.deepEqual(calls,[]);
    }
    let reads = 0;
    const calls = [];
    await assert.rejects(H.stopSuiteDaemons({homes:new Set([home]), grace:0,
      runCommand:async () => ({stdout:++reads < 4 ? row(first) : row(changed)}),
      signal:(...args)=>calls.push(args)}), /ignored SIGTERM/);
    assert.deepEqual(calls,[[123,"SIGTERM"]],"identity changed immediately before escalation");
  });
  // #701: a signalled daemon that has died but is not yet reaped still holds its
  // PID: ps shows it as <defunct> (or, while exiting, without readable arguments),
  // and kill(pid, 0) still finds it. This helper reaps its daemon only when its
  // stdin closes, and the cleanup's own pause hook closes it once cleanup has
  // polled the unreaped daemon, so the window is held open on every run.
  test("detached cleanup waits until a signalled daemon is reaped, not only until it dies", {timeout:150000}, async () => {
    const paths = H.fixture();
    // A close-on-exec pipe reaches EOF once the daemon image has replaced the fork.
    const reaper = spawn("perl", ["-e", [
      "$| = 1; pipe(my $r, my $w) or die 'pipe';",
      "my $pid = fork() // die 'fork';",
      "if (!$pid) { close $r; open STDOUT, '>', '/dev/null'; open STDERR, '>', '/dev/null'; exec @ARGV; exit 127 }",
      "close $w; my $exec = <$r>; print \"$pid\\n\"; <STDIN>; waitpid($pid, 0); print \"reaped\\n\";",
    ].join(" "), H.binary, "daemon"], {env:paths.env, stdio:["pipe","pipe","pipe"]});
    let output = "", errors = "", pid, released = false;
    reaper.stdout.on("data", chunk => { output += chunk; });
    reaper.stderr.on("data", chunk => { errors += chunk; });
    reaper.stdin.on("error", () => {});
    const reaperExit = once(reaper, "exit");
    // "exit" can precede the last stdout data (#475); "close" fires only after
    // stdio has drained, so only then is missing output really missing.
    const reaperClosed = once(reaper, "close");
    const printed = async text => {
      while (!output.includes(text)) {
        await Promise.race([once(reaper.stdout, "data"),
          reaperClosed.then(([code]) => {
            if (!output.includes(text)) throw new Error(`reaper closed (${code}) before ${JSON.stringify(text)}: ${errors}`);
          })]);
      }
    };
    const zombie = async () => (await H.run("ps", ["-o", "stat=", "-p", String(pid)])).stdout.trim().startsWith("Z");
    try {
      await printed("\n");
      pid = Number(output.split("\n")[0]);
      assert.ok(pid > 0 && alive(pid), `reaper started the daemon: ${output}${errors}`);
      const signals = [];
      await H.stopSuiteDaemons({homes:new Set([paths.home]),
        signal:(target, name) => { signals.push([target, name]); process.kill(target, name); },
        pause:async ms => {
          if (!released && await zombie()) { released = true; reaper.stdin.end("\n"); }
          await new Promise(resolve => setTimeout(resolve, ms));
        }});
      assert.deepEqual(signals, [[pid, "SIGTERM"]], "cleanup found and signalled the daemon once");
      assert.equal(alive(pid), false, `test-owned daemon ${pid} leaked after cleanup`);
      assert.equal(released, true, "cleanup kept waiting while the dead daemon was unreaped");
      await printed("reaped\n");
    } finally {
      if (!released) {
        if (pid && alive(pid)) process.kill(pid, "SIGKILL");
        reaper.stdin.end("\n");
      }
      await reaperExit;
      rmSync(paths.temp, {recursive:true,force:true,maxRetries:10,retryDelay:100});
    }
  });
  for (const action of ["cleanup", "fail", "SIGTERM", "SIGINT"]) {
    test(`sequence harness cleans its detached daemon on ${action}`, {timeout:150000}, async () => {
      const child = fork(__filename, [], {env:{...process.env,TRELLIS_SEQUENCE_CLEANUP_CHILD:"1"}, stdio:["ignore","pipe","pipe","ipc"]});
      // Same command suffix, different suite binary: never stop this daemon.
      const unrelated = spawn(H.binary, ["daemon"], {env:unrelatedPaths.env,stdio:"ignore"});
      const unrelatedSpawned = once(unrelated, "spawn");
      let stderr = "", owned;
      child.stdout.resume();
      child.stderr.on("data", chunk => { stderr += chunk; });
      const exited = once(child, "exit", {signal:AbortSignal.timeout(120000)});
      try {
        await unrelatedSpawned;
        owned = await Promise.race([
          once(child, "message", {signal:AbortSignal.timeout(120000)}).then(([message]) => message),
          exited.then(([code, exitSignal]) => { throw new Error(`fixture exited before readiness (${code ?? exitSignal}): ${stderr}`); }),
        ]);
        assert.ok(alive(owned.pid), "detached fixture daemon is running before teardown");
        if (action.startsWith("SIG")) child.kill(action); else child.send(action);
        const [code, exitSignal] = await exited;
        // A leak names the daemon's state and how the fixture exited, so a
        // cleanup that failed early is not hidden behind the leak (#661).
        const exit = `fixture exited ${code ?? exitSignal}; stderr: ${stderr}`;
        if (alive(owned.pid)) assert.fail(`test-owned daemon ${owned.pid} leaked after ${action}: ${await processRow(owned.pid)}; ${exit}`);
        assert.equal(alive(owned.servePid), false, `owned serve client is stopped before daemon inventory; ${exit}`);
        assert.equal(code, action === "SIGTERM" ? 143 : action === "SIGINT" ? 130 : action === "fail" ? 1 : 0, exit);
        assert.equal(existsSync(dirname(owned.binary)), false, "suite binary is removed only after daemon exit");
        assert.ok(alive(unrelated.pid), "unrelated process survives fixture cleanup");
      } finally {
        await Promise.all([H.stopDaemon({child:unrelated}), H.stopDaemon({child})]);
        if (owned) {
          // The child suite owns cleanup. Never signal cached grandchild PIDs.
          if (existsSync(owned.binary)) await H.stopSuiteDaemons({suiteBinary:owned.binary, homes:new Set([join(owned.temp,"home")])});
          rmSync(owned.temp, {recursive:true,force:true,maxRetries:10,retryDelay:100});
          rmSync(dirname(owned.binary), {recursive:true,force:true});
        }
      }
    });
  }
}
