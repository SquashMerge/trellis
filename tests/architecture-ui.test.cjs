"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const source = fs.readFileSync(path.join(__dirname, "../web/architecture.js"), "utf8");
// With the checks the controller shares with the Herdr mod (dto-core.js), which it reads when an answer arrives.
const pinSource = ["../web/index-pin.js", "../web/dto-core.js"].map(file => fs.readFileSync(path.join(__dirname, file), "utf8")).join("\n");
const pin = {indexGeneration:"12345678-1234-4123-8123-123456789abc",indexRevision:1};
const descendants = node => [node, ...node.children.flatMap(descendants)];
const text = node => descendants(node).map(item => item.textContent).join(" ");
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => {resolve = yes; reject = no;}); return {promise, resolve, reject}; };
const identity = (path, sourceSetId = "workspace") => ({sourceSetId,language:"rust",path,sid:`sid:${sourceSetId}:${path}`});
function fixture(aggregate = "max", hash = "rules-one", role = "production") {
  const a = identity("src/a.rs"), b = identity("src/b.rs");
  const site = {role:"production",relationKind:"rust_path",spelling:"crate::b",lines:{start:2,end:2},range:{start:10,end:18},ownerSyntaxId:"owner",callId:null};
  const pair = {source:a,target:b,count:7,sites:[site],omittedSites:6,evidenceTier:"syntax",semanticSites:0};
  return {...pin,state:"ready",rulesFile:{path:".trellis/rules.toml",source:"checkout-config",contentHash:hash},
    aggregate,role,workbench:true,metricsVersion:"metrics:v1",evidenceTier:"syntax",semanticComplete:false,
    layers:[{name:"UI",order:1,shared:false},{name:"Storage",order:2,shared:false}],
    modules:[{identity:a,layer:"UI",physicalLines:4,declarationCount:2,roleCounts:{production:2,test:1},metrics:{cognitive:3,cyclomatic:4,maintainabilityIndex:80,halstead:{volume:12},fanIn:{value:null,unavailable:"not-measured"}},revisionId:"revision-a",contentHash:"hash-a",provenanceId:"native"},
      {identity:b,layer:"Storage",physicalLines:8,declarationCount:0,roleCounts:{production:0,test:2},metrics:{cognitive:null,cyclomatic:null},revisionId:"revision-b",contentHash:"hash-b",provenanceId:"native"}],
    edges:[{sourceLayer:"UI",destinationLayer:"Storage",role:"production",count:7,status:"conforms",excepted:false,exceptionReason:null,pairs:[pair]},
      {sourceLayer:"Storage",destinationLayer:"UI",role:"test",count:2,status:"deviates",excepted:false,exceptionReason:null,pairs:[]}],
    references:{production:[pair],tests:[],unresolved:[],counts:{mappedSites:9,unresolvedSites:0},coverage:[{layer:"UI",role:"production",sites:7,mappedSites:7,unresolvedSites:0},{layer:"Storage",role:"test",sites:2,mappedSites:2,unresolvedSites:0}],limitations:["Structural mapping is not binding."]},rules:{instances:[],testOnly:[],counts:{comparable:0,conforms:0,deviates:0,unknown:0,excepted:0},unassignedCount:0},exceptionCount:0,apps:[],noApp:null,interfaces:[]};
}
// The daemon's paged detail route (#448), answered from the last full fixture. The
// controller receives only the summary (the harness strips the detail arrays).
const flush = () => new Promise(resolve => setImmediate(resolve));
// The daemon's bounded edge key (#917): a SHA-256 of the edge's whole identity.
const edgeKey = edge => require("node:crypto").createHash("sha256")
  .update(JSON.stringify([edge.sourceLayer, edge.destinationLayer, edge.role, edge.status, !!edge.excepted, edge.exceptionReason ?? null])).digest("hex");
function emulateDetails(full, url, edgePairs) {
  const query = new URL(url, "http://local").searchParams, kind = query.get("kind");
  const layerOf = id => full.modules.find(module => JSON.stringify(module.identity) === JSON.stringify(id))?.layer ??
    full.references.externalPackages?.find(item => JSON.stringify(item.identity) === JSON.stringify(id))?.layer ?? null;
  const is = (value, key) => !query.has(key) || value === query.get(key);
  let items = [];
  if (kind === "instances") {
    items = [["production", full.rules.instances], ["test", full.rules.testOnly]].filter(([role]) => is(role, "role"))
      .flatMap(([role, rows]) => rows.map(instance => ({role, instance}))).filter(({instance:r}) =>
        is(r.rule, "rule") && is(r.status, "status") && is(String(!!r.excepted), "excepted") && is(r.exceptionReason, "exceptionReason") &&
        is(r.sourceLayer, "sourceLayer") && is(r.destinationLayer, "destinationLayer") &&
        (!query.has("layer") || [r.sourceLayer, r.destinationLayer].includes(query.get("layer"))) &&
        (!query.has("path") || [r.target?.path, r.destination?.path].includes(query.get("path"))));
  } else if (kind === "pairs") {
    items = [["production", full.references.production], ["test", full.references.tests]].filter(([role]) => is(role, "role"))
      .flatMap(([role, rows]) => rows.map(pair => ({role, sourceLayer:layerOf(pair.source), targetLayer:layerOf(pair.target), pair}))).filter(item =>
        (!query.has("path") || [item.pair.source.path, item.pair.target.path].includes(query.get("path"))) &&
        is(JSON.stringify(item.pair.source), "source") && is(JSON.stringify(item.pair.target), "target") &&
        (!query.has("layer") || [item.sourceLayer, item.targetLayer].includes(query.get("layer"))) &&
        (!query.has("unlayered") || item.sourceLayer === null || item.targetLayer === null || item.sourceLayer === item.targetLayer));
  } else if (kind === "edge") {
    // #917: one summary edge's pairs, by its whole identity; an unknown edge is a typed 404.
    const found = edgePairs.get(query.get("key"));
    if (!found?.length) throw Object.assign(new Error("No such Architecture edge at this pin and rules file"), {status:404, code:"not_found"});
    items = found;
  } else if (kind === "interfaces") {
    items = (full.interfaceRows || []).filter(item => is(item.client, "client") && is(item.server, "server") && is(item.list, "list"));
  } else items = full.references.unresolved.filter(item => is(item.source.path, "path"));
  const offset = Number(query.get("offset")), limit = Number(query.get("limit") || 100);
  return {payload:{indexGeneration:query.get("indexGeneration"), indexRevision:Number(query.get("indexRevision")),
    rulesFile:{contentHash:query.get("rulesHash")}, kind, offset, total:items.length,
    nextOffset:offset + limit < items.length ? offset + limit : null, items:items.slice(offset, offset + limit)}};
}
function harness(extra = {}) {
  const elements = new Map(), calls = [], detailCalls = [], renders = [], reads = [], conflicts = [], timers = [], edgePairs = new Map(), sequences = [];
  let context = {rootKey:"checkout-one",session:1,pin}, response = async () => ({payload:fixture(),catchingUp:false}), full = null, detailError = null, detailGate = null;
  // Created nodes with an id (the inspector's review chips, #449) resolve by that id; the newest wins.
  const created = [];
  const document = {querySelector:() => null,getElementById:id => {
    const made = created.findLast(item => item.id === id);
    if (made) return made;
    if (!elements.has(id)) elements.set(id, node(id)); return elements.get(id);
  },createElement:tag => { const item = node(tag); created.push(item); return item; }};
  function node(tagName) {
    return {tagName,textContent:"",children:[],dataset:{},attrs:{},listeners:{},hidden:false,value:"",checked:false,
      append(...items) {this.children.push(...items);},replaceChildren(...items) {this.children = [...items];this.textContent="";},
      setAttribute(key,value) {this.attrs[key]=String(value);},focus() {},style:{},
      after(...items) {this.following = [...(this.following || []), ...items];},
      addEventListener(name,fn) {(this.listeners[name] ||= []).push(fn);},
      async fire(name) {for (const fn of this.listeners[name] || []) await fn({target:this});}};
  }
  const get = document.getElementById;
  let renderer = async (_container, view, options) => {renders.push({view,options}); return {status:"ready"};};
  const window = {TrellisArchitecturePele:{render:(...args) => renderer(...args)}};
  const inspector = {
    clear:() => {get("architecture-inspector").hidden=true;get("architecture-inspector-content").replaceChildren();},
    show:() => {get("architecture-inspector").hidden=false;},
  };
  vm.runInNewContext(pinSource + "\n" + fs.readFileSync(path.join(__dirname, "../web/metric-heat.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-apps.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-display.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/deviations-model.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-deviations.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-drawing.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-app-columns.js"), "utf8") + "\n" + fs.readFileSync(path.join(__dirname, "../web/architecture-inspector.js"), "utf8") + "\n" + source, {window,document,URLSearchParams,console,setTimeout:(run,delay) => {timers.push({run,delay}); return timers.length;},clearTimeout:id => {if (id) timers[id-1].run = null;}});
  const controller = window.TrellisArchitecture.create({inspector, request:async (url,current,options) => {
    if (url.startsWith("/api/architecture/details?")) { detailCalls.push({url,current}); if (detailError) throw detailError; if (detailGate) await detailGate; return emulateDetails(full, url, edgePairs); }
    calls.push({url,current,options}); const data = await response(url,options);
    if (!url.startsWith("/api/architecture?") || !data?.payload?.references) return data;
    // The daemon sends the summary; only the detail emulation sees the full arrays.
    full = data.payload;
    const {production, tests, unresolved, modules, ...references} = full.references;
    const {instances, testOnly, unassigned, externalPackages, ...rules} = full.rules;
    // #917: summary edges carry no pairs; the edge kind pages them. The pairs move to the
    // emulation, and the test's own edge objects stay the ones the controller draws.
    for (const edge of full.edges || []) {
      edge.key ??= edgeKey(edge);
      if (Object.hasOwn(edge, "pairs")) { edgePairs.set(edge.key, edge.pairs); delete edge.pairs; }
    }
    return {...data, payload:{...full, references, rules}};
  },context:() => context,
    readSource:(site,revision,current) => reads.push({site,revision,current}),openSequence:(...args) => sequences.push(args),onConflict:() => conflicts.push(true), ...extra});
  const button = label => {const found = descendants(get("architecture-inspector-content")).find(item => item.tagName === "button" && item.textContent === label);assert.ok(found, `Missing ${label}`);return found;};
  return {timers,window,controller,calls,detailCalls,renders,sequences,reads,conflicts,get,button,setContext:value => {context=value;},setResponse:fn => {response=fn;},setRenderer:fn => {renderer=fn;},setDetailError:error => {detailError=error;},setDetailGate:gate => {detailGate=gate;}};
}

test("init is inert; one owned pin/digest supplies metric values and explicit sampled source actions", async () => {
  const h = harness();assert.equal(h.calls.length,0);await h.controller.refresh();
  assert.equal(h.calls.length,1);const query = new URL(h.calls[0].url,"http://local").searchParams;
  assert.equal(query.get("workbench"),"true");assert.equal(query.get("role"),"production");assert.equal(h.get("architecture-metric-tests").checked,false);
  assert.equal(query.get("aggregate"),"max");assert.equal(query.get("indexGeneration"),pin.indexGeneration);assert.equal(query.get("indexRevision"),"1");
  const {view,options} = h.renders[0];assert.equal(options.moduleValue(view.modules[0]),3);assert.equal(options.moduleValue(view.modules[1]),null);
  assert.equal(options.layerLabel(view.layers[0]),"1 · UI · 1 file · max 3");
  assert.deepEqual([...options.layerStats(view.layers[0])].map(stat => [stat.text, stat.tone]),[["↓7","neutral"]],"only non-zero counts become chips");
  assert.equal(h.reads.length,0);assert.equal(h.detailCalls.length,0,"the summary load reads no details");options.onSelectModule(view.modules[0]);await flush();
  assert.match(text(h.get("architecture-inspector-content")),/4 physical file lines · 2 production callables/);
  assert.match(text(h.get("architecture-inspector-content")),/not-measured/);
  assert.match(text(h.get("architecture-inspector-content")),/6 omitted sites/);
  await h.button("Read indexed file source").fire("click");assert.equal(h.reads.length,1);assert.equal(h.reads[0].site.path,"src/a.rs");
  assert.equal(h.reads[0].revision.indexGeneration,pin.indexGeneration);
  h.controller.clearInspection();assert.equal(h.reads[0].current(),false);
});

test("test toggle and metric recolor only owned data; aggregate reloads the same pin", async () => {
  const h=harness();await h.controller.refresh();const initial=h.get("architecture-summary").textContent;
  h.get("architecture-tests").checked=true;await h.get("architecture-tests").fire("change");
  assert.equal(h.calls.length,1);assert.equal(h.renders.at(-1).options.showTests,true);assert.match(h.get("architecture-summary").textContent,/7 production \/ 2 test-only/);
  assert.match(initial,/7 production \/ 2 test-only/);
  h.get("architecture-color").value="layer";await h.get("architecture-color").fire("change");
  assert.equal(h.renders.at(-1).options.moduleBand(h.renders.at(-1).view.modules[0]),null);
  assert.equal(h.renders.at(-1).options.moduleValue(h.renders.at(-1).view.modules[0]),undefined,"Layer mode omits metric labels rather than claiming unavailable");assert.equal(h.calls.length,1);
  h.setResponse(async () => ({payload:fixture("mean")}));h.get("architecture-aggregate").value="mean";await h.get("architecture-aggregate").fire("change");
  assert.equal(h.calls.length,2);assert.match(h.calls[1].url,/aggregate=mean/);assert.match(h.calls[1].url,/indexRevision=1/);
});

test("late session/pin/operation replies and old rules-digest callbacks cannot select or read source", async () => {
  const h=harness();await h.controller.refresh();const first=h.renders[0];first.options.onSelectModule(first.view.modules[0]);
  const oldSource=h.button("Read indexed file source"), pending=deferred();h.setResponse(() => pending.promise);
  const refresh=h.controller.refresh();await oldSource.fire("click");assert.equal(h.reads.length,0);
  h.setContext({rootKey:"checkout-two",session:2,pin});pending.resolve({payload:fixture("max","rules-two")});await refresh;
  assert.equal(h.renders.length,1);assert.equal(first.options.isCurrent(),false);
  first.options.onSelectModule(first.view.modules[0]);assert.equal(h.get("architecture-inspector").hidden,true);
});

test("refresh replaces rules at unchanged code pin and old source callbacks stay inert", async () => {
  const h=harness();await h.controller.refresh();const first=h.renders[0];first.options.onSelectModule(first.view.modules[0]);const old=h.button("Read indexed file source");
  h.setResponse(async () => ({payload:fixture("max","rules-two")}));await h.controller.refresh();await old.fire("click");
  assert.equal(h.reads.length,0);assert.equal(h.renders[1].view.rulesFile.contentHash,"rules-two");assert.equal(first.options.isCurrent(),false);
});

test("missing layers and located invalid rules refuse partial interactive diagrams", async () => {
  const h=harness();h.setResponse(async () => ({payload:{...fixture(),state:"missing_rules",rulesFile:null,layers:[],modules:[],edges:[],references:null,rules:null}}));await h.controller.refresh();
  assert.equal(h.renders.length,0);assert.match(h.get("architecture-state").textContent,/\.trellis\/rules.toml/);assert.match(h.get("architecture-state").textContent,/trellis_propose_rules/);
  h.setResponse(async () => {const error=new Error("invalid");error.diagnostic={path:".trellis/rules.toml",line:8,column:2,kind:"invalid_order",message:"Order must be an integer"};throw error;});await h.controller.refresh();
  assert.match(h.get("architecture-state").textContent,/rules.toml:8:2/);assert.equal(h.get("architecture-diagram").children.length,0);
});

test("renderer rejection is atomic and the controller does not substitute a hand-built graph", async () => {
  const h=harness();h.setRenderer(async container => {container.append({children:[],textContent:"unsafe partial"});return {status:"error",reason:"Missing mapped edge"};});await h.controller.refresh();
  assert.equal(h.get("architecture-diagram").children.length,0);assert.equal(h.get("architecture-state").dataset.state,"error");assert.match(h.get("architecture-state").textContent,/Missing mapped edge/);
});

test("quartiles ignore unavailable values, keep ties together and reverse only MI heat", () => {
  const h=harness(), api=h.window.TrellisArchitecture;
  const cuts=api.quartiles([1,1,1,9,null,NaN,Infinity]);assert.deepEqual(Array.from(cuts),[1,1,9]);
  assert.equal(api.band(1,cuts,"cognitive"),0);assert.equal(api.band(1,cuts,"maintainabilityIndex"),3);assert.equal(api.band(null,cuts,"cognitive"),null);
  const a=identity("same.rs","one"),b=identity("same.rs","two");assert.notEqual(api.moduleKey(a),api.moduleKey(b));
});

test("metric role is independent of test-reference overlay and fences old source actions", async () => {
  const h = harness(); await h.controller.refresh(); const first = h.renders[0];
  first.options.onSelectModule(first.view.modules[0]);
  const oldSource = h.button("Read indexed file source"); await oldSource.fire("click");
  assert.equal(h.reads[0].current(), true);
  h.get("architecture-tests").checked = true; await h.get("architecture-tests").fire("change");
  h.setResponse(async () => ({payload:fixture("max", "rules-one", "all")}));
  h.get("architecture-metric-tests").checked = true;
  const changing = h.get("architecture-metric-tests").fire("change");
  assert.equal(h.get("architecture-inspector").hidden, true);
  assert.equal(h.get("architecture-diagram").children.length, 0);
  assert.equal(Boolean(h.reads[0].current()), false); await oldSource.fire("click");
  assert.equal(h.reads.length, 1); await changing;
  assert.match(h.calls.at(-1).url, /role=all/);
  assert.equal(h.renders.at(-1).options.showTests, true);
  assert.equal(first.options.isCurrent(), false);
  assert.match(text(h.get("architecture-legend")), /all indexed callables/);
  assert.match(h.get("architecture-summary").textContent, /7 production \/ 2 test-only cross-layer sites · Metrics: max, all indexed callables\.$/);
  const current = h.renders.at(-1); current.options.onSelectModule(current.view.modules[0]);
  assert.match(text(h.get("architecture-inspector-content")), /metrics:v1 · all indexed callables/);
  h.setResponse(async () => ({payload:fixture()})); h.get("architecture-metric-tests").checked = false;
  await h.get("architecture-metric-tests").fire("change");
  assert.match(h.calls.at(-1).url, /role=production/); assert.equal(h.renders.at(-1).options.showTests, true);
});

test("a building answer shows progress, and refresh settles only on the result", async () => {
  const h = harness(), building = progress => ({payload:{state:"building",...pin,progress,retryAfterMs:250},catchingUp:false});
  const answers = [building({phase:"reading",completed:120,total:604}), building({phase:"measuring",completed:0,total:604})];
  h.setResponse(async () => answers.shift() || {payload:fixture(),catchingUp:false});
  const tick = () => new Promise(setImmediate);
  let settled = false;
  const refreshed = h.controller.refresh().then(() => { settled = true; });
  await tick();
  assert.equal(h.get("architecture-state").textContent, "Building Architecture for this revision: reading indexed files 120 of 604…");
  assert.equal(h.get("architecture-state").dataset.state, "loading");
  assert.equal(h.get("architecture-diagram").attrs["aria-busy"], "true");
  assert.equal(h.renders.length, 0);
  assert.equal(h.timers.at(-1).delay, 250);
  h.timers.at(-1).run(); await tick();
  assert.equal(h.get("architecture-state").textContent, "Building Architecture for this revision: measuring code…");
  assert.equal(settled, false);
  h.timers.at(-1).run();
  await refreshed;
  assert.equal(h.calls.length, 3);
  assert.equal(h.renders.length, 1);
  assert.equal(h.get("architecture-state").textContent, "");
  assert.equal(h.get("architecture-diagram").attrs["aria-busy"], "false");
});

test("leaving Architecture cancels the pending building read and settles its refresh", async () => {
  const h = harness();
  h.setResponse(async () => ({payload:{state:"building",...pin,progress:null,retryAfterMs:250},catchingUp:false}));
  const refreshed = h.controller.refresh();
  await new Promise(setImmediate);
  const pending = h.timers.at(-1);
  h.controller.reset();
  assert.equal(pending.run, null);
  await refreshed;
  assert.equal(h.calls.length, 1);
});

test("same-pin role changes fence both late request outcomes and async Pele completion", async () => {
  for (const reject of [false, true]) {
    const h = harness(), pending = deferred(); h.setResponse(() => pending.promise);
    const old = h.controller.refresh();
    h.setResponse(async () => ({payload:fixture("max", "rules-one", "all")}));
    h.get("architecture-metric-tests").checked = true; await h.get("architecture-metric-tests").fire("change");
    const state = h.get("architecture-summary").textContent;
    if (reject) pending.reject(Object.assign(new Error("old role conflict"), {status:409, code:"revision_conflict"}));
    else pending.resolve({payload:fixture()});
    await old;
    assert.equal(h.renders.length, 1); assert.equal(h.get("architecture-summary").textContent, state);
    assert.equal(h.conflicts.length, 0); assert.equal(h.calls[0].current(), false);
  }
  const h = harness(), renderer = deferred(), entered = deferred();
  h.setRenderer(async (_container, _view, options) => {entered.resolve(options); return renderer.promise;});
  const oldRender = h.controller.refresh();
  const oldOptions = await entered.promise;
  assert.equal(oldOptions.isCurrent(), true);
  h.setRenderer(async () => ({status:"ready"}));
  h.setResponse(async () => ({payload:fixture("max", "rules-one", "all")}));
  h.get("architecture-metric-tests").checked = true; await h.get("architecture-metric-tests").fire("change");
  const state = h.get("architecture-summary").textContent;
  assert.equal(oldOptions.isCurrent(), false);
  renderer.resolve({status:"error", reason:"late production render"}); await oldRender;
  assert.equal(h.get("architecture-summary").textContent, state);
  assert.match(state, /all indexed callables/);
});

test("W11 an Architecture answer for another revision is the browser's own conflict: its words, and a refresh", async () => {
  const h = harness(); h.setResponse(async () => ({payload:{...fixture(), indexRevision:fixture().indexRevision + 1}}));
  await h.controller.refresh(); assert.equal(h.renders.length, 0);
  assert.equal(h.get("architecture-state").textContent, "Architecture snapshot changed. Refresh status.");
  assert.equal(h.conflicts.length, 1, "a plain Error that carries status 409 and revision_conflict reaches onConflict");
});

test("Architecture rejects wrong role echo and labels unavailable production populations", async () => {
  const h = harness(); h.setResponse(async () => ({payload:fixture("max", "rules-one", "all")}));
  await h.controller.refresh(); assert.equal(h.renders.length, 0);
  assert.match(h.get("architecture-state").textContent, /Invalid Architecture response/);
  h.setResponse(async () => ({payload:fixture()})); await h.controller.refresh();
  const {view,options} = h.renders.at(-1); options.onSelectModule(view.modules[1]);
  assert.equal(options.moduleValue(view.modules[1]), null);
  assert.match(text(h.get("architecture-inspector-content")), /No production callables.*unavailable, not zero/);
  assert.match(text(h.get("architecture-legend")), /production callables/);
});


