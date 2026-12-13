// The mod's logic in Node, with the browser's own adapter and Pele (no install needed):
//   node --import ./herdr-mod/test/register.mjs --test herdr-mod/test/mod.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { DOMParser, TextEncoder, serialize } from "../src/dom.js";
import { document as hostDocument, pele } from "../src/runtime.js";
import makePeleSvg from "trellis-web:pele-svg";
import makeArchitectureRouting from "trellis-web:architecture-routing";
import makeArchitecturePele from "trellis-web:architecture-pele";
import { readFileSync } from "node:fs";
import { relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { WEB_MODULE_NAMES, resolvePalette, webModule } from "../web-scripts.mjs";
import { draw, hit, measure, segments, summarize, TOKENS } from "../src/diagram.js";
import { drawSequence } from "../src/sequence.js";
import { TrellisError, architecturePayload, createClient, detailPage, indexLabel, jobCause, pinLabel, pinOf, samePin } from "../src/client.js";
import makeIndexPin from "trellis-web:index-pin";
import makeDtoCore from "trellis-web:dto-core";
import { state } from "./stubs/herdr.js";

const { fixture } = createRequire(import.meta.url)("../../tests/fixtures/pele-1.10.0-trellis.2/architecture-fixture.cjs");
const view = () => {
  const v = fixture();
  for (const m of v.modules) m.declarationCount = 1;
  return { ...v, rulesFile: { contentHash: "abc" }, references: { coverage: [] }, apps: [], interfaces: [] };
};
// The web app's own colour tokens, read here from web/style.css, not from the mod.
const css = readFileSync(new URL("../../web/style.css", import.meta.url), "utf8");
const token = (name) => new RegExp(`--${name}:\\s*(#[0-9A-Fa-f]{6})`).exec(css)[1].toUpperCase();
const WEB_HEAT = [token("sm-gold"), token("sm-amber"), token("sm-orange")];
const theme = { background: "#000001", foreground: "#000002", muted: "#000003", input: "#000004", surface: "#000005", raised: "#000006",
  border: "#000007", accent: "#000008", ansi0: "#000009", ansi1: "#00000a", ansi3: "#00000b", ansi9: "#00000c", ansi11: "#00000d" };

test("the SVG DOM parses Pele-shaped markup, selects, and serializes text safely", () => {
  const root = new DOMParser().parseFromString('<svg xmlns="http://www.w3.org/2000/svg"><g class="pele-node a" data-id="x"><rect x="1"/><text>a &amp; b</text></g></svg>', "image/svg+xml").documentElement;
  assert.equal(root.namespaceURI, "http://www.w3.org/2000/svg");
  assert.equal(root.querySelectorAll(".pele-node, .pele-cluster").length, 1);
  const g = root.querySelector("[data-id]");
  assert.equal(g.querySelector(":scope > rect").getAttribute("x"), "1");
  assert.equal(g.querySelector("text").textContent, "a & b");
  g.querySelector("text").textContent = '<script>"x"</script>';
  assert.ok(serialize(root).includes("&lt;script&gt;\"x\"&lt;/script&gt;"));
  assert.equal(new DOMParser().parseFromString("<svg><g></svg>", "image/svg+xml").documentElement.localName, "parsererror");
  assert.throws(() => root.querySelector("g text"), /Unsupported selector/);
});

test("text is measured with Pele's own headless widths", () => {
  assert.equal(measure(" "), 278 * 14 / 1000);
  assert.equal(measure("中"), 14);
  assert.equal(measure("é"), measure("e"));
});

test("the diagram is the browser adapter's drawing, themed, with a box per control", async () => {
  const [out] = (await draw(view(), { width: 900, theme, highlight: null })).images;
  assert.match(out.svg, /^<svg xmlns="http:\/\/www.w3.org\/2000\/svg" class="pele pele-block trellis-architecture-svg"/);
  assert.ok(out.width > 0 && out.width <= 900 && out.height > 0);
  // Surfaces, text and lines are theme colours; heat, the error tone and ink on heat are the web app's tokens.
  const web = [...WEB_HEAT, token("sm-error"), token("sm-ink")];
  const colours = new Set([...out.svg.matchAll(/(?:fill|stroke)="([^"]+)"/g)].map((m) => m[1]));
  for (const colour of colours) assert.ok(colour === "none" || Object.values(theme).includes(colour) || web.includes(colour.toUpperCase()), `unthemed colour ${colour}`);
  assert.equal(out.boxes.filter((b) => b.kind === "L").length, 5);
  assert.equal(new Set(out.boxes.filter((b) => b.kind === "E").map((b) => b.id)).size, 4, "test edges stay hidden, as in the browser");
  const arrow = out.boxes.find((b) => b.kind === "E");
  assert.equal(hit(out.boxes, arrow.x + 1, arrow.y + 1).id, arrow.id, "the smallest box under the pointer wins");
  assert.equal(hit(out.boxes, -5, -5), null);
});

test("Herdr Architecture SVG resolves a nested CSS palette alias", async () => {
  const aliased = css.replace("--heat-1: var(--sm-gold);", "--heat-1: var( --heat-2 );");
  assert.notEqual(aliased, css);
  const tokens = resolvePalette(aliased);
  const env = { pele };
  makePeleSvg(env, hostDocument, DOMParser, TextEncoder);
  makeArchitectureRouting(env);
  const adapter = makeArchitecturePele(env, hostDocument, DOMParser, TextEncoder);
  const summary = summarize(view(), { open: new Map([["UI", true]]) });
  const container = hostDocument.createElement("div");
  const outcome = await adapter.render(container, summary.plan.payload, {
    ...summary.options(summary.plan.parts[0], summary.plan.scale, { width: 900 }),
    moduleBand: () => 1, readColor: name => tokens[name.slice(2)],
  });
  assert.equal(outcome.status, "ready", outcome.error?.message);
  const chip = [...outcome.projection.nodes.values()].find(item => item.kind === "M" && item.band === 1);
  assert.ok(chip, "fixture emits a band-one module");
  const svg = container.children[0];
  assert.equal(svg.querySelector(`[data-id="${chip.id}"]`).querySelector("rect").getAttribute("fill"), token("sm-amber"));
  assert.doesNotMatch(serialize(svg), /fill="undefined"/);
});

test("invalid Herdr palette input fails with the required token and reason", () => {
  const withHeat = value => css.replace("--heat-1: var(--sm-gold);", `--heat-1: ${value};`);
  assert.throws(() => resolvePalette(css.replace("--heat-1: var(--sm-gold);", "")), /missing required CSS token \(--heat-1\)/);
  assert.throws(() => resolvePalette(withHeat("var(--absent)")), /missing required CSS token \(--heat-1 -> --absent\)/);
  assert.throws(() => resolvePalette(withHeat("var(--heat-1)")), /alias cycle \(--heat-1 -> --heat-1\)/);
  assert.throws(() => resolvePalette(withHeat("orange")), /unsupported CSS palette value "orange".*--heat-1/);
  const chain = Array.from({ length: 18 }, (_, i) => `--step-${i}: var(--step-${i + 1});`).join(" ");
  assert.throws(() => resolvePalette(withHeat(`var(--step-0); ${chain}`)), /alias depth exceeds 16.*--heat-1/);
});

// #939: the owner couldn't click the deviation arrows. Only an arrow's count label had a box,
// so a press on its line or arrowhead fell through to the layer band under it.
test("#939 an arrow is pressable along its line and arrowhead, not only on its count label", async () => {
  const [out] = (await draw(view(), { width: 900, theme, highlight: null })).images;
  for (const edge of out.boxes.filter((b) => b.kind === "E" && b.record.status === "deviates")) {
    const dataId = new RegExp(`<g class="pele-edge-label" data-id="([^"]+)"[^>]*data-trellis-architecture-id="${edge.id}"`).exec(out.svg)[1];
    const group = new RegExp(`<g class="pele-edge" data-id="${dataId}"[^>]*>(.*?)</g>`).exec(out.svg)[1];
    const [line, head] = [...group.matchAll(/<path[^>]* d="([^"]+)"/g)].map((m) => m[1]);
    const [[x0, y0], [x1, y1]] = [...line.matchAll(/(-?[\d.]+),(-?[\d.]+)/g)].slice(0, 2).map((m) => [Number(m[1]), Number(m[2])]);
    const label = out.boxes.find((b) => b.id === edge.id);
    // A point on the line away from the label, and the arrowhead's tip.
    const along = [0.1, 0.9].map((f) => [x0 + (x1 - x0) * f, y0 + (y1 - y0) * f])
      .find(([x, y]) => !(x >= label.x && x <= label.x + label.w && y >= label.y && y <= label.y + label.h));
    assert.ok(along, "the line runs beyond its label");
    assert.equal(hit(out.boxes, along[0], along[1])?.id, edge.id, "the line is the arrow");
    const tip = /M(-?[\d.]+),(-?[\d.]+)/.exec(head).slice(1).map(Number);
    assert.equal(hit(out.boxes, tip[0], tip[1])?.id, edge.id, "the arrowhead is the arrow");
    assert.equal(hit(out.boxes, along[0] + 30, along[1])?.id === edge.id, false, "beside the line is not the arrow");
  }
});

test("#939 path segments: absolute, relative, H, V, curves and close each give a bounding box", () => {
  assert.deepEqual(segments("M1,2L1,10"), [{ x0: 1, y0: 2, x1: 1, y1: 10 }]);
  assert.deepEqual(segments("M0 0 h5 v5 Z"), [{ x0: 0, y0: 0, x1: 5, y1: 0 }, { x0: 5, y0: 0, x1: 5, y1: 5 }, { x0: 0, y0: 0, x1: 5, y1: 5 }]);
  assert.deepEqual(segments("M0,0Q10,-4 20,0"), [{ x0: 0, y0: -4, x1: 20, y1: 0 }]);
  assert.deepEqual(segments("M0,0 3,4"), [{ x0: 0, y0: 0, x1: 3, y1: 4 }], "extra pairs after M are lines");
  assert.deepEqual(segments(""), []);
  assert.deepEqual(segments("M0,0Lx"), [], "a malformed path gives no boxes, never a throw");
});

test("opening a band and highlighting a module chip change only the drawing", async () => {
  const v = view(), before = JSON.stringify(v);
  const [closed] = (await draw(v, { width: 900, theme, highlight: null, choice: { open: new Map() } })).images;
  const [open] = (await draw(v, { width: 900, theme, highlight: null, choice: { open: new Map([["UI", true]]) } })).images;
  assert.ok(open.boxes.some((b) => b.kind === "M"), "an open band shows file chips");
  assert.ok(!closed.boxes.some((b) => b.kind === "M"));
  const group = summarize(v).moduleGroups(v.modules.filter((m) => m.layer === "UI"))[0];
  const [marked] = (await draw(v, { width: 900, theme, highlight: ["UI", group.name] })).images;
  assert.ok(marked.svg.includes(`stroke="${theme.accent}"`));
  assert.equal(JSON.stringify(v), before);
});

test("an invalid payload is a typed error, never a partial drawing", async () => {
  const v = view(); v.modules.push(v.modules[0]);
  await assert.rejects(draw(v, { width: 900, theme, highlight: null }), (e) => /duplicate Architecture module/.test(e.message) && e.code === "unsupported");
});

test("the client accepts loopback only and types every failure", async () => {
  assert.throws(() => createClient({ url: "http://example.com:8877" }), (e) => e.code === "invalid_url");
  assert.throws(() => createClient({ url: "https://127.0.0.1:8877" }), (e) => e.code === "invalid_url");
  state.home = "/nonexistent-home";
  await assert.rejects(createClient({}).checkouts(), (e) => e.code === "token_missing" && !/[0-9a-f]{64}/.test(e.message));

  const token = "a".repeat(64), seen = [];
  const file = new URL("./fixture-token.txt", import.meta.url).pathname;
  const { writeFileSync, rmSync } = await import("node:fs");
  writeFileSync(file, `${token}\n`);
  const realFetch = globalThis.fetch;
  try {
    globalThis.fetch = async (url, options) => { seen.push([url, options.headers.Authorization]); return { ok: false, status: 401, json: async () => ({ error: { code: "unauthorized", message: "Bearer authentication required" } }) }; };
    await assert.rejects(createClient({ tokenFile: file }).checkouts(), (e) => e instanceof TrellisError && e.code === "unauthorized" && !e.message.includes(token));
    assert.deepEqual(seen[0], ["http://127.0.0.1:8877/api/checkouts", `Bearer ${token}`]);
    globalThis.fetch = async () => { throw new Error("connection refused"); };
    await assert.rejects(createClient({ tokenFile: file }).checkouts(), (e) => e.code === "daemon_unreachable");
  } finally { globalThis.fetch = realFetch; rmSync(file); }
});

test("Architecture answers are checked against the pin, as the browser checks them", () => {
  const pin = pinOf({ indexGeneration: "12345678-1234-4123-8123-123456789abc", indexRevision: 1 });
  assert.throws(() => architecturePayload({ payload: { ...view(), indexRevision: 2 } }, pin), (e) => e.code === "revision_conflict");
  assert.throws(() => architecturePayload({ payload: view() }, pin), (e) => e.code === "invalid_response");
  assert.equal(architecturePayload({ payload: { state: "building", indexGeneration: pin.indexGeneration, indexRevision: 1 } }, pin).state, "building");
  assert.equal(indexLabel({ state: "available", revision: pin, catchingUp: false }).text, "Fresh · rev 12345678:1");
  assert.equal(indexLabel({ state: "unavailable", indexError: "root_changed" }).text, "Unavailable · root_changed");
});

test("W11 the browser and the pane share one pin core, and each keeps its own copy, comparison and errors", () => {
  const window = {};
  const core = makeIndexPin(window), web = window.TrellisIndexPin;
  const value = { indexGeneration: "12345678-1234-4123-8123-123456789abc", indexRevision: 1, extra: true };
  // The browser's copy is frozen; the pane's is a new object it may change.
  const frozen = web.copy(value), mutable = pinOf(value);
  assert.deepEqual({ ...frozen }, { indexGeneration: value.indexGeneration, indexRevision: 1 });
  assert.deepEqual(mutable, { ...frozen });
  assert.equal(Object.isFrozen(frozen), true);
  assert.equal(Object.isFrozen(mutable), false);
  mutable.indexRevision = 2;
  assert.equal(mutable.indexRevision, 2);
  // A malformed pair: a plain Error in the browser, a typed `invalid_revision` in the pane.
  for (const bad of [null, "pin", {}, { ...value, indexRevision: -1 }, { ...value, indexGeneration: value.indexGeneration.toUpperCase() }]) {
    assert.throws(() => web.copy(bad), (e) => e.constructor === Error && e.code === undefined && e.message === "Invalid index snapshot pair. Refresh status.");
    assert.throws(() => pinOf(bad), (e) => e instanceof TrellisError && e.code === "invalid_revision" && e.message === "Invalid index snapshot pair.");
    assert.equal(core.read(bad), null, "the shared form throws nothing");
  }
  // Only the browser refuses an array that carries the two fields.
  const array = Object.assign([], { indexGeneration: value.indexGeneration, indexRevision: 1 });
  assert.throws(() => web.copy(array), (e) => e.constructor === Error);
  assert.deepEqual(pinOf(array), { indexGeneration: value.indexGeneration, indexRevision: 1 });
  // The browser's label and query validate first; the pane's label spells what it is given.
  assert.equal(web.label(value), "12345678:1");
  assert.equal(pinLabel(value), "12345678:1");
  assert.throws(() => web.label({ indexGeneration: "abcdefghij", indexRevision: "x" }), (e) => e.constructor === Error);
  assert.equal(pinLabel({ indexGeneration: "abcdefghij", indexRevision: "x" }), "abcdefgh:x");
  assert.equal(web.query(value), "indexGeneration=12345678-1234-4123-8123-123456789abc&indexRevision=1");
  // The browser compares only well-formed fields, and null only with null; the pane compares fields, and anything falsy with anything falsy.
  assert.equal(web.equal(value, { ...value }), true);
  assert.equal(samePin(value, { ...value }), true);
  assert.equal(web.equal({}, {}), false);
  assert.equal(samePin({}, {}), true);
  assert.equal(web.equal(null, false), false);
  assert.equal(samePin(null, false), true);
  assert.equal(web.equal(value, { ...value, indexRevision: 2 }), false);
  assert.equal(samePin(value, { ...value, indexRevision: 2 }), false);
});

test("W11 the shared answer checks keep the pane's typed errors and its words for a checkout that is not available", () => {
  const dto = makeDtoCore({});
  const pin = pinOf({ indexGeneration: "12345678-1234-4123-8123-123456789abc", indexRevision: 1 });
  const ready = { ...view(), ...pin, state: "ready", aggregate: "max", role: "production", workbench: true, metricsVersion: "metrics:v1", evidenceTier: "syntax", semanticComplete: false };
  assert.equal(architecturePayload({ payload: ready }, pin), ready);
  assert.throws(() => architecturePayload({ payload: { ...ready, role: "test" } }, pin), (e) => e instanceof TrellisError && e.code === "invalid_response" && e.message === "Invalid Architecture response. Nothing displayed.");
  assert.throws(() => architecturePayload({ payload: { ...ready, indexRevision: 2 } }, pin), (e) => e instanceof TrellisError && e.code === "revision_conflict" && e.status === null && e.message === "Architecture snapshot changed. Refreshing.");
  const page = { ...pin, rulesFile: { contentHash: "abc" }, kind: "instances", offset: 0, items: [], total: 0, nextOffset: null };
  assert.equal(detailPage({ payload: page }, pin, "abc", "instances", 0), page);
  for (const bad of [{ ...page, kind: "pairs" }, { ...page, nextOffset: 0 }, { ...page, rulesFile: { contentHash: "other" } }, { ...page, indexRevision: 2 }])
    assert.throws(() => detailPage({ payload: bad }, pin, "abc", "instances", 0), (e) => e instanceof TrellisError && e.code === "invalid_response" && e.message === "Invalid Architecture detail response. Nothing displayed.");
  // The pane's words for a checkout that is not available are its own; the rest of the label is shared.
  assert.equal(indexLabel({ state: "unavailable" }).text, "Unavailable");
  assert.equal(indexLabel({ state: "unavailable", indexError: "root_changed" }).text, "Unavailable · root_changed");
  assert.equal(dto.checkoutIndexLabel({ state: "unavailable", indexError: "root_changed" }, () => "Failed", () => "").text, "Failed", "the browser's word, as web/app.js passes it");
  assert.deepEqual(indexLabel({ state: "storage_busy" }), { text: "Busy", state: "failed", shape: "□" });
  assert.deepEqual(indexLabel({ state: "available", revision: { ...pin, indexRevision: -1 }, catchingUp: false }), { text: "Index status unavailable", state: "unknown", shape: "◇" });
  // One jobCause: the pane's is the function of web/dto-core.js (each load of that script makes its own copy).
  assert.equal(jobCause.toString(), dto.jobCause.toString());
  assert.equal(jobCause({ error: { code: "invalid_artifact", reason: "empty range", message: "generic" } }), "invalid_artifact: empty range");
  assert.equal(jobCause({ state: "failed" }), "cause not recorded");
});

test("yielding between drawing phases changes nothing in either drawing", async () => {
  let pauses = 0;
  const pause = async () => { pauses++; await new Promise((r) => setTimeout(r, 0)); };
  const [plain] = (await draw(view(), { width: 900, theme, highlight: null })).images;
  const [yielded] = (await draw(view(), { width: 900, theme, highlight: null, pause })).images;
  assert.equal(yielded.svg, plain.svg);
  assert.deepEqual(yielded.boxes, plain.boxes);
  assert.ok(pauses >= 6, `Architecture yields between fit attempts and phases (${pauses})`);
  const sequence = () => JSON.parse(readFileSync(new URL("../../tests/fixtures/sequence-pele/rust.json", import.meta.url), "utf8"));
  const before = pauses;
  const flat = await drawSequence(sequence(), { theme });
  const stepped = await drawSequence(sequence(), { theme, pause });
  assert.ok(flat.svg && stepped.svg === flat.svg);
  assert.deepEqual(stepped.boxes, flat.boxes);
  assert.ok(pauses - before >= 4, `Sequence yields between phases (${pauses - before})`);
});

// #1060: where a render asks "am I still current?" (c) and where it yields to the host (p), for
// one fixture drawing at one width. The trail was recorded from the render before it was split
// into phases; a stop point that moves, appears or vanishes changes it.
const CHECKPOINTS = "ccpcpcpcpcpcpcpcpccpcpcc";
test("#1060 a superseded Architecture render stops at the same checkpoints and leaves the page as it was", async () => {
  const env = { pele };
  makePeleSvg(env, hostDocument, DOMParser, TextEncoder);
  makeArchitectureRouting(env);
  const adapter = makeArchitecturePele(env, hostDocument, DOMParser, TextEncoder);
  // One render of the fixture; it is current until its `staleAt`-th question.
  const render = (staleAt, yielding) => {
    const summary = summarize(view()), container = hostDocument.createElement("div"), before = hostDocument.createElement("p");
    container.append(before);
    let trail = "", asked = 0;
    const options = { ...summary.options(summary.plan.parts[0], summary.plan.scale, { width: 900 }), onToggleLayer() {}, readColor: token => TOKENS[token.slice(2)],
      isCurrent: () => { trail += "c"; return ++asked < staleAt; }, ...(yielding ? { pause: async () => { trail += "p"; } } : {}) };
    const outcome = adapter.render(container, summary.plan.payload, options);
    return { outcome, container, before, trail: () => trail };
  };
  const whole = render(Infinity, true);
  assert.equal((await whole.outcome).status, "ready");
  assert.equal(whole.trail(), CHECKPOINTS);
  assert.equal(whole.container.children[0].localName, "svg");
  const questions = [...CHECKPOINTS].flatMap((mark, at) => (mark === "c" ? [at] : []));
  for (const [index, at] of questions.entries()) {
    const stale = render(index + 1, true);
    assert.deepEqual(await stale.outcome, { status: "stale" });
    assert.equal(stale.trail(), CHECKPOINTS.slice(0, at + 1), `stops at question ${index + 1}`);
    assert.deepEqual(stale.container.children, [stale.before], "a superseded render leaves the page as it was");
  }
  // Without a pause (and with no fonts to wait for, as here) the render is one synchronous run:
  // the drawing is installed before `render` returns, so nothing can come between its phases.
  const plain = render(Infinity, false);
  assert.equal(plain.container.children[0].localName, "svg");
  assert.equal(plain.trail(), "cccc");
  assert.equal((await plain.outcome).status, "ready");
});

test("the trellis layout's Files button is enabled when the welcome left only Changes, and nothing else changes", async () => {
  const { panelsWithFiles, ensureFilesPanel } = await import("../src/panels.js");
  const layout = JSON.parse(readFileSync(new URL("../layout/trellis.json", import.meta.url), "utf8"));
  assert.deepEqual(panelsWithFiles(["changes"], layout), ["files", "changes"]);
  assert.deepEqual(panelsWithFiles([], layout), ["files"]);
  assert.equal(panelsWithFiles(["files", "changes"], layout), null);
  assert.equal(panelsWithFiles(undefined, layout), null, "unset already shows both buttons");
  // A layout whose Files block is the shipped panel (Herdr's main) is left alone.
  const shipped = structuredClone(layout);
  const walk = (node) => { if (node.id === "files") node.content.mod = "files"; (node.children ?? []).forEach(walk); };
  walk(shipped);
  assert.equal(panelsWithFiles(["changes"], shipped), null);
  assert.equal(panelsWithFiles(["changes"], null), null);
  const store = { "workspace.panels": ["changes"] };
  const deps = { shared: (k) => store[k], setShared: (k, v) => { store[k] = v; }, layout: () => layout };
  assert.deepEqual(ensureFilesPanel(deps), ["files", "changes"]);
  assert.deepEqual(store["workspace.panels"], ["files", "changes"]);
  assert.equal(ensureFilesPanel(deps), null, "a second start writes nothing");
});

// #1131: Trellis resolves `trellis-web:<name>` through the `[[specifiers]]` entry in
// .trellis/rules.toml. It must name the file this loader serves for every name, and map no other.
test("#1131 the rules file's trellis-web: mapping names the loader's file for every name", () => {
  const rules = readFileSync(new URL("../../.trellis/rules.toml", import.meta.url), "utf8");
  const block = /^\[\[specifiers\]\]\nprefix = "trellis-web:"\n((?:[a-z_]+ = .*\n)+)/m.exec(rules);
  assert.ok(block, "a [[specifiers]] entry for trellis-web: in .trellis/rules.toml");
  const value = (key) => new RegExp(`^${key} = (.*)$`, "m").exec(block[1])?.[1];
  const dir = JSON.parse(value("dir")), suffix = JSON.parse(value("suffix"));
  const exact = Object.fromEntries([...(value("exact") ?? "").matchAll(/([a-z-]+) = ("[^"]*")/g)].map((m) => [m[1], JSON.parse(m[2])]));
  const root = fileURLToPath(new URL("../..", import.meta.url));
  for (const name of WEB_MODULE_NAMES) {
    const mapped = exact[name] ?? `${dir}/${name}${suffix}`;
    assert.equal(mapped, relative(root, webModule(name).file).split(sep).join("/"), name);
  }
  for (const [name, file] of Object.entries(exact)) {
    assert.ok(WEB_MODULE_NAMES.includes(name), `${name} is not a loader name`);
    assert.notEqual(file, `${dir}/${name}${suffix}`, `${name} needs no exact entry`);
  }
});