test("external package evidence and deny results display without fabricated native metrics or source", async () => {
  const h = harness(), payload = fixture();
  const external = {kind:"externalPackage",sourceSetId:"workspace",language:"rust",package:"legacy-db",standardLibrary:false};
  const descriptor = {identity:external,ecosystem:"cargo",layer:"External",evidence:[{
    kind:"manifest",sourceSetId:"workspace",nativeRevisionId:"native-revision",dependencyHash:"dependencies-hash",
    path:"Cargo.toml",contentHash:"manifest-hash",importRoot:"legacy_db",section:"dependencies",key:"legacy-db",versionConstraint:"1",
  }]};
  const site = {role:"production",relationKind:"import",spelling:"legacy_db::*",lines:{start:2,end:2},range:{start:10,end:22},ownerSyntaxId:"owner",callId:null};
  const pair = {source:payload.modules[0].identity,target:external,count:1,sites:[site],omittedSites:0,evidenceTier:"syntax",semanticSites:0};
  payload.layers.push({name:"External",order:3,shared:false});
  payload.references.externalPackages = [descriptor];
  payload.references.production.push(pair);
  payload.references.counts.mappedSites++;
  payload.rules.instances.push(
    {rule:"$layers",target:pair.source,destination:external,sourceLayer:"UI",destinationLayer:"External",status:"conforms",excepted:false,referenceCount:1},
    {rule:"$external",target:pair.source,destination:external,status:"deviates",excepted:false,referenceCount:1},
  );
  payload.edges.push({sourceLayer:"UI",destinationLayer:"External",role:"production",count:1,status:"conforms",excepted:false,exceptionReason:null,pairs:[pair]});
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  assert.equal(h.renders.length, 1);
  const {view,options} = h.renders[0];
  assert.equal(view.modules.length, 2, "package remains a descriptor, never a native measured module");
  assert.equal(view.modules.some(module => module.identity.kind === "externalPackage"), false);
  assert.equal(options.moduleValue(descriptor), undefined, "no metric value is invented for a package");
  assert.match(text(h.get("architecture-notice-content")), /External packages and captured evidence.*Cargo\.toml.*manifest-hash/s);
  const notice = label => descendants(h.get("architecture-notice-content")).find(item => item.tagName === "button" && item.textContent === label);
  await notice("Inspect external policy results").fire("click"); await flush();
  assert.match(text(h.get("architecture-inspector-content")), /\$external.*legacy-db.*deviates/s);
  assert.equal(new URL(h.detailCalls.at(-1).url, "http://local").searchParams.get("rule"), "$external");
  const layer = view.layers.find(layer => layer.name === "External");
  assert.match(options.layerLabel(layer), /0 files · 1 external packages/);
  options.onSelectLayer(layer); await flush();
  const inspector = text(h.get("architecture-inspector-content"));
  assert.match(inspector, /External packages \(no native source or metrics\)/);
  assert.match(inspector, /src\/a\.rs → legacy-db \(rust package\)/);
  assert.match(inspector, /legacy-db.*manifest-hash/s);
  assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.tagName === "button" && item.textContent === "Read indexed file source"), false);
  await h.button("Read indexed reference source").fire("click");
  assert.equal(h.reads.length, 1);
  assert.equal(h.reads[0].site.path, "src/a.rs", "only the genuine importing native file can be read");
});

test("unassigned file review counts native files, not the broader identity catalog", async () => {
  const h = harness(), payload = fixture();
  payload.modules[0].layer = null;
  payload.modules.push({identity:identity("src/isolated.rs"),layer:null,physicalLines:1,declarationCount:0,metrics:{}});
  const external = {kind:"externalPackage",sourceSetId:"workspace",language:"rust",package:"legacy-db",standardLibrary:false};
  payload.references.externalPackages = [{identity:external,ecosystem:"cargo",layer:null,evidence:[]}];
  payload.references.production.push({...payload.references.production[0],target:external,count:1,omittedSites:0});
  payload.rules.unassigned = [payload.modules[0].identity, payload.modules[2].identity, external];
  payload.rules.unassignedCount = payload.rules.unassigned.length;
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  const assertFileReview = async () => {
    assert.equal(h.get("architecture-unassigned").textContent, "2 unassigned files");
    await h.get("architecture-unassigned").fire("click");
    const rows = descendants(h.get("architecture-review-list")).filter(item => item.className === "architecture-rule-row");
    assert.deepEqual(rows.map(row => row.dataset.source), ["src/a.rs", "src/isolated.rs"], "includes an isolated native file, not the assigned file or external identity");
    assert.equal(payload.rules.unassignedCount, 3, "the broader catalog is unchanged");
    assert.match(text(h.get("architecture-notice-content")), /3 unassigned identities \(native files and external packages\)/);
  };
  await assertFileReview();
  const initial = h.renders[0].view;
  assert.equal(initial.indexGeneration, pin.indexGeneration); assert.equal(initial.indexRevision, pin.indexRevision);
  assert.equal(initial.rulesFile.contentHash, "rules-one");
  payload.role = "all"; h.get("architecture-metric-tests").checked = true;
  await h.get("architecture-metric-tests").fire("change");
  await assertFileReview();
  for (const call of h.calls) {
    const query = new URL(call.url, "http://local").searchParams;
    assert.equal(query.get("indexGeneration"), pin.indexGeneration); assert.equal(query.get("indexRevision"), String(pin.indexRevision));
    assert.equal(query.has("paths"), false); assert.equal(query.has("path"), false, "Architecture requests checkout-wide file inventory");
  }
  assert.equal(h.renders.at(-1).view.rulesFile.contentHash, initial.rulesFile.contentHash);
});

function authoringFixture(hash = "rules-one") {
  const payload = fixture("max",hash), a = payload.modules[0].identity, b = payload.modules[1].identity;
  const pair = payload.references.production[0];
  // Each deviation lists one sampled site, so the Deviations tree can show and act on it.
  const site = (line, start) => ({document:{sourceSetId:"workspace",language:"rust",path:"src/a.rs"},kind:"structuralReference",relationKind:"reference",
    callId:null,caller:null,callerReason:"syntax_only",spelling:"crate::b",owner:null,target:null,targetReason:"structural_only",lines:{start:line,end:line},range:{start,end:start + 8}});
  const counts = n => ({call:0,type:0,import:0,reference:n});
  payload.rules.instances = [
    {rule:"$layers",target:a,destination:b,sourceLayer:"UI",destinationLayer:"Storage",status:"deviates",excepted:false,referenceCount:7,kindCounts:counts(7),evidence:[site(2, 10)]},
    {rule:"$layers",target:b,destination:a,sourceLayer:"Storage",destinationLayer:"UI",status:"deviates",excepted:false,referenceCount:2,kindCounts:counts(2),
      evidence:[{...site(3, 30),document:{sourceSetId:"workspace",language:"rust",path:"src/b.rs"}}]},
    {rule:"$layers",target:a,destination:null,sourceLayer:"UI",destinationLayer:null,status:"unknown",excepted:false,referenceCount:1,kindCounts:counts(1),evidence:[]},
  ];
  payload.rules.testOnly = [{...payload.rules.instances[0],referenceCount:1}];
  payload.modules.push({identity:identity("src/no-edges.rs"),layer:null,physicalLines:1,declarationCount:0,metrics:{}});
  payload.edges[0] = {...payload.edges[0],status:"deviates"};
  return payload;
}
const deviationTreeRows = h => descendants(h.get("architecture-deviations-tree")).filter(item => (item.className || "").split(" ").includes("deviation-row"));
// #845: an exception starts from one line of the Deviations tree, for that line's file pair.
async function draftLineException(h, source = "src/a.rs") {
  if (!deviationTreeRows(h).length) { await h.get("architecture-review").fire("click"); await flush(); }
  for (let row = deviationTreeRows(h).find(item => item.attrs["aria-expanded"] === "false"); row; row = deviationTreeRows(h).find(item => item.attrs["aria-expanded"] === "false")) await row.fire("click");
  const line = deviationTreeRows(h).find(item => item.dataset.level === "3" && descendants(item).some(node => node.attrs["aria-label"]?.endsWith(` in ${source}`)));
  assert.ok(line, `a line of ${source}`); await line.fire("click");
  const add = descendants(h.get("architecture-inspector-content")).find(item => item.dataset.action === "exception");
  assert.ok(add, "the line offers an exception for its file pair"); await add.fire("click");
}
function editorResponse(hash = "rules-one") {
  return {payload:{...pin,baseHash:hash,proposedHash:"rules-proposed",text:"# preserved\n[[exceptions]]\nreason = '<safe>'\n",diff:"--- rules\n+++ rules\n+reason = '<safe>'",pairs:[{},{}]}};
}

test("no-edge unassigned files are listed and assigned through a draft", async () => {
  const h=harness(),payload=authoringFixture();h.setResponse(async () => ({payload}));await h.controller.refresh();
  await h.get("architecture-unassigned").fire("click");assert.match(text(h.get("architecture-review-list")),/src\/no-edges.rs/);
  assert.equal(h.get("architecture-review-scope").textContent,"Unassigned files (including files without edges)");
  const assign=descendants(h.get("architecture-review-list")).find(item=>item.textContent==="Assign file");await assign.fire("click");
  assert.equal(h.get("architecture-reason").hidden,true);assert.match(h.get("architecture-edit-scope").textContent,/assignFile.*no-edges/s);
});

test("a line's file-pair exception goes through one preview and applies the exact same operation and hashes", async () => {
  const h=harness();let hash="rules-one";
  h.setResponse(async (url,options) => {
    if(url.endsWith("/preview")) return editorResponse();
    if(url.endsWith("/apply")) {hash="rules-proposed";return {payload:{...pin,rulesFile:{contentHash:hash},mutationOutcome:"committed"}};}
    return {payload:authoringFixture(hash)};
  });
  await h.controller.refresh();await draftLineException(h);
  assert.match(h.get("architecture-edit-scope").textContent,/^Approves all 7 references from src\/a\.rs to src\/b\.rs, including future ones on this pair\.$/);
  await h.get("architecture-preview").fire("click");assert.equal(h.calls.length,1);assert.match(h.get("architecture-edit-state").textContent,/nonblank/);
  h.get("architecture-reason").value="Reviewed group <script>";await h.get("architecture-reason").fire("input");await h.get("architecture-preview").fire("click");
  const sent=h.calls.at(-1);assert.equal(sent.url,"/api/architecture/rules/preview");assert.equal(sent.options.method,"POST");assert.equal(sent.options.body.operations.length,1);
  assert.deepEqual(JSON.parse(JSON.stringify(sent.options.body.operations[0].pairs)),[{source:{language:"rust",path:"src/a.rs"},destination:{language:"rust",path:"src/b.rs"}}],"exactly the line's file pair");
  assert.equal(sent.options.body.operations[0].reason,"Reviewed group <script>");assert.equal(h.get("architecture-proposed-text").textContent,editorResponse().payload.text);
  assert.match(h.get("architecture-diff").textContent,/<safe>/);assert.equal(h.get("architecture-diff").children.length,0);
  await h.get("architecture-confirm").fire("click");
  const writes=h.calls.filter(c=>c.options?.method==="POST");assert.equal(writes.length,2);assert.equal(writes[1].url,"/api/architecture/rules/apply");
  assert.equal(JSON.stringify(writes[1].options.body),JSON.stringify({...sent.options.body,proposedHash:"rules-proposed"}));assert.match(h.get("architecture-state").textContent,/Rules committed.*same code/);
});

test("a refresh that fails after an apply drops the reopen request; a later refresh opens the tab's tree on every edge (#965)", async () => {
  const h=harness();let hash="rules-one",failRead=false;
  h.setResponse(async url => {
    if(url.endsWith("/preview")) return editorResponse();
    if(url.endsWith("/apply")) {hash="rules-proposed";failRead=true;return {payload:{...pin,rulesFile:{contentHash:hash},mutationOutcome:"committed"}};}
    if(failRead) throw Object.assign(new Error("Architecture is still building"),{status:503});
    return {payload:authoringFixture(hash)};
  });
  await h.controller.refresh();await draftLineException(h);
  const chip = key => descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key === key);
  await descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key).fire("click");
  h.get("architecture-reason").value="Reviewed";await h.get("architecture-reason").fire("input");await h.get("architecture-preview").fire("click");
  assert.equal(h.get("architecture-deviations").hidden,false,"the tree is open when the rules are applied");
  await h.get("architecture-confirm").fire("click");await flush();
  assert.equal(h.get("architecture-deviations").hidden,true);
  failRead=false;await h.controller.refresh();await flush();await flush();
  assert.equal(h.get("architecture-deviations").hidden,false,"the Deviations tab's tree opens again");
  assert.equal(chip("").attrs["aria-pressed"],"true","on every edge: the failed refresh dropped the request for its chip");
});

test("conflict preserves draft and reload requires a new preview on the new rules base", async () => {
  const h=harness();let hash="rules-one";
  h.setResponse(async (url,options) => {
    if(url.endsWith("/preview")) return editorResponse(options.body.baseHash);
    if(url.endsWith("/apply")) throw Object.assign(new Error("changed"),{status:409,code:"rules_conflict"});
    if(url.includes("/rules?")) return {payload:{...pin,rulesFile:{contentHash:hash},exceptions:[],layers:[]}};
    return {payload:authoringFixture(hash)};
  });
  await h.controller.refresh();await draftLineException(h);h.get("architecture-reason").value="Keep this reason";
  await h.get("architecture-preview").fire("click");await h.get("architecture-confirm").fire("click");
  assert.equal(h.get("architecture-reason").value,"Keep this reason");assert.match(h.get("architecture-edit-state").textContent,/Draft kept/);assert.equal(h.get("architecture-preview-result").hidden,true);
  const before=h.calls.length;await h.get("architecture-confirm").fire("click");await h.get("architecture-preview").fire("click");assert.equal(h.calls.length,before,"old preview cannot retry before reload");
  hash="rules-new";await h.get("architecture-rules-reload").fire("click");assert.equal(h.get("architecture-reason").value,"Keep this reason");
  await h.get("architecture-preview").fire("click");assert.equal(h.calls.at(-1).options.body.baseHash,"rules-new");assert.equal(h.calls.at(-1).options.body.operations[0].pairs.length,1);
});

test("authored orphan edit/remove use hash-qualified entry index; reason input invalidates preview", async () => {
  const h=harness();h.setResponse(async (url) => {
    if(url.endsWith("/preview")) return editorResponse();
    if(url.includes("/rules?")) return {payload:{...pin,rulesFile:{contentHash:"rules-one"},layers:[],exceptions:[{index:4,rule:"named",target:{path:"orphan.rs"},reason:"Original reason"}]}};
    return {payload:authoringFixture()};
  });
  await h.controller.refresh();await h.get("architecture-authored").fire("click");
  assert.match(text(h.get("architecture-exceptions")),/orphan.rs/);
  const entry=h.get("architecture-exceptions").children[0];await descendants(entry).find(item=>item.textContent==="Edit reason").fire("click");
  assert.equal(h.get("architecture-reason").value,"Original reason");await h.get("architecture-preview").fire("click");assert.equal(h.calls.at(-1).options.body.operations[0].index,4);
  h.get("architecture-reason").value="Revised reason";await h.get("architecture-reason").fire("input");assert.equal(h.get("architecture-preview-result").hidden,true);
  const count=h.calls.length;await h.get("architecture-confirm").fire("click");assert.equal(h.calls.length,count);
  await descendants(entry).find(item=>item.textContent==="Remove").fire("click");await h.get("architecture-preview").fire("click");assert.equal(h.calls.at(-1).options.body.operations[0].type,"removeException");
});

test("late preview replies and old draft controls cannot cross checkout/session/pin resets", async () => {
  const h=harness(), pending=deferred();h.setResponse(async (url) => url.endsWith("/preview") ? pending.promise : {payload:authoringFixture()});
  await h.controller.refresh();await draftLineException(h);h.get("architecture-reason").value="Draft";const request=h.get("architecture-preview").fire("click");
  h.setContext({rootKey:"another-checkout",session:2,pin});h.controller.reset();pending.resolve(editorResponse());await request;
  assert.equal(h.get("architecture-preview-result").hidden,true);const before=h.calls.length;await h.get("architecture-confirm").fire("click");assert.equal(h.calls.length,before);
});


test("late apply cannot refresh a successor checkout and failed post-write recheck is explicitly stale", async () => {
  const h=harness(), pending=deferred();
  h.setResponse(async url=>url.endsWith("/preview") ? editorResponse() : url.endsWith("/apply") ? pending.promise : {payload:authoringFixture()});
  await h.controller.refresh();await draftLineException(h);h.get("architecture-reason").value="Draft";await h.get("architecture-preview").fire("click");
  const save=h.get("architecture-confirm").fire("click"), count=h.calls.length;
  h.setContext({rootKey:"successor",session:2,pin});h.controller.reset("Successor checkout");
  pending.resolve({payload:{...pin,rulesFile:{contentHash:"rules-proposed"},mutationOutcome:"committed"}});await save;
  assert.equal(h.calls.length,count);assert.equal(h.get("architecture-state").textContent,"Successor checkout");
  const next=harness();let written=false;
  next.setResponse(async url=> {
    if(url.endsWith("/preview")) return editorResponse();
    if(url.endsWith("/apply")) {written=true;return {payload:{...pin,rulesFile:{contentHash:"rules-proposed"},mutationOutcome:"durability_uncertain"}};}
    if(written) throw new Error("Recheck I/O error");
    return {payload:authoringFixture()};
  });
  await next.controller.refresh();await draftLineException(next);next.get("architecture-reason").value="Draft";await next.get("architecture-preview").fire("click");await next.get("architecture-confirm").fire("click");
  assert.equal(next.get("architecture-state").dataset.state,"stale");assert.match(next.get("architecture-state").textContent,/Rules were written.*durability is uncertain.*Recheck failed/);
  assert.equal(next.get("architecture-diagram").children.length,0);
});


test("lost or invalid apply response leaves the write outcome unknown until rules reload", async () => {
  for (const failure of [new TypeError("Failed to fetch"),Object.assign(new Error("Request timed out"),{name:"TimeoutError"}),new SyntaxError("Invalid JSON"),null]) {
    const h=harness();let hash="rules-one";
    h.setResponse(async url=> {
      if(url.endsWith("/preview")) return editorResponse(hash);
      if(url.endsWith("/apply")) {hash="rules-proposed";if(failure) throw failure;return {payload:{...pin}};}
      if(url.includes("/rules?")) return {payload:{...pin,rulesFile:{contentHash:hash},exceptions:[],layers:[]}};
      return {payload:authoringFixture(hash)};
    });
    await h.controller.refresh();await draftLineException(h);h.get("architecture-reason").value="Kept after response loss";
    await h.get("architecture-preview").fire("click");await h.get("architecture-confirm").fire("click");
    assert.match(h.get("architecture-edit-state").textContent,/Write outcome unknown.*Reload rules/);
    assert.equal(h.get("architecture-state").dataset.state,"stale");assert.equal(h.get("architecture-diagram").children.length,0);
    assert.equal(h.get("architecture-preview-result").hidden,true);assert.equal(h.get("architecture-reason").value,"Kept after response loss");
    assert.equal(h.conflicts.length,0);
    const count=h.calls.length;await h.get("architecture-confirm").fire("click");await h.get("architecture-preview").fire("click");assert.equal(h.calls.length,count);
    await h.get("architecture-rules-reload").fire("click");await h.get("architecture-preview").fire("click");
    assert.equal(h.calls.at(-1).options.body.baseHash,"rules-proposed");assert.equal(h.get("architecture-reason").value,"Kept after response loss");
    assert.equal(h.calls.filter(call=>call.url.endsWith("/apply")).length,1,"recovery never retries apply");
  }
});

test("typed precommit apply refusals keep their public message without claiming an unknown write", async () => {
  for (const refusal of [{status:400,code:"invalid_request",message:"Requested pair has no production deviation witness"},
    {status:422,code:"invalid_rules",diagnostic:{path:".trellis/rules.toml",line:2,column:1,kind:"invalid_value",message:"Reason is too long"}},
    {status:503,code:"storage_unavailable",message:"Storage is unavailable"}]) {
    const h=harness();
    h.setResponse(async url=> {
      if(url.endsWith("/preview")) return editorResponse();
      if(url.endsWith("/apply")) throw Object.assign(new Error(refusal.message || "Invalid rules"),refusal);
      return {payload:authoringFixture()};
    });
    await h.controller.refresh();await draftLineException(h);h.get("architecture-reason").value="Kept after refusal";
    await h.get("architecture-preview").fire("click");await h.get("architecture-confirm").fire("click");
    assert.ok(h.get("architecture-edit-state").textContent.includes(refusal.diagnostic?.message || refusal.message));
    assert.doesNotMatch(h.get("architecture-edit-state").textContent,/outcome unknown/i);
    const count=h.calls.length;await h.get("architecture-confirm").fire("click");assert.equal(h.calls.length,count);
    await h.get("architecture-preview").fire("click");assert.equal(h.calls.length,count+1,"known refusal permits a fresh preview without reload");
  }
});

test("no_layers keeps a rules-hash-qualified authoring basis for orphan edits and removal without a graph", async () => {
  for (const mode of ["Edit reason","Remove"]) {
    const h=harness();let hash="rules-one";
    h.setResponse(async (url,options) => {
      if(url.endsWith("/preview")) return editorResponse();
      if(url.endsWith("/apply")) {hash="rules-proposed";return {payload:{...pin,rulesFile:{contentHash:hash},mutationOutcome:"committed"}};}
      if(url.includes("/rules?")) return {payload:{...pin,rulesFile:{contentHash:hash},layers:[],exceptions:[{index:2,rule:"orphan-rule",target:{path:"orphan.rs"},reason:"Original reason"}]}};
      return {payload:{...fixture("max",hash),state:"no_layers",layers:[],modules:[],edges:[],references:null,rules:null,exceptionCount:1}};
    });
    await h.controller.refresh();assert.equal(h.renders.length,0);assert.match(h.get("architecture-state").textContent,/Existing authored exceptions/);
    await h.get("architecture-color").fire("change");assert.equal(h.renders.length,0);
    await h.get("architecture-authored").fire("click");assert.match(text(h.get("architecture-exceptions")),/orphan.rs/);
    const entry=h.get("architecture-exceptions").children[0];await descendants(entry).find(item=>item.textContent===mode).fire("click");
    if(mode==="Edit reason") h.get("architecture-reason").value="Revised orphan reason";
    await h.get("architecture-preview").fire("click");const body=h.calls.at(-1).options.body;
    assert.equal(body.baseHash,"rules-one");assert.equal(body.operations[0].index,2);assert.equal(body.operations[0].type,mode==="Edit reason" ? "editException" : "removeException");
    await h.get("architecture-confirm").fire("click");assert.match(h.get("architecture-state").textContent,/Rules committed/);assert.equal(h.renders.length,0);
    const chips=descendants(h.get("architecture-inspector-content")).filter(item=>item.className==="architecture-chip").map(item=>item.textContent);
    assert.deepEqual(chips,["1 exception"],"without layers only the authored-exceptions count is measured");
  }
});


test("Relative uses admitted display modules, collapsed representation is stable, and sum is neutral", async () => {
  const h = harness(), dto = fixture();
  dto.layers.push({name:"Hidden",order:3,shared:false,display:"hidden"});
  dto.modules.push({...dto.modules[0],identity:identity("hidden/hot.rs"),layer:"Hidden",metrics:{cognitive:100},declarationCount:0,excludedReason:"hidden_layer"});
  dto.modules[0].metrics.cognitive = 7;
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const module = dto.modules[0]; assert.equal(h.get("architecture-relative").checked, false);
  assert.equal(h.renders.at(-1).options.moduleBand(module), 1);
  h.get("architecture-relative").checked = true; await h.get("architecture-relative").fire("change");
  assert.match(text(h.get("architecture-legend")), /Relative to visible set.*≤7.*>7–7.*>7–7.*>7/);
  await h.renders.at(-1).options.onToggleLayer(dto.layers[0]);
  assert.match(text(h.get("architecture-legend")), /≤7.*>7–7/); assert.equal(h.calls.length, 1);
  h.get("architecture-relative").checked = false; await h.get("architecture-relative").fire("change");
  assert.equal(h.renders.at(-1).options.moduleBand(module), 1);
  assert.match(h.get("architecture-exclusions").textContent, /6 callables excluded from heat.*1 authored hidden-layer files/, "heat exclusions move out of the status line");
  h.setResponse(async () => ({payload:fixture("sum")})); h.get("architecture-aggregate").value = "sum"; await h.get("architecture-aggregate").fire("change");
  const rendered = h.renders.at(-1); assert.equal(rendered.options.moduleBand(rendered.view.modules[0]), null);
  assert.match(text(h.get("architecture-legend")), /relative totals/);
  h.get("architecture-relative").checked = true; await h.get("architecture-relative").fire("change");
  assert.equal(h.renders.at(-1).options.moduleBand(h.renders.at(-1).view.modules[0]), 0); assert.equal(h.calls.length, 2);
});

const edge = (sourceLayer, destinationLayer, count, status = "conforms", extra = {}) =>
  ({sourceLayer,destinationLayer,role:"production",count,status,excepted:false,exceptionReason:null,pairs:[],...extra});
test("layer stats chip only non-zero production counts by verdict, with deviations in the error tone", async () => {
  const h = harness(), dto = fixture();
  dto.layers.push({name:"Peer",order:2,shared:false},{name:"Shared",order:null,shared:true});
  dto.edges = [edge("UI","Storage",7), edge("Storage","UI",56,"deviates"), edge("Storage","UI",4,"deviates",{excepted:true,exceptionReason:"Reviewed"}),
    edge("Storage","Peer",3,"deviates"), edge("Storage","Shared",9), edge("Shared","UI",2,"deviates"),
    {...edge("Storage","UI",11,"deviates"),role:"test"}];
  // Storage has unresolved production sites, so its counts are lower bounds (#449).
  dto.references.coverage = [{layer:"UI",role:"production",sites:7,mappedSites:7,unresolvedSites:0},{layer:"Storage",role:"production",sites:80,mappedSites:72,unresolvedSites:9},
    {layer:"Shared",role:"production",sites:2,mappedSites:2,unresolvedSites:0}];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const {options} = h.renders[0], stats = name => JSON.parse(JSON.stringify(options.layerStats(dto.layers.find(layer => layer.name === name)).map(stat => [stat.text, stat.tone])));
  assert.deepEqual(stats("Storage"), [["↑≥56 references · UI","error"],["⇄≥3","error"],["→shared ≥9","neutral"],["excepted ≥4","neutral"]], "test-only sites never count; excepted sites are not deviations");
  assert.deepEqual(stats("UI"), [["↓7","neutral"]]);
  assert.deepEqual(stats("Shared"), [["⇄2","error"]], "shared outbound is a deviation, not upward");
  assert.deepEqual(stats("Peer"), [], "a layer without outgoing references has no chips");
  assert.equal(options.layerStats(dto.layers[1])[0].label, "at least 56 upward production references from Storage to UI · deviation · open in Deviations");
  // Arrows: deviations highlighted with the source layer's measured coverage; allowed arrows dimmed.
  const up = dto.edges[1], down = dto.edges[0];
  assert.equal(options.edgeTone(up), "deviation"); assert.equal(options.edgeTone(down), "allowed");
  assert.equal(options.edgeTone(dto.edges[2]), "allowed", "an excepted deviation is dimmed with the allowed arrows");
  assert.equal(options.edgeTone(dto.edges[6]), "neutral", "test-only arrows are neither highlighted nor counted");
  assert.deepEqual(JSON.parse(JSON.stringify(options.edgeText(up))), {bound:true, label:"lower bound; 90% of 80 production reference sites from Storage mapped to a module", note:"90% mapped"});
  assert.deepEqual(JSON.parse(JSON.stringify(options.edgeText(down))), {bound:false, label:"100% of 7 production reference sites from UI mapped to a module", note:""});
  assert.equal(options.display.edge(down), true, "allowed arrows stay drawn");
  assert.match(h.get("architecture-coverage").textContent, /^81 of 89 reference sites mapped to a module \(91%\) · ≥ counts are lower bounds$/); assert.match(text(h.get("architecture-notice-content")), /0 of 0 production rule instances unknown/);
});

test("#523: an arrow's own coverage decides its lower bound and names its evidence tier", async () => {
  const h = harness(), dto = fixture();
  const exact = {...edge("UI","Storage",7), evidenceTier:"mixed", semanticSites:3,
    coverage:{sites:7,mappedSites:7,unresolvedSites:0,semanticSites:3,complete:true}};
  const bounded = {...edge("Storage","UI",56,"deviates"), evidenceTier:"semantic", semanticSites:56,
    coverage:{sites:80,mappedSites:72,unresolvedSites:9,semanticSites:60,complete:false}};
  dto.edges = [exact, bounded];
  // A summary with semantic sites is accepted; an unknown tier is not.
  dto.evidenceTier = "mixed";
  // The layer rows would say otherwise; the arrow's own coverage wins.
  dto.references.coverage = [{layer:"UI",role:"production",sites:7,mappedSites:7,unresolvedSites:4},{layer:"Storage",role:"production",sites:80,mappedSites:72,unresolvedSites:9}];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const {options} = h.renders[0];
  assert.deepEqual(JSON.parse(JSON.stringify(options.edgeText(exact))), {bound:false, label:"100% of 7 production reference sites from UI mapped to a module; syntax and semantic bindings", note:""});
  assert.deepEqual(JSON.parse(JSON.stringify(options.edgeText(bounded))), {bound:true, label:"lower bound; 90% of 80 production reference sites from Storage mapped to a module; semantic bindings", note:"90% mapped"});
  const invalid = harness(), wrong = fixture(); wrong.evidenceTier = "semantic";
  invalid.setResponse(async () => ({payload:wrong})); await invalid.controller.refresh();
  assert.equal(invalid.renders.length, 0);
  assert.match(invalid.get("architecture-state").textContent, /Invalid Architecture response/);
});

test("one chip per module: a file and its same-named directory form one module that opens to files", async () => {
  const {commonDirectory, groupModules} = harness().window.TrellisArchitecture;
  assert.equal(commonDirectory(["src/store.rs", "src/store/a.rs", "src/model.rs"]), "src/");
  assert.equal(commonDirectory(["web/app.js"]), "web/");
  assert.equal(commonDirectory(["build.rs", "tools/x.py"]), "");
  const modules = paths => paths.map(path => ({identity:identity(path)}));
  assert.deepEqual(JSON.parse(JSON.stringify(groupModules(modules(["src/store.rs", "src/store/a.rs", "src/model.rs", "src/a.b.rs"]), "src/").map(([name, files]) => [name, files.length]))),
    [["a.b", 1], ["model", 1], ["store", 2]]);
  const h = harness(), dto = fixture();
  const base = dto.modules[0];
  dto.modules = ["src/store.rs", "src/store/a.rs", "src/store/deep/b.rs", "src/model.rs"].map((path, i) => ({...base, identity:identity(path), metrics:{cognitive:i}}));
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const display = () => h.renders.at(-1).options.display;
  assert.equal(display().expanded("UI"), false, "#391: a band without a display hint starts collapsed");
  const top = display().entries("UI", dto.modules);
  const plain = value => JSON.parse(JSON.stringify(value));
  assert.deepEqual(plain(top.map(entry => [entry.type, entry.name ?? entry.shown])), [["module","model"],["directory","store\n2 · 3 files"]]);
  assert.match(top[1].label, /^store\n3 files · max 2\nsrc\/store$/);
  await h.renders.at(-1).options.onToggleDirectory(top[1]);
  const opened = display().entries("UI", dto.modules)[1];
  assert.equal(opened.open, true);
  assert.deepEqual(plain(opened.entries.map(entry => [entry.type, entry.name ?? entry.shown])), [["module","store.rs"],["module","a"],["module","deep"]],
    "the root file comes first, then nested modules one level down");
});

test("mod.rs and __init__.py are their module's root file, never nested mod or __init__ chips", async () => {
  const {groupModules} = harness().window.TrellisArchitecture;
  const modules = paths => paths.map(path => ({identity:identity(path)}));
  const plain = value => JSON.parse(JSON.stringify(value));
  assert.deepEqual(plain(groupModules(modules(["src/daemon/mod.rs", "src/daemon/client.rs", "src/pkg/__init__.py"].filter(path => path.startsWith("src/daemon/"))), "src/daemon/").map(([name]) => name)),
    ["client", "mod.rs"], "a band rooted at the module directory names its root file, not \"mod\"");
  assert.deepEqual(plain(groupModules(modules(["pkg/__init__.py", "pkg/util.py"]), "pkg/").map(([name]) => name)), ["__init__.py", "util"]);
  const h = harness(), dto = fixture(), base = dto.modules[0];
  dto.modules = ["src/daemon/mod.rs", "src/daemon/client.rs", "src/daemon/registry/mod.rs", "src/daemon/registry/table.rs", "src/pkg/__init__.py", "src/pkg/util.py", "src/main.rs"]
    .map(path => ({...base, identity:identity(path)}));
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const entries = () => h.renders.at(-1).options.display.entries("UI", dto.modules);
  assert.deepEqual(plain(entries().map(entry => entry.name ?? entry.shown.split("\n")[0])), ["daemon", "main", "pkg"]);
  for (const index of [0, 2]) await h.renders.at(-1).options.onToggleDirectory(entries()[index]);
  const [daemon, , pkg] = entries();
  assert.deepEqual(plain(daemon.entries.map(entry => entry.name ?? entry.shown.split("\n")[0])), ["daemon/mod.rs", "client", "registry"], "mod.rs opens first as the module root");
  assert.deepEqual(plain(pkg.entries.map(entry => entry.name)), ["pkg/__init__.py", "util"]);
  await h.renders.at(-1).options.onToggleDirectory(daemon.entries[2]);
  assert.deepEqual(plain(entries()[0].entries[2].entries.map(entry => entry.name)), ["registry/mod.rs", "table"]);
});

// Walk one render's display the way the projection does: band by band, expansion before entries.
function drawnEntries(display, layers, modules) {
  let total = 0;
  const count = list => { for (const entry of list) { total++; if (entry.type === "directory" && entry.open) count(entry.entries); } };
  const lists = [];
  for (const layer of layers) {
    if (!display.expanded(layer)) { lists.push(null); continue; }
    const list = display.entries(layer, modules.filter(module => module.layer === layer)); count(list); lists.push(list);
  }
  return {total, lists};
}
test("one render draws at most the 150-chip cap, notes included, with one overflow note per truncated list", async () => {
  const h = harness(), dto = fixture(), base = dto.modules[0];
  dto.layers = Array.from({length:6}, (_, i) => ({name:`L${i}`, order:i + 1, shared:false, display:"expanded"}));
  // Each band: 60 measured single-file modules, one unmeasured file and one two-file module opened below.
  dto.modules = dto.layers.flatMap(({name}) => [
    ...Array.from({length:60}, (_, i) => ({...base, layer:name, identity:identity(`${name}/m${String(i).padStart(2, "0")}.rs`)})),
    {...base, layer:name, declarationCount:0, identity:identity(`${name}/unmeasured.rs`)},
    ...["a", "b"].map(file => ({...base, layer:name, identity:identity(`${name}/aa/${file}.rs`)}))]);
  dto.edges = [];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const first = h.renders.at(-1).options.display.entries("L0", dto.modules.filter(module => module.layer === "L0"));
  await h.renders.at(-1).options.onToggleDirectory(first[0]);
  const {display} = h.renders.at(-1).options;
  const {total, lists} = drawnEntries(display, dto.layers.map(layer => layer.name), dto.modules);
  assert.equal(total, 150, "chips and every kind of note share one exact bound");
  assert.equal(lists[0].length, 41, "40 module entries (39 chips and the overflow note), then the unmeasured note");
  assert.equal(lists[0][0].type, "directory"); assert.equal(lists[0][0].open, true); assert.equal(lists[0][0].entries.length, 2);
  assert.match(lists[0][39].label, /^22 files not drawn · diagram size cap\nselect to list this layer's files$/);
  assert.match(lists[0][40].label, /^1 file · metrics unavailable/);
  assert.deepEqual(lists.map(list => list?.length ?? null), [41, 41, 41, 25, null, null], "bands past the spent budget stay folded instead of drawing empty boxes");
  assert.match(lists[3].at(-1).label, /^37 files not drawn/, "the last list ends on its overflow note; no further notes once the budget is spent");
});

test("unhinted test and fixture layers are hidden until tests and fixtures are included; an authored hint wins", async () => {
  const h = harness();
  let hinted = null;
  const payload = role => {
    const dto = fixture("max", "rules-one", role), base = dto.modules[0]; dto.modules[1].roleCounts = {production:1,test:2};
    dto.layers.push({name:"Fixtures",order:0,shared:false,display:hinted});
    dto.modules.push({...base, identity:identity("tests/fixtures/a.rs"), layer:"Fixtures", roleCounts:{production:3,test:0}, ...(role === "production" ? {excludedReason:"fixture"} : {})},
      {...base, identity:identity("tests/b.rs"), layer:"Fixtures", roleCounts:{production:0,test:2}});
    dto.edges.push(edge("Fixtures","UI",1));
    return dto;
  };
  h.setResponse(async url => ({payload:payload(new URL(url, "http://local").searchParams.get("role"))})); await h.controller.refresh();
  assert.equal(h.renders.at(-1).options.display.layers.has("Fixtures"), false);
  assert.equal(h.get("architecture-hidden").hidden, false);
  assert.match(h.get("architecture-hidden-toggle").textContent, /1 hidden layer · 2 files · 1 production edge/);
  assert.equal(h.get("architecture-hidden-names").textContent, "Fixtures (tests/fixtures; include them to show)");
  h.get("architecture-metric-tests").checked = true; await h.get("architecture-metric-tests").fire("change");
  assert.equal(h.renders.at(-1).options.display.layers.has("Fixtures"), true, "Include tests and fixtures draws the layer");
  assert.equal(h.get("architecture-hidden").hidden, true);
  h.get("architecture-metric-tests").checked = false; await h.get("architecture-metric-tests").fire("change");
  for (const hint of ["expanded", "collapsed"]) {
    hinted = hint; await h.controller.refresh();
    assert.equal(h.renders.at(-1).options.display.layers.has("Fixtures"), true, `an authored ${hint} hint wins over the default test-layer hiding`);
    assert.equal(h.renders.at(-1).options.display.expanded("Fixtures"), hint === "expanded");
  }
});

test("details load on demand at the view's pin and rules hash, page with Show more and render text only", async () => {
  const h = harness(), payload = fixture();
  const hostile = '<img src=x onerror="globalThis.detailExecuted=true">';
  payload.references.unresolved = Array.from({length:150}, (_, i) => ({source:identity(`src/${i}.rs`),
    site:{role:"production",relationKind:"rust_path",spelling:hostile,lines:{start:1,end:1},range:{start:0,end:4}},reason:"rust_module_ownership_unproved"}));
  payload.references.counts.unresolvedSites = 150;
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  assert.equal(h.detailCalls.length, 0, "drawing reads only the summary");
  const notice = label => descendants(h.get("architecture-notice-content")).find(item => item.tagName === "button" && item.textContent === label);
  await notice("Inspect unresolved sites").fire("click"); await flush();
  const query = new URL(h.detailCalls[0].url, "http://local").searchParams;
  assert.equal(query.get("kind"), "unresolved"); assert.equal(query.get("offset"), "0");
  assert.equal(query.get("indexGeneration"), pin.indexGeneration); assert.equal(query.get("indexRevision"), "1");
  assert.equal(query.get("rulesHash"), "rules-one");
  const entries = () => descendants(h.get("architecture-inspector-content")).filter(item => item.tagName === "details").length;
  assert.equal(entries(), 100);
  assert.ok(descendants(h.get("architecture-inspector-content")).some(item => item.tagName === "pre" && item.textContent.includes(JSON.stringify(hostile))),
    "repository text stays text");
  await h.button("Show more (50 more of 150)").fire("click"); await flush();
  assert.equal(entries(), 150);
  assert.equal(new URL(h.detailCalls[1].url, "http://local").searchParams.get("offset"), "100");
  assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.tagName === "button" && item.textContent.startsWith("Show more")), false);
  // A changed pin or rules file is a typed conflict, never a stale page.
  h.setResponse(async () => ({payload}));
  const conflicted = harness(); conflicted.setResponse(async () => ({payload}));
  await conflicted.controller.refresh();
  const [view, options] = [conflicted.renders[0].view, conflicted.renders[0].options];
  conflicted.setContext({rootKey:"checkout-one",session:1,pin:{...pin,indexRevision:2}});
  options.onSelectModule(view.modules[0]); await flush();
  assert.equal(conflicted.detailCalls.length, 0, "an outdated view never reads details");
});

// #449: the full stack is drawn with allowed arrows dimmed; counted chips head the inspector.
test("the full stack stays drawn with deviations, and counted review chips open their lists", async () => {
  const h = harness(), payload = authoringFixture();
  payload.layers.push({name:"Quiet",order:3,shared:false}, {name:"Shared",order:null,shared:true});
  payload.rules.counts = {comparable:897, conforms:311, deviates:23, unknown:563, excepted:0}; payload.rules.unassignedCount = 156; payload.exceptionCount = 0;
  payload.modules[1].roleCounts = {production:1, test:0};
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  const {options} = h.renders[0];
  assert.deepEqual([...options.display.layers].sort(), ["Quiet", "Shared", "Storage", "UI"], "no layer is dropped for having no deviations or edges");
  assert.equal(payload.edges.every(edge => options.display.edge(edge)), true);
  assert.equal(h.get("architecture-inspector").hidden, false, "the review overview rests in the inspector");
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review");
  const chips = () => descendants(h.get("architecture-inspector-content")).filter(item => item.className === "architecture-chip");
  assert.deepEqual(chips().map(item => item.textContent), ["23 deviations", "1 unassigned file", "0 exceptions"]);
  assert.equal(chips()[0].dataset.tone, "error");
  assert.doesNotMatch(text(h.get("architecture-inspector-content")), /reference sites mapped/, "#525: the coverage sentence is said once, under the arrow key");
  assert.match(text(h.get("architecture-notice-content")), /563 of 897 production rule instances unknown/, "rule counts sit behind the ⓘ");
  await h.get("architecture-review").fire("click"); await flush();
  assert.equal(h.get("architecture-deviations").hidden, false, "the deviations chip opens the tree");
  assert.equal(h.get("architecture-review-panel").hidden, true, "no rule-instance review list opens");
  const query = new URL(h.detailCalls.at(-1).url, "http://local").searchParams;
  assert.equal(query.get("role"), "production"); assert.equal(query.get("status"), "deviates"); assert.equal(query.get("excepted"), "false");
  options.onSelectModule(payload.modules[0]); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "src/a.rs");
  assert.deepEqual(chips().map(item => item.textContent), ["23 deviations", "1 unassigned file", "0 exceptions"], "every inspection keeps the counted chips");
  await h.get("architecture-unassigned").fire("click");
  assert.match(text(h.get("architecture-review-list")), /src\/no-edges.rs/);
});

// #449 review (P2): the collapsed unassigned row draws metric chips, so its measured modules
// belong to the heat scale whether or not the row is open.
test("an all-unassigned view colours its collapsed chips with fixed heat, not 'No measured values'", async () => {
  const h = harness(), payload = fixture();
  payload.modules = [["src/hot.rs", 40], ["src/mild.rs", 3]].map(([path, cognitive]) => ({...payload.modules[0], layer:null, identity:identity(path), metrics:{cognitive}}));
  payload.edges = [];
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  const {options} = h.renders.at(-1);
  assert.equal(options.display.unassigned.expanded, false, "the unassigned row starts collapsed");
  assert.doesNotMatch(text(h.get("architecture-legend")), /No measured values/);
  assert.deepEqual(payload.modules.map(options.moduleBand), [3, 0]);
  options.display.reset();
  assert.deepEqual(JSON.parse(JSON.stringify(options.display.summary(null, payload.modules, 4))).map(chip => [chip.shown, chip.band]), [["hot\n40", 3], ["mild\n3", 0]]);
});

test("Relative cuts include the collapsed unassigned row and stay stable when it opens", async () => {
  const h = harness(), payload = fixture();
  payload.modules = [...payload.modules.filter(module => module.layer === "UI"),
    ...[["src/x.rs", 50], ["src/y.rs", 20], ["src/z.rs", 9]].map(([path, cognitive]) => ({...payload.modules[0], layer:null, identity:identity(path), metrics:{cognitive}}))];
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  h.get("architecture-relative").checked = true; await h.get("architecture-relative").fire("change");
  const before = h.renders.at(-1), legend = text(h.get("architecture-legend")), bands = payload.modules.map(before.options.moduleBand);
  assert.match(legend, /Relative to visible set.*>20–50|Relative to visible set.*50/, "the unassigned values set the cuts while the row is collapsed");
  await before.options.onToggleUnassigned(); await flush();
  const after = h.renders.at(-1);
  assert.notEqual(after, before); assert.equal(after.options.display.unassigned.expanded, true);
  assert.equal(text(h.get("architecture-legend")), legend, "opening the row does not move the cuts");
  assert.deepEqual(payload.modules.map(after.options.moduleBand), bands);
});

test("without a refresh button, a rules conflict in a detail list offers an explicit Reload Architecture", async () => {
  const h = harness(); await h.controller.refresh();
  const error = new Error("rules changed"); error.code = "rules_conflict"; error.status = 409; h.setDetailError(error);
  h.renders[0].options.onSelectModule(h.renders[0].view.modules[0]); await flush();
  assert.match(text(h.get("architecture-inspector-content")), /Rules changed since this diagram was loaded\./);
  assert.equal(h.calls.length, 1);
  h.setDetailError(null); await h.button("Reload Architecture").fire("click");
  assert.equal(h.calls.length, 2, "the button re-reads the summary at the same pin");
  assert.match(h.calls[1].url, /^\/api\/architecture\?/);
});

test("a collapsed band draws one row of metric-coloured module chips, hottest first, within the size cap", async () => {
  const h = harness(), payload = fixture();
  payload.modules = ["src/cold.rs", "src/hot.rs", "src/warm.rs", "src/warm/inner.rs", "src/extra.rs", "src/none.rs"].map((path, i) =>
    ({...payload.modules[0], identity:identity(path), declarationCount:path === "src/none.rs" ? 0 : 1, metrics:{cognitive:[1, 40, 12, 20, 2, null][i]}}));
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  const {options} = h.renders[0], members = payload.modules.filter(module => module.layer === "UI");
  options.display.reset();
  const chips = JSON.parse(JSON.stringify(options.display.summary("UI", members, 3)));
  assert.deepEqual(chips.map(chip => chip.shown), ["hot\n40", "warm\n20", "+2 more\nopen band"], "measured modules only; a file and its directory are one chip");
  assert.deepEqual(chips.map(chip => chip.band), [3, 2, null]);
  assert.equal(chips[1].label, "warm · 2 files · cognitive 20");
  assert.equal(chips[2].label, "2 more modules · open the band to see them");
  assert.equal(options.display.summary("UI", members, 10).length, 4, "everything fits when the row is wide enough");
});

test("#523: inspectors describe semantic evidence for mixed edges and bound rule instances", async () => {
  // Shapes from the semantic fixture: a mixed low → high edge whose sites are partly bound.
  const h = harness(), payload = authoringFixture();
  payload.evidenceTier = "mixed";
  Object.assign(payload.edges[0], {evidenceTier:"mixed", semanticSites:2,
    coverage:{sites:3,mappedSites:3,unresolvedSites:0,semanticSites:2,complete:true}});
  const binding = {document:{sourceSetId:"s",language:"rust",path:"src/a.rs"},revisionId:"r",range:{start:1,end:2},
    kind:"semanticBinding",syntaxId:null,callId:null,provenanceId:"call-orphan-0"};
  payload.rules.instances[0].evidence = [binding];
  payload.edges[0].status = "conforms";
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  h.renders[0].options.onSelectEdge(payload.edges[0]); await flush();
  const edgeText = text(h.get("architecture-inspector-content"));
  assert.match(edgeText, /Syntax evidence and fresh semantic bindings · not semantically complete/);
  assert.match(edgeText, /reference sites, 2 bound by semantic evidence/);
  assert.doesNotMatch(edgeText, /not compiler-resolved calls/);
  h.renders[0].options.onSelectModule(payload.modules[0]); await flush();
  const rule = descendants(h.get("architecture-inspector-content")).find(item => item.tagName === "button" && item.textContent.startsWith("$layers · "));
  assert.ok(rule); await rule.fire("click"); await flush();
  const [, pair] = rule.textContent.split("$layers · ");
  assert.match(pair, / → /);
  assert.equal(h.get("architecture-inspector-title").textContent, `$layers · ${pair}`, "the rule inspector names the modules from → to (#816)");
  const ruleText = text(h.get("architecture-inspector-content"));
  assert.match(ruleText, /Semantic evidence names a fresh producer binding/);
  assert.doesNotMatch(ruleText, /not destination symbol bindings/);
  // A syntax-only snapshot keeps the syntax wording.
  const plain = harness(), syntax = authoringFixture(); syntax.edges[0].status = "conforms";
  plain.setResponse(async () => ({payload:syntax})); await plain.controller.refresh();
  plain.renders[0].options.onSelectEdge(syntax.edges[0]); await flush();
  assert.match(text(plain.get("architecture-inspector-content")), /Syntax evidence · not compiler-resolved calls.*structural reference sites/s);
});

test("#1273: a resource instance is named by its endpoint and offers no pair list or exception", async () => {
  const h = harness(), payload = authoringFixture();
  const endpoint = {kind:"endpoint", method:"GET", pathTemplate:"/api/items/{id}"};
  Object.assign(payload.rules.instances[0], {rule:"one-owner", destination:endpoint, destinationLayer:null, owners:2});
  h.setResponse(async () => ({payload})); await h.controller.refresh();
  h.renders[0].options.onSelectModule(payload.modules[0]); await flush();
  const rule = descendants(h.get("architecture-inspector-content")).find(item => item.tagName === "button" && item.textContent.startsWith("one-owner · "));
  assert.ok(rule); assert.match(rule.textContent, / → GET \/api\/items\/\{id\}$/);
  const before = h.detailCalls.length;
  await rule.fire("click"); await flush();
  assert.match(h.get("architecture-inspector-title").textContent, / → GET \/api\/items\/\{id\}$/);
  const buttons = descendants(h.get("architecture-inspector-content")).filter(item => item.tagName === "button").map(item => item.textContent);
  assert.ok(!buttons.includes("Add exception for this pair"));
  assert.ok(h.detailCalls.slice(before).every(call => !call.url.includes("kind=pairs")), "no reference pairs are read for an endpoint");
});

// Deviations tree (#786): the module loads into node:vm with a small DOM stub and stub deps.
const deviationsSource = ["../web/deviations-model.js", "../web/architecture-deviations.js"].map(file => fs.readFileSync(path.join(__dirname, file), "utf8")).join("\n");
const plain = value => JSON.parse(JSON.stringify(value));
const deq = (actual, expected, message) => assert.deepEqual(plain(actual), plain(expected), message);
const callId = letter => `occ:v2:${letter.repeat(32)}`;
const docId = (file, language = "rust") => ({sourceSetId:"workspace",language,path:file,sid:`sid:${file}`});
const evidenceItem = props => ({document:docId("src/store.rs"),kind:"structuralReference",callId:null,caller:null,callerReason:null,spelling:"x",owner:null,
  target:null,targetReason:"structural_only",lines:null,range:{start:0,end:1},...props});
function deviationRows(hostile = "(anonymous)") {
  const store = docId("src/store.rs"), rules = docId("src/rules.rs"), peer = docId("src/peer.rs"), other = docId("src/other.rs");
  const o1 = {syntaxId:"o1",name:"enqueue",stableLookupKey:"S::enqueue"};
  const caller = {stableLookupKey:"S::enqueue",syntaxId:"o1",name:"enqueue",document:store};
  const definition = {syntaxId:"d1",displayKey:"rules::load",document:rules,lines:{start:5,end:9}};
  const row = (target, destination, sourceLayer, destinationLayer, referenceCount, kindCounts, evidence) => ({role:"production",
    instance:{rule:"$layers",status:"deviates",excepted:false,sourceLayer,destinationLayer,target,destination,referenceCount,kindCounts,evidence}});
  return [
    row(store, rules, "Storage", "UI", 10, {call:3,type:4,import:1,reference:2}, [
      evidenceItem({relationKind:"call",callId:callId("a"),caller,owner:o1,lines:{start:20,end:20},range:{start:200,end:210},target:definition,targetReason:null,spelling:"load"}),
      evidenceItem({relationKind:"call",callId:callId("b"),owner:{syntaxId:store.sid,name:null,stableLookupKey:null},lines:{start:10,end:10},range:{start:100,end:110}}),
      evidenceItem({relationKind:"type",owner:o1,lines:{start:12,end:12},range:{start:120,end:125},target:definition,targetReason:null,spelling:"Rules"}),
      evidenceItem({relationKind:"reference",owner:{syntaxId:"o2",name:hostile === "(anonymous)" ? null : hostile,stableLookupKey:null},lines:{start:30,end:31},range:{start:300,end:310},targetReason:"unresolved",spelling:hostile === "(anonymous)" ? "x" : hostile}),
      evidenceItem({relationKind:"import",callId:callId("c"),caller:{...caller,syntaxId:"o3",stableLookupKey:"S::boot",name:"boot"},owner:{syntaxId:"o3",name:"boot",stableLookupKey:"S::boot"},lines:{start:2,end:2},range:{start:20,end:30},targetReason:"external"}),
    ]),
    row(store, peer, "Storage", "Peer", 2, {call:0,type:0,import:0,reference:2}, [
      evidenceItem({relationKind:"reference",owner:o1,lines:{start:40,end:40},range:{start:400,end:410}}),
      evidenceItem({relationKind:"reference",owner:o1,lines:{start:41,end:41},range:{start:410,end:420}}),
    ]),
    row(other, rules, "Storage", "UI", 1, {call:1,type:0,import:0,reference:0}, [
      evidenceItem({document:other,relationKind:"call",callId:callId("d"),owner:null,lines:{start:3,end:3},range:{start:30,end:40}}),
    ]),
  ];
}
const deviationView = () => ({...pin,state:"ready",
  layers:[{name:"UI",order:1,shared:false},{name:"Storage",order:2,shared:false},{name:"Peer",order:2,shared:false}],
  edges:[
    {sourceLayer:"Storage",destinationLayer:"UI",role:"production",status:"deviates",excepted:false,count:11},
    {sourceLayer:"Storage",destinationLayer:"Peer",role:"production",status:"deviates",excepted:false,count:2},
    {sourceLayer:"Storage",destinationLayer:"UI",role:"production",status:"deviates",excepted:true,count:99},
    {sourceLayer:"Storage",destinationLayer:"UI",role:"test",status:"deviates",excepted:false,count:50},
    {sourceLayer:"UI",destinationLayer:"Storage",role:"production",status:"conforms",excepted:false,count:5}],
  rules:{counts:{unknown:2}}});
const deviationEdgeText = edge => ({bound:edge.destinationLayer === "Peer"});

function dnode(tagName) {
  return {tagName,id:"",className:"",textContent:"",children:[],parent:null,dataset:{},attrs:{},listeners:{},hidden:false,checked:false,type:"",
    append(...items) {for (const item of items) {item.parent = this;this.children.push(item);}},
    replaceChildren(...items) {this.children = [];this.textContent = "";this.append(...items);},
    setAttribute(key, value) {this.attrs[key] = String(value);},
    addEventListener(name, fn) {(this.listeners[name] ||= []).push(fn);},
    closest(selector) {for (let n = this; n; n = n.parent) if (n.className.split(" ").includes(selector.slice(1))) return n; return null;},
    focus() {this.focusedBy.active = this;}, scrollIntoView() {this.scrolled = true;},
    async dispatch(name, props = {}) {
      const event = {type:name,target:this,preventDefault() {this.prevented = true;},stopPropagation() {this.stopped = true;},...props};
      for (let n = this; n && !event.stopped; n = n.parent) {event.currentTarget = n;for (const fn of n.listeners[name] || []) await fn(event);}
      return event;
    }};
}
function deviationsHarness(options = {}) {
  const created = [], statics = new Map(), focus = {active:null}, menus = [], inspections = [], calls = {reads:[],sequences:[],drafts:[],opened:[],details:[],overview:0,conflicts:0,refreshes:0};
  const track = node => {node.focusedBy = focus;return node;};
  const document = {createElement:tag => {const node = track(dnode(tag));created.push(node);return node;},
    getElementById:id => created.findLast(item => item.id === id) || (statics.has(`#${id}`) ? statics.get(`#${id}`) : statics.set(`#${id}`, track(dnode("static"))).get(`#${id}`)),
    querySelector:selector => statics.has(selector) ? statics.get(selector) : statics.set(selector, track(dnode("static"))).get(selector)};
  const rows = options.rows || deviationRows(), state = {stale:false,usable:true,pages:options.pages || [[0, 2], [2, 3]],failAt:options.failAt ?? null,error:options.error ?? null,
    readError:null,eligible:true,view:options.view || deviationView()};
  const sandbox = {document,console,navigator:{clipboard:{writeText:async value => {sandbox.copied = value;}}},window:{TrellisContextMenu:{showContextMenu(event, actions, opts) {
    menus.push({target:event.currentTarget,actions,options:opts});event.stopPropagation();}}}};
  vm.createContext(sandbox);
  vm.runInContext(pinSource, sandbox);
  vm.runInContext(deviationsSource, sandbox);
  const deps = {
    details:async (params, active, offset) => {
      calls.details.push({params:plain(params),offset});
      if (state.error && calls.details.length > (state.failAt ?? 0)) throw state.error;
      const index = state.pages.findIndex(([from]) => from === offset), [from, to] = state.pages[index];
      return {items:rows.slice(from, to),nextOffset:index + 1 < state.pages.length ? state.pages[index + 1][0] : null,total:rows.length};
    },
    current:() => state.usable,basis:() => ({pin,rulesHash:"rules-one"}),view:() => state.view,targetLabel:identity => identity.path,
    eligible:() => state.eligible,portable:identity => ({path:identity.path}),beginDraft:async (...args) => {calls.drafts.push(plain(args));},
    edgeText:deviationEdgeText,
    inspectLine:(record, render) => {
      const target = track(dnode("div")), title = track(dnode("h3")), active = () => !state.stale && !target.dead;
      inspections.push({record,target,title});render(target, title, active);return active;
    },
    overview:() => {calls.overview++;},inspectUnknown:() => {calls.opened.push("unknown");},onConflict:() => {calls.conflicts++;},
    refresh:async () => {calls.refreshes++;},
    readSource:async (...args) => {if (state.readError) throw state.readError;calls.reads.push(args);},
    openSequence:async (...args) => {calls.sequences.push(args);},snapshot:() => ({snap:true}),
  };
  const dev = sandbox.window.TrellisDeviations.create(deps);
  const get = id => document.getElementById(id);
  const treeRows = () => descendants(get("architecture-deviations-tree")).filter(item => item.className.split(" ").includes("deviation-row"));
  const byLabel = start => treeRows().find(item => item.attrs["aria-label"].startsWith(start));
  const expandAll = async () => {for (let open = treeRows().find(item => item.attrs["aria-expanded"] === "false"); open; open = treeRows().find(item => item.attrs["aria-expanded"] === "false")) await open.dispatch("click");};
  const menuOf = row => descendants(row).find(item => item.className === "deviation-actions");
  return {dev,deps,get,sandbox,state,calls,menus,inspections,focus,rows,treeRows,byLabel,expandAll,menuOf,statics,
    notices:() => text(get("architecture-deviations-notices")),feedback:() => text(get("architecture-deviations-notices").children[3]).trim(),trigger:track(dnode("button"))};
}

test("deviation model: valid is a shape check and one bad row invalidates the read", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  assert.equal(rows.every(model.valid), true);
  const bad = mutate => {const copy = deviationRows();mutate(copy[0].instance);return model.valid(copy[0]);};
  assert.equal(bad(i => {i.kindCounts.call = -1;}), false);
  assert.equal(bad(i => {i.kindCounts.type = 1.5;}), false);
  assert.equal(bad(i => {delete i.kindCounts.import;}), false);
  assert.equal(bad(i => {i.evidence[0].relationKind = "rust_path";}), false);
  assert.equal(bad(i => {i.evidence[0].range = null;}), false);
  assert.equal(bad(i => {i.evidence = null;}), false);
  assert.equal(bad(i => {i.kindCounts.call = 99;}), true, "no sum re-check");
});

test("deviation model: build groups files, functions and lines, with per-file exactness", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations;
  const layers = deviationView().layers, tree = model.build(deviationRows(), layers);
  deq(plain(tree.totals), {files:2,references:13,calls:4});
  deq(tree.files.map(file => file.path), ["src/store.rs", "src/other.rs"]);
  const store = tree.files[0];
  deq(plain(store.edges.map(({key, direction, count}) => [key, direction, count])), [["Storage→UI", "up", 10], ["Storage→Peer", "cross", 2]]);
  deq([store.references, store.calls], [12, 3]);
  deq(plain(store.kinds), {call:3,type:4,import:1,reference:4});
  deq(plain(store.unlisted), {call:1,type:3,import:0,reference:1});
  deq(store.functions.map(fn => fn.label), ["S::enqueue", "(module level)", "(anonymous)", "S::boot"], "a call-tagged import is not a call, so S::boot has no call lines");
  deq(store.functions[0].lines.map(line => line.evidence.lines.start), [12, 20, 40, 41], "lines follow the site line");
  assert.equal(store.functions[0].callsExact, false, "2 of 3 calls are listed, so every function of the file is a bound");
  assert.equal(store.functions[2].refsExact, false);
  assert.equal(tree.files[1].functions[0].callsExact, true);
  assert.equal(tree.files[1].functions[0].label, "(module level)", "a null owner is the module");
  deq(plain(tree.files[1].unlisted), {call:0,type:0,import:0,reference:0});
});

test("deviation model: module level only for the file module, otherwise a name or anonymous", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  rows[2].instance.evidence[0].owner = {syntaxId:"sid:src/elsewhere.rs",name:null,stableLookupKey:null};
  assert.equal(model.build(rows, deviationView().layers).files[1].functions[0].label, "(anonymous)");
  rows[2].instance.evidence[0].owner = {syntaxId:"x",name:"helper",stableLookupKey:null};
  assert.equal(model.build(rows, deviationView().layers).files[1].functions[0].label, "helper");
});

test("deviation model: filter by edge and calls only", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, layers = deviationView().layers, tree = model.build(deviationRows(), layers);
  const peer = model.filter(tree, {edge:"Storage→Peer", callsOnly:false});
  deq(plain(peer.totals), {files:1,references:2,calls:0});
  assert.equal(peer.files[0].functions[0].callsExact, true, "exactness follows the instances that remain");
  deq(plain(peer.files[0].unlisted), {call:0,type:0,import:0,reference:0});
  const calls = model.filter(tree, {edge:null, callsOnly:true});
  deq(plain(calls.totals).files, 2);
  deq(calls.files[0].functions.map(fn => fn.label), ["(module level)", "S::enqueue"], "S::boot holds only an import with a caller");
  assert.equal(calls.files[0].functions.some(fn => fn.label === "(anonymous)"), false, "functions with no call are hidden");
  assert.equal(calls.files[0].functions.find(fn => fn.label === "S::enqueue").lines.length, 1);
  assert.equal(calls.files[0].edges.some(edge => edge.key === "Storage→Peer"), false);
  assert.equal(model.filter(tree, {edge:"Storage→Peer", callsOnly:true}).files.length, 0, "no calls on the peer edge");
});

test("deviation model: Calls only and the kind tag agree; a require with a caller is an import (#816)", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, layers = deviationView().layers;
  const store = docId("src/req.js", "javascript"), rules = docId("src/rules.js", "javascript");
  const boot = {syntaxId:"o3",name:"boot",stableLookupKey:"S::boot"}, caller = {stableLookupKey:"S::boot",syntaxId:"o3",name:"boot",document:store};
  const require = evidenceItem({document:store,relationKind:"import",callId:callId("c"),caller,owner:boot,lines:{start:2,end:2},range:{start:20,end:30}});
  const run = evidenceItem({document:store,relationKind:"call",callId:callId("d"),caller,owner:boot,lines:{start:3,end:3},range:{start:40,end:50}});
  const instance = (evidence, kindCounts) => [{role:"production",instance:{rule:"$layers",status:"deviates",excepted:false,sourceLayer:"Storage",destinationLayer:"UI",
    target:store,destination:rules,referenceCount:evidence.length,kindCounts,evidence}}];
  // Negative control: a require that carries a caller is tagged an import and leaves the Calls only list.
  const only = model.build(instance([require], {call:0,type:0,import:1,reference:0}), layers);
  assert.equal(only.files[0].functions[0].lines[0].kind, "import", "the tag is the relation kind, not the caller");
  deq([only.files[0].calls, only.files[0].functions[0].calls], [0, 0], "file and function call totals agree with the tag");
  deq(plain(model.filter(only, {edge:null, callsOnly:true}).totals), {files:0,references:0,calls:0}, "no call-tagged line, nothing under Calls only");
  // Positive: in the same function, the call-tagged line stays under Calls only and the import does not.
  const both = model.filter(model.build(instance([require, run], {call:1,type:0,import:1,reference:0}), layers), {edge:null, callsOnly:true});
  deq(plain(both.totals), {files:1,references:2,calls:1});
  deq(both.files[0].functions[0].lines.map(line => line.kind), ["call"], "Calls only keeps exactly the lines tagged call");
  assert.equal(both.files[0].functions[0].calls, 1);
  // Every line Calls only shows is tagged call, and every call-tagged line in the full tree is shown.
  const tree = model.build(deviationRows(), layers), lines = view => view.files.flatMap(file => file.functions.flatMap(fn => fn.lines));
  const kept = lines(model.filter(tree, {edge:null, callsOnly:true}));
  assert.ok(kept.length > 0 && kept.every(line => line.kind === "call"));
  deq(kept.map(line => line.key).sort(), lines(tree).filter(line => line.kind === "call").map(line => line.key).sort());
});

test("deviation model: kind tag, chips with bound, exception note, sequence test, line key", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations;
  assert.equal(model.kindOf({caller:{},relationKind:"import"}), "import", "a caller does not make it a call");
  assert.equal(model.kindOf({caller:null,relationKind:"type",callId:callId("a")}), "type", "never by callId");
  assert.equal(model.kindOf({relationKind:"call"}), "call");
  const chips = model.chips(deviationView(), deviationEdgeText);
  deq(plain(chips.all), {count:13,bound:true});
  deq(plain(chips.edges.map(({key, direction, count, bound}) => [key, direction, count, bound])),
    [["Storage→UI", "up", 11, false], ["Storage→Peer", "cross", 2, true]]);
  assert.equal(model.exceptionNote(1, "a.rs", "b.rs"), "Approves all 1 reference from a.rs to b.rs, including future ones on this pair.");
  assert.equal(model.exceptionNote(537, "a.rs", "b.rs"), "Approves all 537 references from a.rs to b.rs, including future ones on this pair.");
  assert.equal(model.canOpenSequence({caller:{syntaxId:"s",stableLookupKey:"k"},callId:callId("a"),relationKind:"import"}), true);
  assert.equal(model.canOpenSequence({caller:{syntaxId:"s",stableLookupKey:"k"},callId:null}), false);
  assert.equal(model.canOpenSequence({caller:null,callId:callId("a")}), false);
  const [first] = deviationRows();
  assert.equal(model.lineKey(first.instance, first.instance.evidence[0]),
    JSON.stringify(["workspace", "src/store.rs", JSON.stringify(["workspace", "rust", "src/rules.rs"]), 200, 210, "call", callId("a")]));
});

test("deviations keyboard actions", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations;
  const rows = [{key:"f1",level:1,expandable:true,expanded:true,parent:null},{key:"fn",level:2,expandable:true,expanded:false,parent:"f1"},
    {key:"l",level:3,expandable:false,expanded:false,parent:"fn"},{key:"f2",level:1,expandable:true,expanded:false,parent:null},
    {key:"more",level:2,expandable:false,expanded:false,parent:"f2"}];
  const act = (index, key) => plain(model.keyAction(rows, index, key));
  deq(act(0, "ArrowDown"), {focus:1});
  deq(act(4, "ArrowDown"), {focus:4}, "clamped at the end");
  deq(act(0, "ArrowUp"), {focus:0}, "clamped at the start");
  deq(act(2, "Home"), {focus:0});
  deq(act(1, "End"), {focus:4});
  deq(act(1, "ArrowRight"), {focus:1,expand:"fn"});
  deq(act(0, "ArrowRight"), {focus:1}, "an expanded row moves to its first child");
  deq(act(2, "ArrowRight"), {focus:2}, "a line does nothing");
  deq(act(0, "ArrowLeft"), {focus:0,collapse:"f1"});
  deq(act(1, "ArrowLeft"), {focus:0}, "a collapsed row moves to its parent");
  deq(act(2, "ArrowLeft"), {focus:1});
  deq(act(3, "ArrowLeft"), {focus:3}, "a level-1 row does nothing");
  deq(act(0, "Enter"), {focus:0,toggle:"f1"});
  deq(act(1, " "), {focus:1,toggle:"fn"});
  deq(act(2, "Enter"), {focus:2,select:"l"});
  deq(act(4, "Enter"), {focus:4}, "the unlisted row has no action");
  assert.equal(model.keyAction(rows, 0, "a"), null);
  assert.equal(model.keyAction(rows, 0, "Tab"), null);
});

test("one unknown rule instance reads in the singular", async () => {
  const h = deviationsHarness({view:{...deviationView(), rules:{counts:{unknown:1}}}});
  await h.dev.open(h.trigger);
  assert.match(h.notices(), /1 unknown rule instance is not a deviation\./);
});

test("deviations read sends the five filters and pages until nextOffset is null", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  deq(h.calls.details.map(call => call.offset), [0, 2]);
  deq(h.calls.details[0].params, {kind:"instances",rule:"$layers",status:"deviates",role:"production",excepted:"false",limit:"500"});
  assert.equal(h.dev.isOpen(), true);
  assert.equal(h.get("architecture-deviations").hidden, false);
  assert.equal(h.statics.has("#architecture-diagram"), false, "the tree is its own tab: it hides nothing of Architecture (#965)");
  assert.equal(h.get("architecture-deviations-summary").textContent, "2 files · 13 deviating references · 4 calls");
  assert.equal(h.get("architecture-deviations-tree").attrs["aria-busy"], "false");
  assert.equal(h.get("architecture-deviations-notices").attrs.role, "status");
  assert.match(h.notices(), /2 unknown rule instances are not deviations\./);
  assert.equal(h.get("architecture-deviations-inspect").textContent, "Inspect same-layer and unassigned references");
  await h.get("architecture-deviations-inspect").dispatch("click");
  deq(h.calls.opened, ["unknown"], "the unknown count links to the existing same-layer and unassigned view");
  assert.equal(h.dev.isOpen(), true, "in Architecture (#965); the tab's tree stays read for its return");
});

test("deviation rows: names, badges, kind tags, tabindex and unlisted footer", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  const file = h.byLabel("src/store.rs");
  assert.equal(file.attrs["aria-label"], "src/store.rs, 3 calls, 12 references, upward: UI 10 references, peer or shared: Peer 2 references");
  deq(descendants(file).filter(item => item.className === "deviation-edge").map(item => item.textContent), ["▲ UI 10", "⇄ Peer 2"], "the design's compact reach form, in references");
  assert.equal(/deviations?\b/.test(text(file)), false, "a file row counts references, not deviations");
  assert.equal(file.attrs["aria-expanded"], "false");
  await h.expandAll();
  const enqueue = h.byLabel("S::enqueue");
  assert.equal(enqueue.attrs["aria-label"], "S::enqueue, calls: at least 1, sampled, references: at least 4, sampled");
  assert.equal(h.byLabel("src/other.rs").attrs["aria-label"], "src/other.rs, 1 call, 1 reference, upward: UI 1 reference");
  const more = h.treeRows().find(row => row.attrs["aria-label"].startsWith("+ 5 more not listed"));
  assert.equal(more.attrs["aria-label"], "+ 5 more not listed: 1 call · 3 type uses · 1 reference");
  assert.equal(more.attrs["aria-expanded"], undefined);
  const kinds = h.treeRows().filter(row => row.dataset.level === "3").map(row => descendants(row).find(item => item.className.includes("deviation-kind")));
  deq(kinds.map(tag => [tag.dataset.kind, tag.textContent]).sort(), [["call", "call"], ["call", "call"], ["call", "call"], ["import", "import"], ["reference", "reference"], ["reference", "reference"], ["reference", "reference"], ["type", "type use"]].sort());
  const unresolved = h.treeRows().find(row => /no semantic binding for this site$/.test(row.attrs["aria-label"]));
  assert.match(text(unresolved), /→ rules\.rs · file only/);
  assert.equal(descendants(unresolved).find(item => item.className === "deviation-target").attrs.title, "src/rules.rs · file only: no semantic binding for this site");
  assert.match(unresolved.attrs["aria-label"], /file only: no semantic binding for this site$/);
  const bound = h.treeRows().find(row => /^Line 20,/.test(row.attrs["aria-label"]));
  assert.equal(bound.attrs["aria-label"], "Line 20, rules::load, call, defined at src/rules.rs:5");
  const target = descendants(bound).find(item => item.className === "deviation-target");
  assert.equal(target.textContent, "→ rules.rs:5", "one short line: the file name and line");
  assert.equal(target.attrs.title, "src/rules.rs:5");
  const stops = h.treeRows().filter(row => row.attrs.tabindex === "0");
  assert.equal(stops.length, 1, "one tab stop in the tree");
  assert.equal(descendants(h.get("architecture-deviations-tree")).filter(item => item.className === "deviation-actions" && item.attrs.tabindex === "0").length, 0);
  await bound.dispatch("click");
  assert.equal(h.treeRows().filter(row => row.attrs.tabindex === "0").length, 1);
  assert.equal(h.menuOf(bound).attrs.tabindex, "0");
  assert.equal(descendants(h.get("architecture-deviations-tree")).filter(item => item.className === "deviation-actions" && item.attrs.tabindex === "0").length, 1);
  assert.equal(h.menuOf(bound).attrs["aria-label"], "Actions for line 20 in src/store.rs");
  assert.equal(h.menuOf(bound).attrs["aria-haspopup"], "menu");
});

test("deviations hostile repository text stays literal", async () => {
  const hostile = "<img src=x onerror=alert(1)>";
  const h = deviationsHarness({rows:deviationRows(hostile)});
  await h.dev.open(h.trigger);
  await h.expandAll();
  assert.equal(descendants(h.get("architecture-deviations")).some(item => item.tagName === "img"), false);
  assert.ok(h.treeRows().some(row => text(row).includes(hostile)));
  const line = h.treeRows().find(row => row.dataset.level === "3" && row.attrs["aria-label"].includes(hostile));
  await line.dispatch("click");
  assert.ok(text(h.inspections.at(-1).target).includes(hostile));
});

test("deviations errors: conflict, rules_conflict, 503 and invalid copy; no partial tree", async () => {
  const cases = [
    [Object.assign(new Error("x"), {status:409,code:"revision_conflict"}), "The index moved to a newer revision. Reload deviations.", 1],
    [Object.assign(new Error("x"), {status:409,code:"pin_expired"}), "The index moved to a newer revision. Reload deviations.", 1],
    [Object.assign(new Error("x"), {status:409,code:"rules_conflict"}), "Rules changed since these deviations were loaded. Reload deviations.", 0],
    [Object.assign(new Error("x"), {status:503,code:"architecture_building"}), "Architecture is still building for this revision.", 0],
  ];
  for (const [error, copy, conflicts] of cases) {
    const h = deviationsHarness({error,failAt:1});
    await h.dev.open(h.trigger);
    assert.equal(h.calls.details.length, 2, "page 2 is the failing read");
    assert.match(h.notices(), new RegExp(copy.replace(/[.]/g, "\\.")));
    assert.equal(h.treeRows().length, 0, "page 1 is discarded");
    assert.equal(h.get("architecture-deviations-summary").textContent, "");
    assert.equal(h.calls.conflicts, conflicts);
    assert.ok(h.get("architecture-deviations-reload"));
  }
  const rows = deviationRows();
  rows[2].instance.kindCounts = {call:1};
  const invalid = deviationsHarness({rows});
  await invalid.dev.open(invalid.trigger);
  assert.match(invalid.notices(), /Invalid Architecture detail response\. Nothing displayed\./);
  assert.equal(invalid.treeRows().length, 0);
});

test("deviations reload reopens with the same filters and no selection", async () => {
  const h = deviationsHarness({error:Object.assign(new Error("x"), {status:409,code:"rules_conflict"}),failAt:1});
  await h.dev.open(h.trigger);
  await h.get("architecture-deviations-reload").dispatch("click");
  assert.equal(h.calls.refreshes, 1);
  h.dev.reset(true);
  assert.equal(h.dev.isOpen(), false);
  h.state.error = null;
  await h.dev.afterRefresh();
  assert.equal(h.dev.isOpen(), true);
  assert.equal(h.treeRows().length, 2);
  const chip = name => descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key === name);
  await chip("Storage→UI").dispatch("click");
  await h.get("architecture-deviations-calls").dispatch("change", {});
  h.get("architecture-deviations-calls").checked = true;
  await h.get("architecture-deviations-calls").dispatch("change");
  await h.expandAll();
  await h.treeRows().find(row => row.dataset.level === "3").dispatch("click");
  h.dev.reopenAfterRefresh();
  h.dev.reset(true);
  await h.dev.afterRefresh();
  assert.equal(chip("Storage→UI").attrs["aria-pressed"], "true");
  assert.equal(h.get("architecture-deviations-calls").checked, true);
  assert.equal(h.dev.snapshot().selected, null);
  assert.equal(h.treeRows().filter(row => row.attrs["aria-selected"] === "true").length, 0);
  await h.dev.afterRefresh();
});

test("a reset that is not a refresh drops the pending reopen request", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  const chip = name => descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key === name);
  await chip("Storage→UI").dispatch("click");
  h.dev.reopenAfterRefresh();
  h.dev.reset();
  await h.dev.show("Storage→Peer");
  h.dev.reset(true);
  await h.dev.afterRefresh();
  assert.equal(h.dev.isOpen(), true, "the Deviations tab's tree opens after a refresh (#965)");
  assert.equal(chip("Storage→Peer").attrs["aria-pressed"], "true", "on its own state, not the dropped request's chip");
  h.dev.reset();
  await h.dev.open(h.trigger);
  h.dev.reopenAfterRefresh();
  h.dev.reset(true);
  await h.dev.afterRefresh();
  assert.equal(h.dev.isOpen(), true, "the refresh's own reset keeps the request");
});

test("deviations line menu: three triggers pass the same actions and label", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  await h.expandAll();
  const line = h.treeRows().find(row => row.dataset.level === "3" && /Line 20,/.test(row.attrs["aria-label"]));
  await line.dispatch("contextmenu");
  await line.dispatch("keydown", {key:"ContextMenu"});
  await line.dispatch("keydown", {key:"F10",shiftKey:true});
  await h.menuOf(line).dispatch("click");
  assert.equal(h.menus.length, 4);
  assert.deepEqual(h.menus.map(menu => menu.target === line ? "row" : menu.target === h.menuOf(line) ? "button" : "other"), ["row", "row", "row", "button"]);
  for (const menu of h.menus) {
    deq(plain(menu.options), {label:"Line actions"});
    deq(menu.actions.map(action => action.label), ["Open in Sequence", "Go to call site", "Go to definition · src/rules.rs:5", "Copy location", "Add exception for this file pair…"]);
  }
  assert.equal(h.inspections.at(-1).record.evidence.range.start, 200, "opening the menu selects the line");
  assert.equal(line.attrs["aria-selected"], "true");
  const plainKey = await line.dispatch("keydown", {key:"a"});
  assert.equal(h.menus.length, 4);
  assert.equal(plainKey.prevented, undefined);
  const noTarget = h.treeRows().find(row => row.dataset.level === "3" && /Line 10,/.test(row.attrs["aria-label"]));
  await noTarget.dispatch("contextmenu");
  deq(h.menus.at(-1).actions.map(action => action.label), ["Go to call site", "Copy location", "Add exception for this file pair…"],
    "unavailable items are omitted: no caller key and no target");
  h.state.eligible = false;
  await noTarget.dispatch("contextmenu");
  deq(h.menus.at(-1).actions.map(action => action.label), ["Go to call site", "Copy location"]);
});

test("deviations line actions call the open hooks with the captured evidence", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  await h.expandAll();
  const line = h.treeRows().find(row => row.dataset.level === "3" && /Line 20,/.test(row.attrs["aria-label"]));
  await line.dispatch("contextmenu");
  const run = label => h.menus.at(-1).actions.find(action => action.label.startsWith(label)).run();
  await run("Open in Sequence");
  const [caller, sites, revision, snap] = h.calls.sequences[0];
  assert.equal(caller.syntaxId, "o1");
  assert.equal(sites.length, 1);
  assert.equal(sites[0].callId, callId("a"));
  assert.equal(revision.indexRevision, 1);
  deq(plain(snap), {snap:true});
  await run("Go to call site");
  deq(plain(h.calls.reads[0][0]), {path:"src/store.rs",range:{startLine:20,endLine:20,startByte:200,endByte:210}});
  await run("Go to definition");
  deq(plain(h.calls.reads[1][0]), {path:"src/rules.rs",range:{startLine:5,endLine:9}});
  await run("Add exception");
  deq(h.calls.drafts[0], [{type:"addExceptions",pairs:[{source:{path:"src/store.rs"},destination:{path:"src/rules.rs"}}],reason:""},
    "Approves all 10 references from src/store.rs to src/rules.rs, including future ones on this pair."]);
  assert.equal(h.focus.active, h.get("architecture-reason"));
});

test("deviations inspector actions use the current guard after a second selection", async () => {
  const h = deviationsHarness(), inspect = h.deps.inspectLine, seen = [];
  h.deps.inspectLine = (record, render) => {
    const prior = h.inspections.at(-1);
    if (prior) prior.target.dead = true;
    return inspect(record, render);
  };
  h.deps.readSource = async (site, pin, active) => { seen.push({action:"read", path:site.path, active:active()}); };
  h.deps.openSequence = async (caller, sites, pin, snap, active) => { seen.push({action:"sequence", active:active()}); };
  await h.dev.open(h.trigger);
  await h.expandAll();
  const line = n => h.treeRows().find(row => row.dataset.level === "3" && new RegExp(`Line ${n},`).test(row.attrs["aria-label"]));
  const click = label => descendants(h.inspections.at(-1).target).find(item => item.tagName === "button" && item.textContent.startsWith(label)).dispatch("click");
  await line(10).dispatch("click");
  await line(20).dispatch("click");
  assert.equal(h.inspections.length, 2);
  assert.equal(h.inspections[0].target.dead, true, "the first inspector's guard is invalidated");
  await click("Go to call site");
  await click("Go to definition");
  await click("Open in Sequence");
  deq(seen, [{action:"read",path:"src/store.rs",active:true},{action:"read",path:"src/rules.rs",active:true},{action:"sequence",active:true}]);
});

test("deviations copy location writes, announces and falls back", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  await h.expandAll();
  const line = h.treeRows().find(row => row.dataset.level === "3" && /Line 20,/.test(row.attrs["aria-label"]));
  await line.dispatch("contextmenu");
  const copy = () => h.menus.at(-1).actions.find(action => action.label === "Copy location").run();
  await copy();
  assert.equal(h.sandbox.copied, "src/store.rs:20");
  assert.equal(h.feedback(), "Copied src/store.rs:20");
  h.sandbox.navigator = {clipboard:{writeText:async () => { throw new Error("denied"); }}};
  await copy();
  assert.equal(h.feedback(), "Copy failed. Location: src/store.rs:20");
  const span = descendants(h.get("architecture-deviations-notices")).find(item => item.tagName === "span");
  assert.equal(span.attrs.style, undefined, "selectable fallback text is a plain span");
  h.sandbox.navigator = {};
  h.sandbox.copied = null;
  await copy();
  assert.equal(h.feedback(), "Copy failed. Location: src/store.rs:20");
  assert.equal(h.sandbox.copied, null);
});

test("deviations line action errors stay in the Deviations notices", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  await h.expandAll();
  const line = h.treeRows().find(row => row.dataset.level === "3" && /Line 20,/.test(row.attrs["aria-label"]));
  await line.dispatch("click");
  const panel = h.inspections.at(-1).target;
  const button = label => descendants(panel).find(item => item.tagName === "button" && item.textContent.startsWith(label));
  assert.ok(button("Open in Sequence").className.includes("deviation-primary"), "a call with a caller leads with Sequence");
  assert.match(text(panel), /Call · runs code in a higher layer/);
  assert.match(text(panel), /Semantic binding · run by enqueue/);
  assert.equal(h.inspections.at(-1).title.textContent, "src/store.rs:20");
  h.state.readError = new Error("source gone");
  await button("Go to call site").dispatch("click");
  assert.equal(h.feedback(), "source gone");
  h.state.readError = Object.assign(new Error("cancelled"), {name:"AbortError"});
  await button("Go to definition").dispatch("click");
  assert.equal(h.feedback(), "source gone", "an abort is not reported");
  h.state.readError = new Error("stale");
  h.state.stale = true;
  await button("Go to call site").dispatch("click");
  assert.equal(h.feedback(), "source gone", "an inactive guard reports nothing");
  const no = h.treeRows().find(row => row.dataset.level === "3" && /Line 10,/.test(row.attrs["aria-label"]));
  h.state.stale = false;
  await no.dispatch("click");
  const second = descendants(h.inspections.at(-1).target);
  assert.match(text(h.inspections.at(-1).target), /no measured caller: /);
  assert.ok(second.find(item => item.tagName === "button" && item.textContent === "Go to call site").className.includes("deviation-primary"));
  assert.match(text(h.inspections.at(-1).target), /Approves all 10 references/);
});

test("deviations hidden selection: notice, Clear filter, never auto-selected", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  await h.expandAll();
  const type = h.treeRows().find(row => row.dataset.level === "3" && /Line 12,/.test(row.attrs["aria-label"]));
  await type.dispatch("click");
  assert.match(text(h.inspections.at(-1).target), /Type use · names a type from a higher layer/);
  const selections = h.inspections.length, overview = h.calls.overview, calls = h.get("architecture-deviations-calls");
  calls.checked = true;
  await calls.dispatch("change");
  assert.match(h.notices(), /Selected line is hidden by this filter\./);
  assert.equal(h.calls.overview, overview + 1);
  assert.equal(h.inspections.length, selections);
  assert.equal(h.dev.snapshot().selected, null);
  assert.equal(h.focus.active, calls, "focus stays on the changed control");
  assert.equal(h.get("architecture-deviations-summary").textContent, "2 files · 4 deviating calls");
  await h.get("architecture-deviations-clear").dispatch("click");
  assert.equal(h.notices().includes("hidden by this filter"), false);
  assert.equal(calls.checked, false);
  assert.equal(h.inspections.length, selections, "nothing is selected");
  assert.equal(h.treeRows().filter(row => row.attrs["aria-selected"] === "true").length, 0);
  const chip = descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key === "Storage→Peer");
  assert.equal(chip.attrs["aria-label"], "Peer or shared: Storage → Peer, 2 references");
  assert.equal(chip.textContent, "⇄ Storage → Peer · 2", "exact count, no ≥; the bound is said in words below the chips");
  assert.match(h.get("architecture-deviations-coverage").textContent, /^Counts are references mapped to a file\. Some sites in Storage stayed unresolved/);
  await chip.dispatch("click");
  const pressed = descendants(h.get("architecture-deviations-edges")).find(item => item.dataset.key === "Storage→Peer");
  assert.equal(pressed.attrs["aria-pressed"], "true");
  assert.equal(chip.attrs["aria-pressed"], "false", "the stale node is replaced");
  assert.equal(h.treeRows().filter(row => row.dataset.level === "1").length, 1);
  calls.checked = true;
  await calls.dispatch("change");
  assert.match(h.get("architecture-deviations-state").textContent, /^No calls on this edge at .*Turn off Calls only to see type uses, imports and references\.$/);
});

test("deviations keyboard drives the tree with a roving tabindex", async () => {
  const h = deviationsHarness();
  await h.dev.open(h.trigger);
  const tree = h.get("architecture-deviations-tree"), press = (key, target) => tree.dispatch("keydown", {key,target:target || h.treeRows().find(row => row.attrs.tabindex === "0")});
  const active = () => h.treeRows().find(row => row.attrs.tabindex === "0");
  assert.match(active().attrs["aria-label"], /^src\/store\.rs/);
  await press("ArrowRight");
  assert.equal(h.byLabel("src/store.rs").attrs["aria-expanded"], "true");
  assert.match(active().attrs["aria-label"], /^src\/store\.rs/);
  await press("ArrowRight");
  assert.match(active().attrs["aria-label"], /^S::enqueue/);
  await press("Enter");
  assert.equal(active().attrs["aria-expanded"], "true");
  await press("ArrowDown");
  assert.equal(active().dataset.level, "3");
  const event = await press("Enter");
  assert.equal(event.prevented, true);
  assert.equal(active().attrs["aria-selected"], "true");
  assert.equal(h.inspections.length, 1);
  await press("ArrowLeft");
  assert.match(active().attrs["aria-label"], /^S::enqueue/);
  await press("ArrowLeft");
  assert.equal(active().attrs["aria-expanded"], "false");
  assert.equal(h.dev.snapshot().selected !== null, true, "collapsing a parent keeps the selection");
  await press("End");
  await press("Home");
  assert.match(active().attrs["aria-label"], /^src\/store\.rs/);
  const other = await press("x");
  assert.equal(other.prevented, undefined);
  const menu = h.treeRows().find(row => row.dataset.level === "3");
  assert.equal(menu, undefined, "collapsed lines are not rendered");
});

// #1271: a Cargo path dependency's site is structural, at range {0,0} with no lines. The same dependency in
// `[dependencies]` and `[build-dependencies]` gives one instance two such sites, alike in every field a line key
// reads: they stay two lines, each with its own key, under any filter, and the keyboard reaches both.
function cargoRows() {
  const lib = docId("crates/app/src/lib.rs"), spike = docId("spike/m0/src/lib.rs");
  const site = () => evidenceItem({document:lib,relationKind:"import",owner:{syntaxId:lib.sid,name:null,stableLookupKey:null},lines:null,
    range:{start:0,end:0},targetReason:"structural_only",spelling:"m0"});
  return [{role:"production",instance:{rule:"$layers",status:"deviates",excepted:false,sourceLayer:"Storage",destinationLayer:"UI",target:lib,
    destination:spike,referenceCount:2,kindCounts:{call:0,type:0,import:2,reference:0},evidence:[site(), site()]}}];
}

test("deviation model: two alike Cargo sites of one instance are two lines with their own keys", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations;
  const rows = cargoRows(), lines = view => view.files.flatMap(file => file.functions.flatMap(fn => fn.lines));
  const tree = model.build(rows, deviationView().layers), keys = lines(tree).map(line => line.key);
  assert.equal(keys.length, 2);
  assert.notEqual(keys[0], keys[1]);
  assert.equal(keys[0], model.lineKey(rows[0].instance, rows[0].instance.evidence[0]), "the first keeps the plain key");
  assert.equal(keys[1], model.lineKey(rows[0].instance, rows[0].instance.evidence[1], 1));
  deq(lines(model.filter(tree, {edge:"Storage→UI", callsOnly:false})).map(line => line.key), keys, "a filter keeps each line's key");
});

test("deviations: the keyboard and selection reach each of two alike Cargo lines", async () => {
  const h = deviationsHarness({rows:cargoRows(), pages:[[0, 1]]});
  await h.dev.open(h.trigger);
  await h.expandAll();
  const lines = () => h.treeRows().filter(row => row.dataset.level === "3");
  const tree = h.get("architecture-deviations-tree");
  const press = key => tree.dispatch("keydown", {key,target:h.treeRows().find(row => row.attrs.tabindex === "0")});
  assert.equal(lines().length, 2);
  await lines()[1].dispatch("click");
  deq(lines().map(row => row.attrs["aria-selected"]), ["false", "true"], "selecting the second selects only it");
  await lines()[0].dispatch("click");
  deq(lines().map(row => row.attrs["aria-selected"]), ["true", "false"]);
  deq(lines().map(row => row.attrs.tabindex), ["0", "-1"]);
  await press("ArrowDown");
  deq(lines().map(row => row.attrs.tabindex), ["-1", "0"], "ArrowDown moves past the first to the second");
  await press("Enter");
  deq(lines().map(row => row.attrs["aria-selected"]), ["false", "true"]);
  await press("ArrowUp");
  deq(lines().map(row => row.attrs.tabindex), ["0", "-1"]);
});

test("deviations snapshot and restore round trip; a missing line selects nothing", async () => {
  const first = deviationsHarness();
  assert.equal(first.dev.snapshot(), null);
  await first.dev.open(first.trigger);
  await first.expandAll();
  const line = first.treeRows().find(row => row.dataset.level === "3" && /Line 20,/.test(row.attrs["aria-label"]));
  await line.dispatch("click");
  const saved = plain(first.dev.snapshot());
  assert.equal(saved.chip, null);
  assert.equal(saved.callsOnly, false);
  assert.equal(saved.expanded.length, 7, "every file and function was opened");
  assert.equal(typeof saved.selected, "string");

  const second = deviationsHarness();
  await second.dev.restore(saved, () => true);
  assert.equal(second.dev.isOpen(), true);
  const restored = second.treeRows().find(row => row.attrs["aria-selected"] === "true");
  assert.match(restored.attrs["aria-label"], /^Line 20,/);
  assert.equal(restored.scrolled, true);
  assert.equal(second.focus.active, restored);
  assert.equal(second.inspections.length, 1);
  assert.equal(second.inspections[0].record.evidence.range.start, 200);
  deq(plain(second.dev.snapshot()), saved);

  const third = deviationsHarness();
  await third.dev.restore({...saved,selected:JSON.stringify(["gone"])}, () => true);
  assert.match(third.notices(), /The selected line is no longer listed\./);
  assert.equal(third.inspections.length, 0);
  assert.equal(third.treeRows().filter(row => row.attrs["aria-selected"] === "true").length, 0);
  assert.equal(third.calls.overview, 1);

  const stale = deviationsHarness();
  await stale.dev.restore(saved, () => false);
  assert.equal(stale.dev.isOpen(), false);
  assert.equal(stale.calls.details.length, 0);
});

// One app (#789): the switcher, the scoped slice, scoped counts, the no-layers help and the held snapshot.
function appsFixture(hash = "rules-one") {
  const dto = fixture("max", hash), web = identity("web/app.js"), tool = identity("tools/build.js"), extra = identity("src/extra.rs"), script = identity("scripts/a.sh");
  const unassigned = (id, app) => ({identity:id,layer:null,app,physicalLines:1,declarationCount:1,roleCounts:{production:1,test:0},metrics:{cognitive:1}});
  dto.layers = [{name:"UI",order:1,shared:false,app:"web",apps:null}, {name:"Storage",order:1,shared:false,app:"daemon",apps:null},
    {name:"Common",shared:true,app:null,apps:null}, {name:"Only",shared:true,app:null,apps:["daemon"]}];
  dto.modules[0].app = "web"; dto.modules[1].app = "daemon";
  dto.modules.push(unassigned(web, "web"), unassigned(extra, "daemon"), unassigned(tool, "scripts"), unassigned(script, "scripts"));
  const counts = (comparable, deviates, unknown) => ({comparable, conforms:comparable - deviates - unknown, deviates, unknown, excepted:0});
  const app = (name, kind, manifest, root, languages, fileCount, unassignedFileCount, appCounts) =>
    ({name, kind, manifest, roots:[root], entries:[], languages, fileCount, source:"manifest", counts:appCounts, unassignedFileCount});
  dto.apps = [app("web", "npm", "web/package.json", "web", ["javascript"], 2, 1, counts(10, 3, 2)),
    app("daemon", "cargo", "Cargo.toml", "src", ["rust"], 3, 1, counts(6, 1, 1)),
    app("scripts", "npm", "tools/package.json", "tools", ["javascript"], 2, 2, counts(0, 0, 0))];
  dto.noApp = {counts:counts(0, 0, 0), unassignedFileCount:0};
  dto.rules.counts = counts(16, 4, 3);
  dto.rules.unassignedCount = 4;
  return dto;
}
const appButtons = h => h.get("architecture-apps").children.map(item => item.textContent);
const pressedApps = h => h.get("architecture-apps").children.filter(item => item.attrs["aria-pressed"] === "true").map(item => item.textContent);
const chooseApp = async (h, label) => { await h.get("architecture-apps").children.find(item => item.textContent === label).fire("click"); await flush(); };

test("AC8 the app switcher appears only with two or more apps, as a labelled group of pressed buttons", async () => {
  const none = harness(); await none.controller.refresh();
  assert.equal(none.get("architecture-apps").hidden, true); assert.equal(none.get("architecture-source-line").hidden, true);
  const one = harness(), single = appsFixture(); single.apps = single.apps.slice(0, 1);
  one.setResponse(async () => ({payload:single})); await one.controller.refresh();
  assert.equal(one.get("architecture-apps").hidden, true, "one app is today's single stack");
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.equal(h.get("architecture-apps").hidden, false);
  assert.deepEqual(appButtons(h), ["All apps", "web · javascript", "daemon · rust", "scripts · javascript"], "no tooling chip");
  assert.deepEqual(pressedApps(h), ["All apps"]);
  assert.match(text(h.get("architecture-source-line")).trim(), /^3 apps · hidden layers and unassigned files grouped below$/);
  assert.deepEqual(h.renders.map(render => render.options.title), ["web · ordered layers", "daemon · ordered layers"], "All apps draws one column per app that has layers");
});

test("the footnote names only the manifests detection reads, and All apps says when no interface was measured", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.match(h.get("architecture-footnote").textContent, /^Apps are detected from build manifests \(Cargo binary packages, package\.json, pyproject\.toml, and runnable Maven and Gradle modules\) or authored in \.trellis\/rules\.toml\. /);
  assert.doesNotMatch(h.get("architecture-footnote").textContent, /Python/);
  assert.match(text(h.get("architecture-diagram")), /No HTTP interface measured between web, daemon and scripts\. This does not prove absence\./);
  await chooseApp(h, "web · javascript");
  assert.doesNotMatch(text(h.get("architecture-diagram")), /No HTTP interface measured/, "a one-app view has no pair to speak of");
  const measured = harness(); measured.setResponse(async () => ({payload:interfacesFixture()})); await measured.controller.refresh();
  assert.doesNotMatch(text(measured.get("architecture-diagram")), /No HTTP interface measured/, "a measured interface needs no empty state");
});

test("AC9/AC11 choosing an app draws only its slice of the held snapshot and never reads", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  assert.equal(h.calls.length, 1, "the switcher re-draws and never reads");
  const {view, options} = h.renders.at(-1);
  assert.equal(options.title, "web · ordered layers");
  assert.deepEqual([...view.layers].map(layer => layer.name), ["UI", "Common"], "its layer plus the shared layer that serves every app; not the daemon-only one");
  assert.deepEqual([...view.modules].map(module => module.identity.path), ["src/a.rs", "web/app.js"], "its layer's files and its unassigned files");
  assert.equal(view.edges.length, 0, "an edge needs both layers in the set");
  assert.deepEqual([...options.layerStats(view.layers[0])], [], "the UI band no longer counts its edge into the daemon's Storage layer");
  assert.deepEqual(pressedApps(h), ["web · javascript"]);
  assert.match(text(h.get("architecture-source-line")).trim(), /^web · roots web · Detected from web\/package\.json \(npm\)$/);
  assert.match(h.get("architecture-summary").textContent, /^2 file modules · 0 production/);
  await chooseApp(h, "daemon · rust");
  assert.deepEqual([...h.renders.at(-1).view.layers].map(layer => layer.name), ["Storage", "Common", "Only"]);
  const before = h.renders.length;
  await chooseApp(h, "All apps");
  assert.deepEqual(h.renders.slice(before).map(render => render.options.title), ["web · ordered layers", "daemon · ordered layers"]);
  assert.equal(h.calls.length, 1);
});

test("AC12 review_chip_scopes_to_app and unassigned_chip_scopes_to_app", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.deepEqual(descendants(h.get("architecture-inspector-content")).filter(item => item.className === "architecture-chip").map(item => item.textContent),
    ["4 deviations", "4 unassigned files", "0 exceptions"], "All apps stays checkout-wide");
  await chooseApp(h, "web · javascript");
  const chips = descendants(h.get("architecture-inspector-content")).filter(item => item.className === "architecture-chip");
  assert.deepEqual(chips.map(item => item.textContent), ["3 deviations", "1 unassigned file", "0 exceptions"]);
  await h.get("architecture-unassigned").fire("click");
  assert.deepEqual(descendants(h.get("architecture-review-list")).filter(item => item.className === "architecture-rule-row").map(row => row.dataset.source), ["web/app.js"]);
  assert.match(h.get("architecture-review-scope").textContent, /^Unassigned files in web/);
  await h.get("architecture-review").fire("click"); await flush();
  assert.ok(h.detailCalls.length > 0);
  for (const call of h.detailCalls) assert.equal(new URL(call.url, "http://local").searchParams.get("app"), "web", "the Deviations tree lists the app's instances");
  await chooseApp(h, "All apps");
  h.detailCalls.length = 0; await h.get("architecture-review").fire("click"); await flush();
  for (const call of h.detailCalls) assert.equal(new URL(call.url, "http://local").searchParams.has("app"), false);
});

test("AC12 info_counts_scope_to_app", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  const notice = () => descendants(h.get("architecture-notice-content")).filter(item => item.tagName === "p").map(item => item.textContent);
  assert.ok(notice().includes("3 of 16 production rule instances unknown."));
  assert.ok(notice().includes("4 unassigned native file modules remain unknown."));
  assert.ok(notice().includes("4 unassigned identities (native files and external packages) in the rule-check catalog."));
  await chooseApp(h, "daemon · rust");
  assert.ok(notice().includes("1 of 6 production rule instances unknown in daemon."), "the app's summed counts");
  assert.ok(notice().includes("1 unassigned native file modules remain unknown in daemon."), "the app's unassigned modules");
  assert.ok(notice().includes("4 unassigned identities (native files and external packages) in the rule-check catalog (whole checkout)."));
  // #913: one app's coverage and site counts are its own layers' (daemon: Storage and the Shared layers it sees).
  assert.match(h.get("architecture-coverage").textContent, /^2 of 2 reference sites from daemon's layers mapped/, "coverage counts the app's layers");
  assert.ok(notice().includes("2 mapped reference sites · 0 bound by semantic evidence · 0 unresolved from daemon's layers. Missing sites do not prove absence."));
  await chooseApp(h, "All apps");
  assert.match(h.get("architecture-coverage").textContent, /^9 of 9 reference sites mapped/, "All apps counts the whole snapshot");
  assert.ok(notice().includes("9 mapped reference sites · 0 bound by semantic evidence · 0 unresolved. Missing sites do not prove absence."));
});

test("AC13 an app no ordered layer names shows the setup help and its unassigned files", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  const drawn = h.renders.length;
  await chooseApp(h, "scripts · javascript");
  assert.equal(h.renders.length, drawn, "nothing is drawn for an app without layers");
  assert.equal(h.get("architecture-state").dataset.state, "empty");
  assert.match(h.get("architecture-state").textContent, /scripts has no layers yet\. Its files are listed as unassigned below\..*trellis_propose_rules.*app = "scripts"/);
  const files = descendants(h.get("architecture-diagram")).filter(item => item.tagName === "button").map(item => item.textContent);
  assert.deepEqual(files, ["tools/build.js", "scripts/a.sh"]);
  await descendants(h.get("architecture-diagram")).find(item => item.textContent === "scripts/a.sh").fire("click");
  assert.equal(h.get("architecture-inspector-title").textContent, "scripts/a.sh");
  await chooseApp(h, "web · javascript");
  assert.equal(h.get("architecture-state").dataset.state, "ready"); assert.equal(h.renders.length, drawn + 1);
});

test("AC14 reopen redraws the held snapshot without a read; a changed basis reads again", async () => {
  const h = harness(), saved = {rootKey:"checkout-one",session:1,pin,rulesEpoch:0}; h.setContext(saved);
  h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  const first = h.renders[0]; await chooseApp(h, "web · javascript");
  h.controller.suspend();
  assert.equal(h.get("architecture-diagram").children.length, 0); assert.equal(first.options.isCurrent(), false, "a drawing from before the suspend is stale");
  first.options.onSelectModule(first.view.modules[0]); assert.equal(h.get("architecture-inspector").hidden, true);
  await h.controller.reopen();
  assert.equal(h.calls.length, 1, "nothing changed: no read"); assert.equal(h.renders.length, 4);
  assert.equal(h.renders.at(-1).options.title, "web · ordered layers", "the scope survives the held snapshot");
  assert.equal(h.get("architecture-state").dataset.state, "ready");
  assert.equal(h.renders.at(-1).options.isCurrent(), true);
  h.controller.suspend(); h.setContext({...saved, pin:{...pin, indexRevision:2}});
  h.setResponse(async () => ({payload:{...appsFixture(), indexRevision:2}})); await h.controller.reopen();
  assert.equal(h.calls.length, 2, "a moved pin reads again");
  h.controller.suspend(); h.setContext({...saved, pin:{...pin, indexRevision:2}, rulesEpoch:1});
  await h.controller.reopen(); assert.equal(h.calls.length, 3, "a rules epoch change reads again");
  h.controller.suspend(); await h.controller.reopen(); assert.equal(h.calls.length, 3);
  h.controller.suspend(); h.setContext({rootKey:"checkout-two",session:1,pin:{...pin, indexRevision:2},rulesEpoch:1});
  await h.controller.reopen(); assert.equal(h.calls.length, 4, "another checkout reads again");
  assert.deepEqual(pressedApps(h), ["All apps"], "the scope resets with the checkout");
});

test("a suspend while a read is in flight discards the late answer, and a reopen reads", async () => {
  const h = harness(), pending = deferred(); h.setResponse(() => pending.promise);
  const reading = h.controller.refresh(); h.controller.suspend();
  pending.resolve({payload:appsFixture()}); await reading;
  assert.equal(h.renders.length, 0, "the late answer is stale");
  h.setResponse(async () => ({payload:appsFixture()})); await h.controller.reopen();
  assert.equal(h.calls.length, 2); assert.equal(h.renders.length, 2, "one drawing per app column");
});

test("a late scope render never paints over a newer choice", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  const gate = deferred(), draw = h.renders.length; let release = true;
  h.setRenderer(async (_container, view, options) => { h.renders.push({view, options}); if (release) { release = false; await gate.promise; } return {status:"ready"}; });
  const slow = h.get("architecture-apps").children[1].fire("click"); await flush();
  await h.get("architecture-apps").children[2].fire("click"); await flush();
  gate.resolve(); await slow; await flush();
  assert.equal(h.renders.length, draw + 2); assert.equal(h.renders[draw].options.isCurrent(), false);
  assert.deepEqual(pressedApps(h), ["daemon · rust"]); assert.equal(h.get("architecture-state").dataset.state, "ready");
});

test("a response without apps and interfaces arrays shows nothing", async () => {
  for (const key of ["apps", "interfaces"]) {
    const h = harness(), dto = fixture(); delete dto[key]; h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
    assert.equal(h.renders.length, 0); assert.equal(h.get("architecture-state").dataset.state, "error");
  }
});

test("a scope never outlives its switcher: fewer than two apps, no_layers and restore are checkout-wide", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const single = appsFixture(); single.apps = single.apps.slice(0, 1); single.indexRevision = 2;
  h.setContext({rootKey:"checkout-one", session:1, pin:{...pin, indexRevision:2}}); h.setResponse(async () => ({payload:single}));
  await h.controller.refresh();
  assert.equal(h.get("architecture-apps").hidden, true);
  assert.equal(h.renders.at(-1).options.title, undefined, "the single stack keeps its own title");
  assert.equal(h.renders.at(-1).view.layers.length, 4);
  assert.deepEqual(descendants(h.get("architecture-inspector-content")).filter(item => item.className === "architecture-chip").map(item => item.textContent),
    ["4 deviations", "4 unassigned files", "0 exceptions"]);
  h.setContext({rootKey:"checkout-one", session:1, pin}); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.deepEqual(pressedApps(h), ["All apps"], "the old scope does not return when the apps do");
  await chooseApp(h, "web · javascript");
  const empty = {...appsFixture(), state:"no_layers", layers:[], modules:[], edges:[], references:null, rules:null, apps:[], interfaces:[]};
  h.setResponse(async () => ({payload:empty})); await h.controller.refresh();
  h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.deepEqual(pressedApps(h), ["All apps"]);
  await chooseApp(h, "web · javascript");
  const saved = {inspection:{kind:"unknown", record:null}, pressed:null, rulesHash:"rules-one", aggregate:"max", role:"production", scope:"web", reviewMode:"rules", reviewScope:null, reviewOpen:false,
    reviewRole:"all", reviewState:"deviates", deviations:null};
  h.setResponse(async () => ({payload:{...single, indexRevision:1}})); await h.controller.restore(saved, () => true);
  assert.equal(h.renders.at(-1).options.title, undefined, "a saved scope is dropped when the data has one app");
});

test("the Deviations tree sees the app's slice: its pair chips and its unknown count", async () => {
  const dto = appsFixture();
  const edge = (sourceLayer, destinationLayer, count) => ({sourceLayer, destinationLayer, role:"production", count, status:"deviates", excepted:false, exceptionReason:null, pairs:[]});
  dto.edges = [edge("UI", "Common", 2), edge("Storage", "Only", 5)];
  const h = harness(); h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const tree = () => text(h.get("architecture-deviations"));
  await h.get("architecture-review").fire("click"); await flush(); await flush();
  assert.match(tree(), /UI → Common/); assert.match(tree(), /Storage → Only/); assert.match(tree(), /3 unknown rule instances are not deviations\./);
  await chooseApp(h, "web · javascript");
  await h.get("architecture-review").fire("click"); await flush(); await flush();
  assert.match(tree(), /UI → Common/); assert.doesNotMatch(tree(), /Storage → Only/, "another app's pair is not a chip");
  assert.match(tree(), /2 unknown rule instances are not deviations\./, "the app's unknown count, not the checkout's");
  assert.doesNotMatch(tree(), /3 unknown rule instances/);
});

// Badges, stubs and the interface and app inspectors (#789, AC9, AC10, AC15, AC25).
function interfacesFixture(hash = "rules-one") {
  const dto = appsFixture(hash), handler = {kind:"declaration", syntaxId:"s1", stableLookupKey:"k1", path:"src/http.rs", lines:{start:10, end:20}, variant:null, layer:"Storage"};
  const site = {document:{sourceSetId:"workspace", language:"javascript", path:"web/app.js"}, range:{start:5, end:9}, lines:{start:3, end:3}, callId:null, caller:null, confidence:"exact", layer:"UI"};
  dto.interfaces = [{client:"web", server:"daemon", kind:"http",
    ends:[{clientLayer:"UI", serverLayer:"Storage", routes:3, callSites:5}, {clientLayer:null, serverLayer:"Storage", routes:1, callSites:1}],
    wrappers:{callees:["api", "request"], prefix:{client:"/api/", server:"/api/checkouts/{root}/"}},
    counts:{matchedRoutes:4, callSites:6, serverOnly:2, clientOnly:1, confidence:{exact:4, template:1, wrapperInferred:1, unresolved:0}}}];
  dto.interfaceRows = [
    {client:"web", server:"daemon", list:"matched", entry:{method:"GET", pathTemplate:"/api/<b>x</b>", confidence:"template", handler, callSites:[site]}},
    {client:"web", server:"daemon", list:"serverOnly", entry:{method:"POST", pathTemplate:"/api/only", handler}},
    {client:"web", server:"daemon", list:"clientOnly", entry:{method:null, pathTemplate:null, confidence:"unresolved", callSite:site}}];
  return dto;
}
const statsOf = (h, name, render = h.renders.at(-1)) => render.options.layerStats(render.view.layers.find(layer => layer.name === name));
const plainStats = stats => JSON.parse(JSON.stringify(stats));
const inspectorParagraphs = h => descendants(h.get("architecture-inspector-content")).filter(item => item.tagName === "p").map(item => item.textContent);
const treeChips = h => h.get("architecture-deviations-edges").children;

test("AC15 stubs come from ends: a client end names the server, a server end the client, in every column and in a one-app stack", async () => {
  const h = harness(); h.setResponse(async () => ({payload:interfacesFixture()})); await h.controller.refresh();
  const column = name => h.renders.find(render => render.options.title === `${name} · ordered layers`);
  assert.equal(plainStats(statsOf(h, "UI", column("web"))).find(stat => stat.key === "interface").text, "→ daemon · 3 routes · 5 call sites", "each All apps column carries its app's stubs");
  assert.equal(plainStats(statsOf(h, "Storage", column("daemon"))).find(stat => stat.key === "interface").text, "← web · ≥3 routes");
  await chooseApp(h, "web · javascript");
  const [stub] = plainStats(statsOf(h, "UI"));
  assert.equal(stub.text, "→ daemon · 3 routes · 5 call sites", "the end with no layer has no band, so it adds nothing");
  assert.equal(stub.label, "HTTP interface to daemon: 3 routes, 5 call sites");
  assert.equal(stub.tag, "Selected"); assert.deepEqual(stub.action.interface, {client:"web", server:"daemon"});
  assert.equal(stub.action.side, "client"); assert.equal(typeof stub.action.id, "string", "an interface action always carries `interface`");
  await chooseApp(h, "daemon · rust");
  const [server] = plainStats(statsOf(h, "Storage"));
  assert.equal(server.text, "← web · ≥3 routes", "two ends on one server band share routes, so the count is a lower bound");
  assert.equal(server.label, "HTTP interface from web: ≥3 routes");
  assert.deepEqual(plainStats(statsOf(h, "Common")), [], "a band with no end has no stub");
});

test("AC15 selecting a stub opens the interface inspector from the ends and the detail lists", async () => {
  const h = harness(); h.setResponse(async () => ({payload:interfacesFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const {options} = h.renders.at(-1), [stub] = statsOf(h, "UI");
  const calls = h.calls.length;
  options.onSelectInterface(stub.action); await flush();
  assert.equal(h.calls.length, calls, "selecting never re-reads the summary");
  assert.equal(h.get("architecture-inspector-title").textContent, "web → daemon");
  const paragraphs = inspectorParagraphs(h);
  assert.ok(paragraphs.includes("HTTP · method and path match · structural evidence, not proof"));
  assert.ok(paragraphs.includes("Client end: web · UI, no layer")); assert.ok(paragraphs.includes("Server end: daemon · Storage"));
  assert.ok(paragraphs.includes("Wrappers: api, request · Client prefix: /api/ → /api/checkouts/{root}/"));
  const grid = descendants(h.get("architecture-inspector-content")).find(item => item.className === "metric-inspector-values");
  assert.deepEqual(grid.children.map(item => item.textContent), ["Matched routes", "4", "Client call sites", "6", "◆ Server-only routes", "2", "◆ Client-only calls", "1",
    "exact", "4", "template", "1", "wrapper-inferred", "1", "unresolved", "0"]);
  assert.equal(grid.children[5].dataset.tone, "warning");
  // #950 (owner ruling 2026-11-12): the matched routes load up front, with no button, under their heading and first.
  const lists = h.detailCalls.map(call => Object.fromEntries(new URL(call.url, "http://local").searchParams)).filter(query => query.kind === "interfaces");
  assert.deepEqual(lists.map(query => [query.client, query.server, query.list]), [["web", "daemon", "matched"], ["web", "daemon", "serverOnly"], ["web", "daemon", "clientOnly"]],
    "one matched request, without a click, then the one-sided lists");
  assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.tagName === "button" && item.textContent === "Open endpoints"), false, "no Open endpoints button");
  assert.ok(paragraphs.includes("POST /api/only")); assert.ok(paragraphs.includes("Handler src/http.rs:10"));
  assert.ok(paragraphs.includes("unresolved method (unresolved path)"));
  assert.ok(paragraphs.includes("GET /api/<b>x</b> · template · 1 call site"), "route text is literal, never markup");
  const heading = paragraphs.indexOf("Matched routes (4)"), row = paragraphs.indexOf("GET /api/<b>x</b> · template · 1 call site");
  assert.ok(heading >= 0, "the heading counts the interface's matched routes");
  assert.equal(descendants(h.get("architecture-inspector-content")).find(item => item.tagName === "p" && item.textContent === "Matched routes (4)").className, "detail", "styled as the ◆ headings");
  assert.ok(heading < row && row < paragraphs.indexOf("◆ Server-only routes: no call matched them") && paragraphs.indexOf("◆ Server-only routes: no call matched them") < paragraphs.indexOf("POST /api/only")
    && paragraphs.indexOf("POST /api/only") < paragraphs.indexOf("◆ Client-only calls: no route matched them. This does not prove absence."), "matched, then server-only, then client-only");
  await h.button("Read call-site source").fire("click");
  assert.deepEqual(plainStats(h.reads.at(-1).site), {path:"web/app.js", range:{startLine:3, endLine:3, startByte:5, endByte:9}});
  const sources = descendants(h.get("architecture-inspector-content")).filter(item => item.tagName === "button" && item.textContent === "Read handler source");
  await sources.at(-1).fire("click");
  assert.deepEqual(plainStats(h.reads.at(-1).site), {path:"src/http.rs", range:{startLine:10, endLine:20}});
});

test("an interface with no matched routes says so, and a missing interface falls back to the overview", async () => {
  const dto = interfacesFixture(); dto.interfaceRows = [];
  const h = harness(); h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  h.renders.at(-1).options.onSelectInterface(statsOf(h, "UI")[0].action); await flush();
  const text = inspectorParagraphs(h);
  assert.ok(text.includes("No matched routes at this pin.")); assert.ok(text.includes("No server-only routes.")); assert.ok(text.includes("No client-only calls."));
  const saved = {inspection:{kind:"interface", record:{client:"web", server:"nobody"}}, pressed:null, rulesHash:"rules-one", aggregate:"max", role:"production", scope:"web", reviewMode:"rules", reviewScope:null,
    reviewOpen:false, reviewRole:"all", reviewState:"deviates", deviations:null};
  await h.controller.restore(saved, () => true);
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review");
});

test("AC15 the app inspector names the files, layers and interfaces of an app, and helps one with no layers", async () => {
  const h = harness(); h.setResponse(async () => ({payload:interfacesFixture()})); await h.controller.refresh();
  const saved = name => ({inspection:{kind:"app", record:{name}}, pressed:null, rulesHash:"rules-one", aggregate:"max", role:"production", scope:null, reviewMode:"rules", reviewScope:null,
    reviewOpen:false, reviewRole:"all", reviewState:"deviates", deviations:null});
  await h.controller.restore(saved("web"), () => true);
  assert.equal(h.get("architecture-inspector-title").textContent, "web");
  const paragraphs = inspectorParagraphs(h);
  assert.ok(paragraphs.includes("javascript · web")); assert.ok(paragraphs.includes("Detected from web/package.json (npm)"));
  const grid = descendants(h.get("architecture-inspector-content")).find(item => item.className === "metric-inspector-values");
  assert.deepEqual(grid.children.map(item => item.textContent), ["Files", "2", "Layers", "1 + 1 shared", "Calls to daemon", "6",
    "Deviations", "↑ 3 deviations", "Unassigned", "◇ 1 unassigned"]);
  assert.deepEqual(grid.children.filter(item => item.tagName === "dd").map(item => item.dataset.tone ?? null), [null, null, null, "error", "warning"], "the word and the tone say it");
  await h.button("HTTP: web → daemon").fire("click"); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "web → daemon");
  await h.controller.restore(saved("scripts"), () => true);
  assert.ok(inspectorParagraphs(h).some(line => /^scripts has no layers yet\..*trellis_propose_rules.*app = "scripts"/.test(line)));
  assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.textContent.startsWith("HTTP:")), false);
});

test("AC9 an upward deviation chip per destination, in every stack, each an action that opens its edge", async () => {
  const h = harness(), dto = fixture();
  dto.layers.push({name:"Core",order:0,shared:false});
  dto.edges = [edge("Storage","UI",5,"deviates"), edge("Storage","Core",2,"deviates"), edge("Storage","Core",9,"deviates",{excepted:true,exceptionReason:"ok"}), edge("UI","Storage",4)];
  dto.references.coverage = [{layer:"Storage",role:"production",sites:7,mappedSites:7,unresolvedSites:0}];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const ups = plainStats(statsOf(h, "Storage")).filter(stat => stat.key === "up");
  assert.deepEqual(ups.map(stat => stat.text), ["↑5 references · UI", "↑2 references · Core"]);
  assert.deepEqual(ups.map(stat => stat.action), [{sourceLayer:"Storage", destinationLayer:"UI"}, {sourceLayer:"Storage", destinationLayer:"Core"}]);
  assert.equal(ups[0].label, "5 upward production references from Storage to UI · deviation · open in Deviations");
  assert.equal(ups[0].tone, "error"); assert.equal(new Set(ups.map(stat => stat.id)).size, 2, "each badge has its own identity");
  assert.deepEqual(plainStats(statsOf(h, "UI")).map(stat => stat.text), ["↓≥4"], "the downward total stays display-only (UI has unresolved sites)");
  h.renders.at(-1).options.onOpenDeviation(ups[1].action); await flush(); await flush();
  assert.equal(h.get("architecture-deviations").hidden, false);
  assert.deepEqual(treeChips(h).filter(chip => chip.attrs["aria-pressed"] === "true").map(chip => chip.dataset.key), ["Storage→Core"], "the badge's chip is pressed");
  assert.equal(h.get("architecture-deviations-calls").checked, false);
});

test("AC10 a badge opens the tree on its edge even after another edge or Calls only was left set", async () => {
  const h = harness(), dto = fixture();
  dto.edges = [edge("Storage","UI",5,"deviates")];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const badge = statsOf(h, "Storage")[0].action;
  h.renders.at(-1).options.onOpenDeviation(badge); await flush(); await flush();
  await h.get("architecture-deviations-calls").fire("change");
  h.renders.at(-1).options.onOpenDeviation(badge); await flush(); await flush();
  assert.deepEqual(treeChips(h).filter(chip => chip.attrs["aria-pressed"] === "true").map(chip => chip.dataset.key), ["Storage→UI"]);
  assert.equal(h.get("architecture-deviations-calls").checked, false, "Calls only is off");
  h.renders.at(-1).options.onOpenDeviation({sourceLayer:"Nowhere", destinationLayer:"UI"}); await flush();
  assert.deepEqual(treeChips(h).filter(chip => chip.attrs["aria-pressed"] === "true").map(chip => chip.dataset.key), ["Storage→UI"], "an action naming no drawn layer does nothing");
});

test("a badge or stub of a stale drawing is inert: a refresh in flight, a changed scope and a suspended tab", async () => {
  const h = harness(), dto = interfacesFixture(); dto.edges = [edge("Storage","UI",5,"deviates")];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const old = h.renders.at(-1), stub = statsOf(h, "UI", old)[0].action;
  const pending = deferred(); h.setResponse(() => pending.promise);
  const reading = h.controller.refresh();
  old.options.onSelectInterface(stub); old.options.onOpenDeviation({sourceLayer:"Storage", destinationLayer:"UI"}); await flush();
  assert.equal(h.get("architecture-inspector").hidden, true, "a stub click during a pending read selects nothing");
  assert.equal(h.get("architecture-deviations").children.length, 0, "and opens no tree");
  pending.resolve({payload:dto}); await reading; await flush();
  old.options.onSelectInterface(stub); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review", "the finished read does not revive the old drawing");
  const drawn = h.renders.at(-1);
  h.controller.suspend(); drawn.options.onSelectInterface(stub); drawn.options.onOpenDeviation({sourceLayer:"Storage", destinationLayer:"UI"}); await flush();
  assert.equal(h.get("architecture-inspector").hidden, true);
});

test("an inspector open while the scope or the revision changes never fills with late detail rows", async () => {
  const h = harness(), saved = {rootKey:"checkout-one", session:1, pin, rulesEpoch:0}; h.setContext(saved);
  h.setResponse(async () => ({payload:interfacesFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const gate = deferred(); h.setDetailGate(gate.promise);
  h.renders.at(-1).options.onSelectInterface(statsOf(h, "UI")[0].action); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "web → daemon");
  await chooseApp(h, "daemon · rust");
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review", "the scope change clears the selection");
  gate.resolve(); h.setDetailGate(null); await flush(); await flush();
  assert.equal(inspectorParagraphs(h).some(line => line.includes("POST /api/only")), false, "late rows from the old selection are dropped");

  await chooseApp(h, "web · javascript");
  const second = deferred(); h.setDetailGate(second.promise);
  h.renders.at(-1).options.onSelectInterface(statsOf(h, "UI")[0].action); await flush();
  h.setContext({...saved, pin:{...pin, indexRevision:2}}); h.setResponse(async () => ({payload:{...interfacesFixture(), indexRevision:2}}));
  await h.controller.refresh();
  second.resolve(); h.setDetailGate(null); await flush(); await flush();
  assert.equal(inspectorParagraphs(h).some(line => line.includes("POST /api/only")), false, "a new revision drops the old selection's rows");
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review");
});

test("a late Deviations read for a badge never paints after the scope changed", async () => {
  const h = harness(), dto = interfacesFixture(); dto.edges = [edge("Storage","Common",5,"deviates")];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const gate = deferred(); h.setDetailGate(gate.promise);
  h.renders.at(-1).options.onOpenDeviation({sourceLayer:"Storage", destinationLayer:"Common"}); await flush();
  await chooseApp(h, "web · javascript");
  gate.resolve(); h.setDetailGate(null); await flush(); await flush(); await flush();
  // In the Deviations tab (#965) the scope change reads the new app's tree, on every edge; the old read paints nothing.
  const reads = h.detailCalls.map(call => new URL(call.url, "http://local").searchParams).filter(query => query.get("kind") === "instances");
  assert.deepEqual(reads.map(query => query.get("app")), [null, "web"], "the old read, then the new app's");
  assert.deepEqual(treeChips(h).filter(chip => chip.attrs["aria-pressed"] === "true").map(chip => chip.dataset.key), [""], "every edge of the new app");
});

test("a scope needs a ready snapshot: apps sent with no_layers never keep a scope alive", async () => {
  const h = harness(); h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const waiting = {...appsFixture(), state:"no_layers", layers:[], modules:[], edges:[], references:null, rules:null};
  h.setResponse(async () => ({payload:waiting})); await h.controller.refresh();
  h.setResponse(async () => ({payload:appsFixture()})); await h.controller.refresh();
  assert.deepEqual(pressedApps(h), ["All apps"], "the old scope did not survive a snapshot that could not show it");
});

// A diagram that answers the selectors the controller uses, so drawn aria-pressed can be observed.
function drawnDiagram(h, names) {
  const nodes = names.map(id => ({attrs:{"aria-pressed":"false", "data-trellis-action-id":id},
    getAttribute(key) { return this.attrs[key] ?? null; }, hasAttribute(key) { return key in this.attrs; }, setAttribute(key, value) { this.attrs[key] = String(value); }, focus() {}}));
  h.get("architecture-diagram").querySelectorAll = selector => {
    const [, key, value] = selector.match(/^\[([\w-]+)(?:="([^"]*)")?\]$/);
    return nodes.filter(node => key in node.attrs && (value === undefined || node.attrs[key] === value));
  };
  return nodes;
}

test("AC25 a selected stub marks its end band with a word, and leaving the selection clears the stub and the word", async () => {
  const h = harness(); h.setResponse(async () => ({payload:interfacesFixture()})); await h.controller.refresh();
  await chooseApp(h, "web · javascript");
  const [stub] = statsOf(h, "UI"), nodes = drawnDiagram(h, [stub.action.id]);
  const layer = () => h.renders.at(-1).view.layers.find(item => item.name === "UI"), label = () => h.renders.at(-1).options.layerLabel(layer());
  assert.doesNotMatch(label(), /end/);
  const drawn = h.renders.length;
  h.renders.at(-1).options.onSelectInterface(stub.action); await flush();
  assert.equal(nodes[0].attrs["aria-pressed"], "true"); assert.equal(h.renders.length, drawn + 1, "the drawing is swapped in place");
  assert.match(label(), /^1 · UI · 1 file · max 3 · client end$/);
  h.get("architecture-review").fire("click"); await flush();
  await h.get("architecture-deviations-diagram").fire("click"); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review");
  assert.equal(nodes[0].attrs["aria-pressed"], "false", "returning from the tree leaves no stub marked Selected");
  assert.doesNotMatch(label(), /end/);
  assert.equal(h.renders.length, drawn + 2, "the word left with the selection");
  await chooseApp(h, "daemon · rust");
  const server = statsOf(h, "Storage")[0];
  drawnDiagram(h, [server.action.id]);
  h.renders.at(-1).options.onSelectInterface(server.action); await flush();
  assert.match(h.renders.at(-1).options.layerLabel(h.renders.at(-1).view.layers.find(item => item.name === "Storage")), /server end$/);
});

// ---- #917: an edge's pairs and sampled sites are read on demand from the edge kind. ----
test("#917 the edge inspector pages its pairs from the edge kind, with sampled sites, go-to-site and boundary callers", async () => {
  const h = harness(), dto = fixture();
  const caller = {syntaxId:"syn-run", stableLookupKey:"src/a.rs::run", name:"run", document:{sourceSetId:"workspace",language:"rust",path:"src/a.rs"}};
  const site = (n, extra = {}) => ({role:"production",relationKind:"call",spelling:`crate::b::f${n}`,lines:{start:n + 1,end:n + 1},
    range:{start:n * 10,end:n * 10 + 5},ownerSyntaxId:"owner",callId:`call-${n}`,caller,...extra});
  const a = dto.modules[0].identity, b = dto.modules[1].identity;
  // 501 pairs: two pages at the edge scope's 500-pair limit, with one caller on both pages.
  const pairs = Array.from({length:501}, (_, n) => ({source:a,target:{...b, path:`src/b${n}.rs`},count:2,
    sites:n === 500 ? [site(n), site(n + 1, {callId:null, caller:null, callerReason:"No measured caller here."})] : [site(n)],
    omittedSites:n === 500 ? 0 : 1,evidenceTier:"syntax",semanticSites:0}));
  Object.assign(dto.edges[0], {count:1002, pairs});
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const {view, options} = h.renders.at(-1);
  assert.equal(h.detailCalls.length, 0, "the summary load reads no pairs");
  assert.equal(view.edges.some(edge => Object.hasOwn(edge, "pairs")), false, "and the summary edges carry none");
  options.onSelectEdge(view.edges[0]); await flush(); await flush();
  assert.equal(h.get("architecture-inspector-title").textContent, "UI → Storage");
  assert.equal(h.detailCalls.length, 1, "selecting the edge reads its first page");
  const scope = new URL(h.detailCalls[0].url, "http://local").searchParams;
  deq([...scope.keys()].sort(), ["indexGeneration","indexRevision","key","kind","limit","offset","rulesHash"], "the edge is named by its key alone");
  deq(["kind","key","limit","offset"].map(key => scope.get(key)), ["edge", view.edges[0].key, "500", "0"]);
  const content = () => h.get("architecture-inspector-content");
  const groups = () => descendants(content()).filter(item => item.className === "architecture-caller");
  assert.equal(groups().length, 1);
  assert.match(text(groups()[0]), /run · src\/a\.rs · 500 sampled boundary sites/);
  assert.match(text(content()), /src\/a\.rs → src\/b0\.rs · 2 reference sites/);
  assert.match(text(content()), /1 sampled sites · 1 omitted sites/, "the omitted-sites note");
  await h.button("Show more (1 more of 501)").fire("click"); await flush();
  assert.equal(new URL(h.detailCalls.at(-1).url, "http://local").searchParams.get("offset"), "500");
  assert.equal(groups().length, 1, "boundary callers group every loaded pair, across pages");
  assert.match(text(groups()[0]), /run · src\/a\.rs · 501 sampled boundary sites/);
  assert.match(text(content()), /crate::b::f501 · No measured caller here\./, "a site without a measured caller is listed apart");
  assert.match(text(content()), /src\/a\.rs → src\/b500\.rs · 2 reference sites.*2 sampled sites · 0 omitted sites/s);
  const open = descendants(groups()[0]).find(item => item.tagName === "button" && item.textContent === "Open sequence");
  await open.fire("click");
  assert.equal(h.sequences.length, 1); assert.equal(h.sequences[0][0], caller); assert.equal(h.sequences[0][1].length, 501);
  const go = descendants(content()).find(item => item.tagName === "button" && item.textContent === "Read indexed reference source");
  await go.fire("click");
  assert.equal(h.reads.length, 1, "go-to-site reads the sampled site's source");
  assert.equal(h.reads[0].site.path, "src/a.rs"); assert.equal(h.reads[0].site.range.startLine, 1);
  assert.equal(h.reads[0].revision.indexGeneration, pin.indexGeneration);
});

test("#917 an excepted edge with a long reason is read by its key; the reason never travels", async () => {
  for (const reason of ["r".repeat(4097), "境".repeat(1000)]) {
    const h = harness(), dto = fixture();
    Object.assign(dto.edges[0], {excepted:true, exceptionReason:reason});
    h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
    const {view, options} = h.renders.at(-1);
    options.onSelectEdge(view.edges[0]); await flush(); await flush();
    assert.equal(h.detailCalls.length, 1);
    assert.ok(h.detailCalls[0].url.length < 512, "a bounded request");
    assert.equal(h.detailCalls[0].url.includes("rrrr") || h.detailCalls[0].url.includes(encodeURIComponent("境")), false);
    assert.match(text(h.get("architecture-inspector-content")), /src\/a\.rs → src\/b\.rs · 7 reference sites/);
  }
});

test("#917 an edge the daemon no longer knows shows its typed error and a reload, not a partial list", async () => {
  const h = harness(), dto = fixture();
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const {view, options} = h.renders.at(-1);
  h.setDetailError(Object.assign(new Error("No such Architecture edge at this pin and rules file"), {status:404, code:"not_found"}));
  options.onSelectEdge(view.edges[0]); await flush(); await flush();
  assert.match(text(h.get("architecture-inspector-content")), /No such Architecture edge/);
  assert.ok(h.button("Reload Architecture"));
  assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.className === "architecture-caller"), false);
});

// ---- #845: edges and arrows open the Deviations tree; the old per-edge review is gone. ----
const pressedChips = h => treeChips(h).filter(chip => chip.attrs["aria-pressed"] === "true").map(chip => chip.dataset.key);
function edgeRoutingFixture() {
  const dto = fixture();
  dto.layers.push({name:"Peer",order:2,shared:false});
  dto.edges = [edge("Storage","UI",5,"deviates"), edge("Storage","Peer",3,"deviates"), edge("Storage","UI",9,"deviates",{excepted:true,exceptionReason:"ok"}),
    edge("Storage","UI",2,"deviates",{role:"test"}), edge("UI","Storage",4)];
  return dto;
}

test("#845 selecting a deviating arrow opens the tree on its edge; other arrows keep the inspector without a rule list", async () => {
  const h = harness(), dto = edgeRoutingFixture();
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const {options} = h.renders.at(-1);
  for (const [index, key] of [[0, "Storage→UI"], [1, "Storage→Peer"]]) {
    options.onSelectEdge(dto.edges[index]); await flush(); await flush();
    assert.equal(h.get("architecture-deviations").hidden, false, `the ${key} arrow opens the tree`);
    assert.deepEqual(pressedChips(h), [key], "with that edge's chip pressed");
    assert.equal(h.get("architecture-deviations-calls").checked, false);
    assert.equal(h.get("architecture-review-panel").hidden, true, "no review list opens");
    assert.equal(h.detailCalls.some(call => new URL(call.url, "http://local").searchParams.has("sourceLayer") && new URL(call.url, "http://local").searchParams.get("kind") !== "edge"), false, "no per-edge instance list is read");
  }
  const drawn = h.renders.length;
  await h.get("architecture-deviations-diagram").fire("click"); await flush();
  assert.equal(h.renders.length, drawn + 1, "Show on diagram draws Architecture again (#965)");
  assert.equal(h.get("architecture-inspector-title").textContent, "Architecture review", "and returns to the drawing's resting inspector");
  for (const index of [2, 3, 4]) {
    const reads = h.detailCalls.filter(call => new URL(call.url, "http://local").searchParams.get("kind") === "instances").length;
    h.renders.at(-1).options.onSelectEdge(dto.edges[index]); await flush();
    assert.equal(h.get("architecture-inspector-title").textContent, `${dto.edges[index].sourceLayer} → ${dto.edges[index].destinationLayer}`, "the edge inspector shows the arrow");
    assert.equal(h.get("architecture-review-panel").hidden, true);
    assert.equal(h.detailCalls.filter(call => new URL(call.url, "http://local").searchParams.get("kind") === "instances").length, reads, "the edge inspector lists no rule instances");
    assert.equal(descendants(h.get("architecture-inspector-content")).some(item => item.tagName === "input"), false, "no checkboxes");
  }
});

test("#845 every ↑ badge of a band opens the tree with its own edge chip pressed", async () => {
  const h = harness(), dto = fixture();
  dto.layers.push({name:"Core",order:0,shared:false});
  dto.edges = [edge("Storage","UI",5,"deviates"), edge("Storage","Core",2,"deviates"), edge("UI","Core",1,"deviates")];
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const badges = ["Storage", "UI"].flatMap(name => plainStats(statsOf(h, name)).filter(stat => stat.key === "up"));
  assert.deepEqual(badges.map(stat => `${stat.action.sourceLayer}→${stat.action.destinationLayer}`), ["Storage→UI", "Storage→Core", "UI→Core"]);
  for (const badge of badges) {
    h.renders.at(-1).options.onOpenDeviation(badge.action); await flush(); await flush();
    assert.deepEqual(pressedChips(h), [`${badge.action.sourceLayer}→${badge.action.destinationLayer}`]);
  }
});

test("#845 an arrow chosen while the tree's read is pending gets its own chip once the read lands", async () => {
  const h = harness(), dto = edgeRoutingFixture();
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const gate = deferred(); h.setDetailGate(gate.promise);
  const {options} = h.renders.at(-1);
  options.onSelectEdge(dto.edges[0]); await flush();
  options.onSelectEdge(dto.edges[1]); await flush();
  gate.resolve(); h.setDetailGate(null); await flush(); await flush(); await flush();
  assert.deepEqual(pressedChips(h), ["Storage→Peer"], "the later arrow wins");
  assert.equal(h.detailCalls.length, 1, "one read serves both");
});

test("#845 an arrow's tree read that lands after a revision change never paints", async () => {
  const h = harness(), dto = edgeRoutingFixture(), saved = {rootKey:"checkout-one", session:1, pin, rulesEpoch:0}; h.setContext(saved);
  h.setResponse(async () => ({payload:dto})); await h.controller.refresh();
  const gate = deferred(); h.setDetailGate(gate.promise);
  h.renders.at(-1).options.onSelectEdge(dto.edges[0]); await flush();
  const next = {...pin, indexRevision:2};
  h.setContext({...saved, pin:next}); h.setResponse(async () => ({payload:{...edgeRoutingFixture(), indexRevision:2}}));
  await h.controller.refresh();
  gate.resolve(); h.setDetailGate(null); await flush(); await flush(); await flush();
  // The Deviations tab reads its tree again at the new revision, on the same chip (#965); the late pages paint nothing.
  const reads = h.detailCalls.map(call => new URL(call.url, "http://local").searchParams).filter(query => query.get("kind") === "instances");
  assert.deepEqual(reads.map(query => query.get("indexRevision")), ["1", "2"]);
  assert.deepEqual(pressedChips(h), ["Storage→UI"], "the new revision's tree keeps the chip");
  assert.equal(h.renders.length, 1, "the tab draws no diagram");
});

test("#965 the tree's Show on diagram asks for Architecture with the tree's edge", async () => {
  const h = deviationsHarness(), asked = [];
  h.deps.showDiagram = chip => asked.push(chip);
  const fresh = h.sandbox.window.TrellisDeviations.create(h.deps);
  await fresh.show("Storage→UI");
  const button = h.get("architecture-deviations-diagram");
  assert.equal(button.textContent, "Show on diagram");
  assert.equal(descendants(h.get("architecture-deviations")).some(item => /Review all rule instances|←/.test(item.textContent)), false);
  await button.dispatch("click");
  await fresh.show(null); await button.dispatch("click");
  deq(asked, ["Storage→UI", null]);
});

test("#845 function rows drop the file prefix and are exact unless a sampled pair feeds them", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  rows[0].instance.evidence[0].owner = {syntaxId:"o1",name:"enqueue",stableLookupKey:"src/store.rs::Store::enqueue"};
  rows[2].instance.evidence[0].owner = {syntaxId:"o9",name:"run",stableLookupKey:"src/other.rs::run"};
  const tree = model.build(rows, deviationView().layers), store = tree.files[0];
  assert.equal(store.functions.find(fn => fn.key === "o1").label, "Store::enqueue", "the file row already names src/store.rs");
  assert.equal(tree.files[1].functions[0].label, "run");
  const peer = model.filter(tree, {edge:"Storage→Peer", callsOnly:false}).files[0].functions[0];
  deq([peer.callsExact, peer.refsExact], [true, true], "a fully listed pair gives exact counts");
  const sampled = store.functions.find(fn => fn.key === "o1");
  deq([sampled.callsExact, sampled.refsExact], [false, false], "a pair with more sites than listed makes its functions lower bounds");
});

test("#845 a closure owner is named after its nearest named callable from the Files outline", async () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  const closure = {syntaxId:"c1",name:null,stableLookupKey:null};
  rows[0].instance.evidence[3].owner = closure;
  deq([...model.unnamedOwners(rows)].map(([path, ids]) => [path, [...ids]]), [["src/store.rs", ["c1"]]]);
  const outline = [{symbol:{id:"impl",name:"<implementation@1>",parent:null},implTarget:"Store"},
    {symbol:{id:"m1",name:"publish",kind:"method",parent:"impl"}}, {symbol:{id:"c0",name:"<anonymousFunction@9>",kind:"function",parent:"m1"}}, {symbol:{id:"c1",name:"<anonymousFunction@12>",kind:"function",parent:"c0"}}];
  const names = model.closureNames(rows, ["c1"], outline);
  deq(plain(names.get("c1")), {syntaxId:"m1",name:"Store::publish",stableLookupKey:null}, "a method reads Type::name from its impl block");
  const tree = model.build(rows, deviationView().layers, names);
  assert.equal(tree.files[0].functions.some(fn => fn.label === "(anonymous)"), false);
  const line = tree.files[0].functions.find(fn => fn.label === "Store::publish").lines[0];
  assert.equal(line.closure, true);
  const known = model.closureNames(rows, ["c1"], [{symbol:{id:"o1",name:"enqueue",kind:"function",parent:null}}, {symbol:{id:"c1",name:"<anonymousFunction@3>",kind:"function",parent:"o1"}}]);
  assert.equal(known.get("c1").stableLookupKey, "S::enqueue", "a callable already listed lends its stable key, so the lines join its row");
  assert.equal(model.closureNames(rows, ["c1"], [{symbol:{id:"c1",name:"<anonymousFunction@3>",kind:"function",parent:null}}]).get("c1")?.moduleLevel, true,
    "a top-level closure with no enclosing callable is module level (#860)");

  const h = deviationsHarness({rows}), pages = [];
  h.deps.outline = async (path, offset) => { pages.push([path, offset]); return offset === 0 ? {items:outline.slice(0, 2), nextOffset:2} : {items:outline.slice(2), nextOffset:4}; };
  const dev = h.sandbox.window.TrellisDeviations.create(h.deps);
  await dev.open(h.trigger); await h.expandAll();
  deq(pages, [["src/store.rs", 0], ["src/store.rs", 2]], "paging stops once every wanted owner is seen");
  assert.ok(h.byLabel("Store::publish"), "the closure's lines sit under the named method");
  assert.equal(h.treeRows().some(row => row.attrs["aria-label"].startsWith("(anonymous)")), false);
  await h.treeRows().find(row => row.dataset.level === "3" && /^Line 30,/.test(row.attrs["aria-label"])).dispatch("click");
  assert.match(text(h.inspections.at(-1).target), /in Store::publish \(in a closure\)/);

  const failing = deviationsHarness({rows});
  failing.deps.outline = async () => { throw new Error("outline unavailable"); };
  const degraded = failing.sandbox.window.TrellisDeviations.create(failing.deps);
  await degraded.open(failing.trigger); await failing.expandAll();
  assert.ok(failing.byLabel("(anonymous)"), "an unreadable outline keeps the row, unnamed");
});

// #911: a line row reads its target's qualified name, not the declaration's internal key, on one truncated line.
function implTargetRows() {
  const rows = deviationRows(), site = rows[0].instance.evidence[0];
  site.target = {syntaxId:"t911",displayKey:"src/http/worker.rs#implementation@4.enqueue_generated_semantic_import",document:docId("src/http/worker.rs"),lines:{start:88,end:120}};
  site.spelling = "enqueue_generated_semantic_import";
  return rows;
}
const workerOutline = [{symbol:{id:"impl4",name:"<implementation@4>",kind:"class",parent:null},nativeKind:"implementation",implTarget:"DaemonState"},
  {symbol:{id:"t911",name:"enqueue_generated_semantic_import",kind:"method",parent:"impl4"},nativeKind:"method"}];
const symbolOfLine = (tree, start) => tree.files[0].functions.flatMap(fn => fn.lines).find(line => line.start === start).symbol;

test("#911 a line's symbol is its target's qualified name: Type::method from the impl block, Class.method elsewhere", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = implTargetRows(), layers = deviationView().layers;
  deq([...model.implSites(rows)].map(([path, ids]) => [path, [...ids]]), [["src/http/worker.rs", ["t911"]]], "only a Rust target behind an unnamed impl needs its outline");
  assert.equal(symbolOfLine(model.build(rows, layers), 20), "enqueue_generated_semantic_import", "without the outline the unnamed impl is left out, never shown as a key");
  const impls = model.implNames(["t911"], workerOutline);
  deq(impls.get("t911"), ["DaemonState"]);
  assert.equal(symbolOfLine(model.build(rows, layers, null, impls), 20), "DaemonState::enqueue_generated_semantic_import");
  assert.equal(symbolOfLine(model.filter(model.build(rows, layers, null, impls), {edge:null, callsOnly:true}), 20), "DaemonState::enqueue_generated_semantic_import", "a filter keeps the names");
  rows[0].instance.evidence[0].target = {syntaxId:"j1",displayKey:"src/Main.java#Outer.Inner.run",document:docId("src/Main.java", "java"),lines:{start:4,end:4}};
  assert.equal(symbolOfLine(model.build(rows, layers), 20), "Outer.Inner.run");
  assert.equal(symbolOfLine(model.build(rows, layers), 30), "x", "a site with no target reads its spelling");
  rows[0].instance.evidence[0].target = {syntaxId:"a1",displayKey:"src/http/worker.rs#implementation@4",document:docId("src/http/worker.rs"),lines:{start:4,end:9}};
  assert.equal(symbolOfLine(model.build(rows, layers), 20), "enqueue_generated_semantic_import", "a target with no named segment reads the spelling, never its key (#941)");
});

test("#911 a line row shows the qualified name on one line, with the full name and both places as its tooltip", async () => {
  const h = deviationsHarness({rows:implTargetRows()}), reads = [];
  h.deps.outline = async (path, offset) => { reads.push([path, offset]); return {items:path === "src/http/worker.rs" ? workerOutline : [], nextOffset:null}; };
  const dev = h.sandbox.window.TrellisDeviations.create(h.deps);
  await dev.open(h.trigger); await h.expandAll();
  deq(reads, [["src/store.rs", 0], ["src/http/worker.rs", 0]], "one outline read per file names its closures and its targets' impl blocks");
  const row = h.treeRows().find(item => item.dataset.level === "3" && /^Line 20,/.test(item.attrs["aria-label"]));
  const symbol = descendants(row).find(item => item.className === "deviation-symbol");
  assert.equal(symbol.textContent, "DaemonState::enqueue_generated_semantic_import");
  assert.equal(symbol.attrs.title, "DaemonState::enqueue_generated_semantic_import · src/store.rs:20 → src/http/worker.rs:88");
  assert.match(row.attrs["aria-label"], /^Line 20, DaemonState::enqueue_generated_semantic_import, call, defined at src\/http\/worker\.rs:88$/);
  assert.doesNotMatch(text(h.get("architecture-deviations-tree")), /implementation@4|worker\.rs#/, "the internal key is never shown");
  const fn = descendants(h.byLabel("S::enqueue")).find(item => item.className === "deviation-label");
  assert.equal(fn.attrs.title, "S::enqueue · src/store.rs", "a function row's tooltip holds its full name and file");
  const css = fs.readFileSync(path.join(__dirname, "../web/style.css"), "utf8");
  assert.match(css, /\.deviation-name \{[^}]*flex-wrap: nowrap/, "the name cell never wraps");
  assert.match(css, /\.deviation-name > \.deviation-symbol \{[^}]*text-overflow: ellipsis; white-space: nowrap/, "a long symbol truncates with an ellipsis");
});

// #941: the inspector's Refers to field reads the line's qualified name and its definition's path:line, never the internal key.
test("#941 the inspector's Refers to shows the qualified name and path:line, never the internal key", async () => {
  const h = deviationsHarness({rows:implTargetRows()});
  h.deps.outline = async path => ({items:path === "src/http/worker.rs" ? workerOutline : [], nextOffset:null});
  const dev = h.sandbox.window.TrellisDeviations.create(h.deps);
  await dev.open(h.trigger); await h.expandAll();
  const refersTo = () => {
    const nodes = descendants(h.inspections.at(-1).target), dt = nodes.findIndex(item => item.tagName === "dt" && item.textContent === "Refers to");
    return nodes.slice(dt + 1).find(item => item.tagName === "dd").textContent;
  };
  await h.treeRows().find(row => row.dataset.level === "3" && /^Line 20,/.test(row.attrs["aria-label"])).dispatch("click");
  assert.equal(refersTo(), "DaemonState::enqueue_generated_semantic_import · src/http/worker.rs:88");
  assert.doesNotMatch(text(h.inspections.at(-1).target), /implementation@4|worker\.rs#/, "the internal key is never shown");

  const bare = deviationsHarness({rows:implTargetRows()});
  bare.deps.outline = async () => ({items:[], nextOffset:null});
  const plain = bare.sandbox.window.TrellisDeviations.create(bare.deps);
  await plain.open(bare.trigger); await bare.expandAll();
  await bare.treeRows().find(row => row.dataset.level === "3" && /^Line 20,/.test(row.attrs["aria-label"])).dispatch("click");
  assert.doesNotMatch(text(bare.inspections.at(-1).target), /implementation@4|worker\.rs#/, "without the impl's type the name is unqualified, never the key");
  assert.match(text(bare.inspections.at(-1).target), /enqueue_generated_semantic_import · src\/http\/worker\.rs:88/);
});

// ---- #860 review: closure naming takes the nearest named *callable*, and typed stale outline errors are conflicts. ----
// Items as the native daemon's `GET symbols` returned them for
//   export function outer() { const options = { cb: () => require("./top.js") }; return options; }
//   export class Box { items = wrap(() => require("./top.js")); }
//   function wrap(value) { return value; }
// (Prime's native probe, trellis-evidence/845/prime-review/outline/native/outline.json; header fields dropped).
const nativeOutline = () => [
  {symbol:{id:"sid:v1:3e25cc994fe13db1cda63bbdab8e1b18", name:"low.js", kind:"module", parent:null}, nativeKind:"module"},
  {symbol:{id:"sid:v1:802c69f799f5e06cfc0303b36108ab3b", name:"outer", kind:"function", parent:null}, nativeKind:"function"},
  {symbol:{id:"sid:v1:e1b8bc92f79beec6d937b58c339fc36f", name:"options", kind:"variable", parent:"sid:v1:802c69f799f5e06cfc0303b36108ab3b"}, nativeKind:"variable"},
  {symbol:{id:"sid:v1:8ccddd375d2f00a586d6524e09ef5b3f", name:"<anonymousFunction@48>", kind:"function", parent:"sid:v1:e1b8bc92f79beec6d937b58c339fc36f"}, nativeKind:"anonymousFunction"},
  {symbol:{id:"sid:v1:1b84dd217b5566d26dc066f698cceb5e", name:"Box", kind:"class", parent:null}, nativeKind:"type"},
  {symbol:{id:"sid:v1:878cce7893c330b76b4cdedc52cf856a", name:"items", kind:"field", parent:"sid:v1:1b84dd217b5566d26dc066f698cceb5e"}, nativeKind:"field"},
  {symbol:{id:"sid:v1:16a4aed73143eb2ef229a58e13afdf82", name:"<anonymousFunction@127>", kind:"function", parent:"sid:v1:878cce7893c330b76b4cdedc52cf856a"}, nativeKind:"anonymousFunction"},
  {symbol:{id:"sid:v1:be8215a927ccad8734f4e0f23d860d13", name:"wrap", kind:"function", parent:null}, nativeKind:"function"},
];
const OPTIONS_CLOSURE = "sid:v1:8ccddd375d2f00a586d6524e09ef5b3f", ITEMS_CLOSURE = "sid:v1:16a4aed73143eb2ef229a58e13afdf82";

test("#860 a closure is named after its nearest enclosing callable, skipping named variables, fields and types", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  rows[0].instance.evidence[3].owner = {syntaxId:OPTIONS_CLOSURE, name:null, stableLookupKey:null};
  rows[0].instance.evidence[1].owner = {syntaxId:ITEMS_CLOSURE, name:null, stableLookupKey:null};
  const names = model.closureNames(rows, [OPTIONS_CLOSURE, ITEMS_CLOSURE], nativeOutline());
  assert.equal(names.get(OPTIONS_CLOSURE)?.name, "outer", "an object-initializer callback belongs to the function around the `options` variable");
  assert.equal(names.get(ITEMS_CLOSURE)?.moduleLevel, true, "a field-initializer callback with no enclosing callable is module level, never the `items` field");
  const tree = model.build(rows, deviationView().layers, names), labels = tree.files[0].functions.map(fn => fn.label);
  assert.ok(labels.includes("outer")); assert.ok(labels.includes("(module level)"));
  for (const wrong of ["options", "items", "Box", "(anonymous)"]) assert.equal(labels.includes(wrong), false, `no ${wrong} row`);
  // A binding whose whole initializer is a function is callable by the outline's own fact (#526).
  const bound = model.closureNames(rows, ["c9"], [{symbol:{id:"h", name:"handler", kind:"variable", parent:null}, nativeKind:"variable", callableInitializer:true},
    {symbol:{id:"c9", name:"<anonymousFunction@5>", kind:"function", parent:"h"}, nativeKind:"anonymousFunction"}]);
  assert.equal(bound.get("c9")?.name, "handler");
  // Rust: a method inside an impl block, under a nested closure, keeps `Type::name`.
  const rust = model.closureNames(rows, ["c2"], [{symbol:{id:"impl", name:"<implementation@1>", kind:"class", parent:null}, implTarget:"Store"},
    {symbol:{id:"m", name:"publish", kind:"method", parent:"impl"}}, {symbol:{id:"c1", name:"<anonymousFunction@3>", kind:"function", parent:"m"}},
    {symbol:{id:"c2", name:"<anonymousFunction@9>", kind:"function", parent:"c1"}}]);
  assert.equal(rust.get("c2")?.name, "Store::publish");
  const broken = model.closureNames(rows, ["c3"], [{symbol:{id:"c3", name:"<anonymousFunction@3>", kind:"function", parent:"missing"}}]);
  assert.equal(broken.has("c3"), false, "a chain that breaks before the root stays anonymous");
});

async function staleOutlineHarness(fail) {
  const h = harness(), dto = authoringFixture();
  dto.rules.instances[0].evidence[0].owner = {syntaxId:OPTIONS_CLOSURE, name:null, stableLookupKey:null};
  h.setResponse(async url => { if (url.startsWith("/api/symbols?")) return fail(); return {payload:dto}; });
  await h.controller.refresh();
  await h.get("architecture-review").fire("click"); for (let i = 0; i < 4; i++) await flush();
  return h;
}
test("#860 a typed stale outline answer is an Architecture conflict, never a ready tree with anonymous names", async () => {
  for (const code of ["revision_conflict", "pin_expired", "root_changed"]) {
    const h = await staleOutlineHarness(() => { throw Object.assign(new Error(`stale: ${code}`), {status:409, code}); });
    assert.equal(h.calls.filter(call => call.url.startsWith("/api/symbols?")).length, 1, `${code}: the outline was read at the local pin`);
    assert.equal(h.conflicts.length, 1, `${code} reaches onConflict like the tree's own details read`);
    assert.equal(deviationTreeRows(h).length, 0, `${code}: no partial or anonymous tree`);
    assert.match(text(h.get("architecture-deviations-notices")), /The index moved to a newer revision\. Reload deviations\./);
  }
  const ordinary = await staleOutlineHarness(() => { throw Object.assign(new Error("Outline unavailable"), {status:503, code:"storage_busy"}); });
  assert.equal(ordinary.conflicts.length, 0, "an ordinary unavailable outline is not a conflict");
  assert.ok(deviationTreeRows(ordinary).length > 0, "and the tree shows, with the closure unnamed");
});
test("#860 a late outline answer after the context moved paints nothing", async () => {
  const gate = deferred(), h = harness(), dto = authoringFixture(), saved = {rootKey:"checkout-one", session:1, pin, rulesEpoch:0};
  dto.rules.instances[0].evidence[0].owner = {syntaxId:OPTIONS_CLOSURE, name:null, stableLookupKey:null};
  h.setContext(saved); h.setResponse(async url => url.startsWith("/api/symbols?") ? gate.promise : {payload:dto});
  await h.controller.refresh();
  const opening = h.get("architecture-review").fire("click"); await flush(); await flush();
  assert.equal(h.calls.filter(call => call.url.startsWith("/api/symbols?")).length, 1, "the outline read is pending");
  h.setContext({...saved, session:2});
  gate.resolve({revision:pin, items:nativeOutline(), nextOffset:null}); await opening; for (let i = 0; i < 4; i++) await flush();
  assert.equal(deviationTreeRows(h).length, 0, "the late outline found nobody to paint for");
  assert.equal(h.conflicts.length, 0);
});

test("#860 a module-level closure joins its file's module row: one (module level) row with every line", () => {
  const {model} = deviationsHarness().sandbox.window.TrellisDeviations, rows = deviationRows();
  // evidence[1] is owned by the file module itself (owner.syntaxId === target.sid); evidence[3] is a closure with no callable.
  assert.equal(rows[0].instance.evidence[1].owner.syntaxId, rows[0].instance.target.sid);
  rows[0].instance.evidence[3].owner = {syntaxId:"c1", name:null, stableLookupKey:null};
  const names = model.closureNames(rows, ["c1"], [{symbol:{id:"c1", name:"<anonymousFunction@3>", kind:"function", parent:null}, nativeKind:"anonymousFunction"}]);
  assert.equal(names.get("c1")?.moduleLevel, true);
  const store = model.build(rows, deviationView().layers, names).files[0];
  const modules = store.functions.filter(fn => fn.label === "(module level)");
  assert.equal(modules.length, 1, "one module-level row per file");
  const [row] = modules;
  deq(row.lines.map(line => [line.evidence.lines.start, line.closure]), [[10, false], [30, true]], "both lines, the closure still marked");
  deq([row.calls, row.references], [1, 2], "counts are combined");
});


test("review965 an app-and-edge route keeps the edge in navigation when it changes the shared app", async () => {
  let choice, h;
  const wanted = {app:"web", edge:"UI→Common"};
  let route = {...wanted};
  h = harness({
    appScope: {get:() => choice.get("checkout-one"), set:next => choice.set("checkout-one", next)},
    navigate: {filter:filter => { route = {...filter}; }},
  });
  choice = h.window.TrellisArchitectureApps.selection();
  choice.subscribe(() => { void h.controller.scopeChanged(); });
  const dto = appsFixture();
  dto.edges.push({sourceLayer:"UI", destinationLayer:"Common", role:"production", count:1, status:"deviates", excepted:false, exceptionReason:null, pairs:[]});
  h.setResponse(async () => ({payload:dto}));
  await h.controller.refresh();
  assert.equal(choice.get("checkout-one"), null);
  await h.controller.showDeviations(wanted);
  await flush(); await flush();
  assert.equal(h.controller.deviationsFilter().edge, wanted.edge, "the displayed tree keeps the requested edge");
  assert.deepEqual(route, wanted, "the shared-app change must not rewrite the route to every edge");
});


test("review965 an interrupted history restore cannot suppress a newer Deviations tree", async () => {
  const h = harness(), late = deferred();
  let owned = true;
  h.setResponse(() => late.promise);
  const saved = {aggregate:"max", role:"production", scope:null, rulesHash:"rules-one", inspection:{kind:"deviation", record:{}}, deviations:{chip:null, callsOnly:false, expanded:[], selected:null}};
  const returning = h.controller.restore(saved, () => owned);
  await flush();
  owned = false;
  h.controller.suspend();
  h.setResponse(async () => ({payload:edgeRoutingFixture()}));
  await h.controller.showDeviations({app:null, edge:null});
  await flush();
  late.resolve({payload:edgeRoutingFixture()});
  await returning; await flush();
  const treeReads = h.detailCalls.filter(call => new URL(call.url, "http://local").searchParams.get("kind") === "instances");
  assert.equal(treeReads.length, 1, "the newer visit must read its tree after the ready summary");
});
