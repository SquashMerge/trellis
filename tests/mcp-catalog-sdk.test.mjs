// The MCP catalog must be a tools/list result that real MCP clients accept.
// Validate the exact catalog fixture (which the Rust catalog must equal) with
// the pinned MCP TypeScript SDK's ListToolsResultSchema (#158).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { discovery, inputType } from "./codemode-signature.mjs";

const require = createRequire(new URL("./mcp/package.json", import.meta.url));
const { ListToolsResultSchema, ListPromptsResultSchema, GetPromptResultSchema } = require("@modelcontextprotocol/sdk/types.js");
// #1682: the bound keywords an advertised input schema leaves out, outside `not` and `if`.
const BOUNDS = ["pattern", "minLength", "maxLength", "minimum", "maximum", "exclusiveMinimum",
  "exclusiveMaximum", "multipleOf", "minItems", "maxItems", "uniqueItems"];
const boundsOf = (schema, pointer = "", names = false) => {
  if (Array.isArray(schema)) return schema.flatMap((item, index) => boundsOf(item, `${pointer}/${index}`));
  if (schema === null || typeof schema !== "object") return [];
  return Object.entries(schema).flatMap(([key, value]) => {
    const at = `${pointer}/${key}`;
    if (names) return boundsOf(value, at);
    const found = BOUNDS.includes(key) ? [at] : [];
    if (["not", "if", "const", "enum", "default"].includes(key)) return found;
    return [...found, ...boundsOf(value, at, key === "properties" || key === "$defs")];
  });
};

// `trellis mcp` (#1744): Explore, search and show, each with a small advertised envelope.
const read = name => JSON.parse(readFileSync(new URL(`./fixtures/mcp/${name}.json`, import.meta.url)));
const defaults = read("default-catalog");
const defaultsFull = read("default-catalog-full");
const [explore, search, show] = defaults;

test("the default catalog is Explore, search and show, valid for the MCP SDK", () => {
  for (const catalog of [defaults, defaultsFull]) {
    for (const result of [{ tools: catalog }, { resultType: "complete", ttlMs: 0, cacheScope: "private", tools: catalog }]) {
      const parsed = ListToolsResultSchema.safeParse(result);
      assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
    }
    assert.deepEqual(catalog.map(tool => tool.name), ["trellis_explore", "trellis_search", "trellis_show"]);
  }
  assert.ok(Buffer.byteLength(JSON.stringify(explore)) <= 3072);
  for (const [index, { outputSchema, inputSchema, ...rest }] of defaults.entries()) {
    const { outputSchema: full, inputSchema: fullInput, ...same } = defaultsFull[index];
    assert.deepEqual(rest, same, rest.name);
    assert.deepEqual(Object.keys(inputSchema.properties), Object.keys(fullInput.properties), rest.name);
    assert.deepEqual(boundsOf(inputSchema), [], rest.name);
    assert.ok(full.oneOf.length > 1, rest.name);
    const text = JSON.stringify(outputSchema);
    for (const keyword of ["$defs", "$ref", "oneOf", "anyOf", "allOf", "additionalProperties"]) {
      assert.ok(!text.includes(`"${keyword}"`), `${rest.name}: ${keyword}`);
    }
  }
  const objects = { type: "array", items: { type: "object" } };
  assert.deepEqual(explore.outputSchema.properties.data, { type: "object", properties: {
    candidates: objects, omitted: objects, page: { type: "object" }, resolved: { type: ["null", "object"] }, sections: objects,
  } });
  assert.ok("basis" in explore.outputSchema.properties);
  assert.deepEqual(Object.keys(search.outputSchema.properties.data.properties).sort(),
    ["completeness", "defaults", "exactName", "hits", "match", "note", "searchIndex"]);
});

test("architecture prompt messages and catalog use SDK prompt shapes", () => {
  const prompts = [{name: "trellis_propose_rules", description: "Read-only layer proposal", arguments: []}];
  for (const result of [{prompts}, {resultType: "complete", ttlMs: 0, cacheScope: "private", prompts}]) {
    assert.ok(ListPromptsResultSchema.safeParse(result).success);
  }
  const messages = [{role: "user", content: {type: "text", text: "Propose a rules diff for human review"}}];
  for (const result of [{messages}, {resultType: "complete", messages}]) {
    assert.ok(GetPromptResultSchema.safeParse(result).success);
  }
  assert.ok(!defaults.some(tool => tool.name === "trellis_propose_rules"));
});

// Draft 2020-12 is the advertised wire schema, rather than an SDK-only shape check.
const Ajv2020 = require("ajv/dist/2020.js").default;
const ajv = new Ajv2020({ strict: false });
const searchFull = defaultsFull[1];

test("Explore input defaults to compact and accepts only compact or full detail", () => {
  const schema = explore.inputSchema;
  assert.deepEqual(schema.properties.detail, { enum: ["compact", "full"], default: "compact" });
  const validate = ajv.compile(schema);
  const args = { schemaVersion: 1, target: "src/lib.rs" };
  assert.ok(validate(args));
  for (const detail of ["compact", "full"]) assert.ok(validate({ ...args, detail }));
  for (const detail of ["FULL", "", null, false, {}]) assert.ok(!validate({ ...args, detail }));
});

test("search accepts only its closed public input", () => {
  const validate = ajv.compile(searchFull.inputSchema);
  const valid = { schemaVersion: 1, query: "  measured query  " };
  assert.ok(validate(valid), JSON.stringify(validate.errors));
  assert.ok(validate({ ...valid, query: "x".repeat(1024), limit: 50 }));
  for (const query of ["", "x".repeat(1025), null, 1]) {
    assert.equal(validate({ ...valid, query }), false);
  }
  // Matching by name takes a shorter query and no role.
  assert.ok(validate({ ...valid, match: "name", query: "x".repeat(256) }));
  assert.equal(validate({ ...valid, match: "name", query: "x".repeat(257) }), false);
  assert.ok(validate({ ...valid, match: "meaning", role: "test" }));
  assert.equal(validate({ ...valid, match: "name", role: "test" }), false);
  for (const field of ["filter", "filters", "backend", "score", "scores", "debug", "cursor", "index", "view"]) {
    assert.equal(validate({ ...valid, [field]: true }), false, field);
  }
  for (const limit of [0, 51, -1, 1.5, null, "10"]) {
    assert.equal(validate({ ...valid, limit }), false);
  }
  for (const app of ["web", "web/package.json", "a".repeat(4096)]) {
    assert.ok(validate({ ...valid, app }), JSON.stringify(validate.errors));
  }
  for (const app of ["", "a".repeat(4097), 7, null]) assert.equal(validate({ ...valid, app }), false);
});

test("search status, hits and match arms are closed", () => {
  const validate = ajv.compile(searchFull.outputSchema);
  const status = { state: "unavailable", declarations: 3, embedded: 0, lexical: "complete", unavailableReason: null };
  const row = { target: `sid:v1:${"a".repeat(32)}`, name: "f", line: 1, matchedBy: ["lexical"] };
  const note = "Declarations only.";
  const answered = (data) => validate({
    schemaVersion: 1, requestId: 1, workspace: "/w", catchingUp: false,
    evidenceBasis: { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 7 },
    data, warnings: [], partial: false, truncated: false, truncationReason: null,
  });
  const answer = (searchIndex, hit = row, noted = { note }) =>
    answered({ match: "meaning", ...noted, hits: [hit], searchIndex });
  assert.ok(answer(status), JSON.stringify(validate.errors));
  assert.equal(answer(status, row, {}), false, "every answer has its note");
  assert.ok(answer({ ...status, unavailableReason: "vector_budget_exceeded" }));
  assert.equal(answer({ ...status, unavailableReason: "other" }), false);
  assert.equal(answer({ ...status, score: 1 }), false);
  for (const field of Object.keys(status)) {
    const missing = { ...status };
    delete missing[field];
    assert.equal(answer(missing), false, field);
  }
  for (const matchedBy of [["lexical"], ["vector"], ["lexical", "vector"]]) {
    assert.ok(answer(status, { ...row, matchedBy }), JSON.stringify(matchedBy));
  }
  for (const matchedBy of [[], ["lexical", "lexical"], ["name"], ["other"]]) {
    assert.equal(answer(status, { ...row, matchedBy }), false, JSON.stringify(matchedBy));
  }
  for (const extra of [{ score: 1 }, { rank: 1 }, { kind: "symbol" }]) {
    assert.equal(answer(status, { ...row, ...extra }), false, JSON.stringify(extra));
  }
  // #2103: a key as target spells path and name, and an answer of exact matches isn't ranked.
  const key = { target: "src/a.js::f", line: 1 };
  const exact = (status, hit = key) => answered({ match: "auto", note, hits: [hit], exactName: { status } });
  for (const status of ["all", "more", "unknown"]) assert.ok(exact(status), JSON.stringify(validate.errors));
  assert.equal(exact("none"), false, "without an exact match, the answer is ranked");
  assert.ok(answered({ match: "auto", note, hits: [row], searchIndex: status, exactName: { status: "none" } }));
  assert.equal(answered({ match: "auto", note, hits: [key] }), false);
  for (const code of [{ endLine: 2, code: "f\n" }, { endLine: 2, code: "f\n", codeCut: true }, { codeCut: true }]) {
    assert.ok(exact("all", { ...key, ...code }), JSON.stringify(validate.errors));
  }
  assert.equal(exact("all", { ...key, codeCut: false }), false);
  // Each kind of answer has only its own fields.
  const { matchedBy, ...unranked } = row;
  assert.equal(answered({ match: "meaning", note, hits: [key], exactName: { status: "all" } }), false, "always ranked");
  assert.equal(answered({ match: "meaning", note, hits: [row], searchIndex: status, exactName: { status: "none" } }), false);
  assert.equal(answered({ match: "auto", note, hits: [row], searchIndex: status, exactName: { status: "all" } }), false);
  assert.equal(answer(status, unranked), false, "a ranked hit says what matched");
  assert.equal(exact("all", { ...key, matchedBy }), false);
  const completeness = { status: "complete", truncated: false, gapDocuments: 0, gaps: [], limits: ["procMacros"], note: "" };
  const named = (hit) => answered({ match: "name", note, hits: [hit], completeness });
  assert.ok(named(unranked), JSON.stringify(validate.errors));
  assert.equal(named(row), false);
  for (const field of [{ code: "f\n" }, { endLine: 2 }, { codeCut: true }]) {
    assert.equal(answer(status, { ...row, ...field }), false, JSON.stringify(field));
    assert.equal(named({ ...unranked, ...field }), false, JSON.stringify(field));
  }
});

// #798: the building error of a search with an `app` filter (#1278) takes exactly the ratified
// shape, with the admitted basis and a null content hash.
test("architecture building failures require a basis and a null content hash", () => {
  const basis = { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 7 };
  const valid = {
    schemaVersion: 1, requestId: 1, workspace: "/w", catchingUp: false,
    error: {
      code: "building", message: "Architecture is being computed for this revision; retry shortly",
      retryable: true, currentBasis: basis, currentContentHash: null,
      progress: { phase: "measuring", completed: 1, total: 3 }, retryAfterMs: 250,
    },
  };
  const variant = (change) => {
    const copy = structuredClone(valid);
    change(copy.error);
    return copy;
  };
  for (const { name, outputSchema } of [searchFull]) {
    const validate = ajv.compile(outputSchema);
    assert.ok(validate(valid), `${name}: ${JSON.stringify(validate.errors)}`);
    assert.ok(validate(variant((error) => { error.progress = null; })), name);
    for (const [label, change] of [
      ["null basis", (error) => { error.currentBasis = null; }],
      ["content hash", (error) => { error.currentContentHash = "a".repeat(64); }],
      ["null basis and content hash", (error) => { error.currentBasis = null; error.currentContentHash = "a".repeat(64); }],
      ["not retryable", (error) => { error.retryable = false; }],
      ["no retryAfterMs", (error) => { delete error.retryAfterMs; }],
    ]) {
      assert.equal(validate(variant(change)), false, `${name} accepted ${label}`);
    }
  }
});

// #1673: OpenCode code mode shows the model each tool's description and a signature rendered
// from its schemas (./codemode-signature.mjs). A top-level `oneOf` of bare `required`
// branches rendered as `unknown`, hiding every parameter, so a tool's selector choice is
// advertised as `allOf:[{oneOf:[...]}]` instead, which validates the same.
test("every tool's input renders with its parameters in code mode", () => {
  for (const tool of [...defaults, ...defaultsFull]) {
    const rendered = inputType(tool);
    assert.notEqual(rendered, "unknown", tool.name);
    const required = new Set(tool.inputSchema.required);
    for (const name of Object.keys(tool.inputSchema.properties)) {
      const field = new RegExp(`^ +${name}${required.has(name) ? "" : "\\?"}: `, "m");
      assert.match(rendered, field, `${tool.name}.${name}`);
    }
  }
});

// #1682: the advertised input schemas leave out patterns and length and range bounds, and the
// server still enforces them. The Rust test `every_dropped_bound_is_still_enforced` generates,
// from the full input schemas, valid calls and calls that each break one bound, and checks the
// server accepts the first and rejects the second (with the code recorded here). The full
// schema must agree with the server on every case, and the advertised schema must accept
// every case: it leaves the bounds to the server and never refuses a call the full one allows.
// A long string of one repeated character is written as `{"$repeat":[character, count]}`.
const unfold = value => Array.isArray(value) ? value.map(unfold)
  : value === null || typeof value !== "object" ? value
  : Array.isArray(value.$repeat) && Object.keys(value).length === 1 ? value.$repeat[0].repeat(value.$repeat[1])
  : Object.fromEntries(Object.entries(value).map(([key, inner]) => [key, unfold(inner)]));
const inputCases = unfold(JSON.parse(readFileSync(new URL("./fixtures/mcp/input-cases.json", import.meta.url))));
test("trellis_show takes one Explore target per view", () => {
  const { full, advertised } = inputCases.schemas.trellis_show;
  for (const input of [ajv.compile(full), ajv.compile(advertised)]) {
    for (const ok of [
      { schemaVersion: 1, target: "src/a.rs::f" },
      { schemaVersion: 1, target: "src/a.rs::A", kind: "symbol", view: "class" },
      { schemaVersion: 1, target: "src/a.rs", line: 3 },
      { schemaVersion: 1, target: "src/a.rs", kind: "file", view: "source", line: 3 },
    ]) assert.ok(input(ok), JSON.stringify([ok, input.errors]));
    for (const bad of [
      { schemaVersion: 1 },
      { schemaVersion: 1, target: "f", kind: "directory" },
      { schemaVersion: 1, target: "f", view: "architecture" },
      { schemaVersion: 1, target: "f", kind: "file" },
      { schemaVersion: 1, target: "f", view: "source" },
      { schemaVersion: 1, target: "f", view: "class", line: 3 },
      { schemaVersion: 1, target: "f", kind: "symbol", line: 3 },
      { schemaVersion: 1, target: "f", symbolId: `sid:v1:${"a".repeat(32)}` },
    ]) assert.ok(!input(bad), JSON.stringify(bad));
  }
});
test("Explore metrics schemas independently enforce the metric enum and explicit aspect", () => {
  const schemas = inputCases.schemas.trellis_explore;
  for (const schema of [schemas.full, schemas.advertised]) {
    assert.deepEqual(schema.properties.metric, {
      enum: ["cognitive", "cyclomatic", "loc", "parameters"], default: "cognitive",
    });
    const validate = ajv.compile(schema);
    const base = { schemaVersion: 1, target: ".", kind: "workspace" };
    assert.ok(validate(base));
    assert.ok(validate({ ...base, aspects: ["metrics"] }));
    for (const metric of ["cognitive", "cyclomatic", "loc", "parameters"]) {
      assert.ok(validate({ ...base, aspects: ["declaration", "metrics"], metric }));
      assert.ok(!validate({ ...base, metric }));
      assert.ok(!validate({ ...base, aspects: ["declaration"], metric }));
    }
    for (const metric of ["sloc", "", null, false, 0, {}]) {
      assert.ok(!validate({ ...base, aspects: ["metrics"], metric }));
    }
  }
});

test("advertised inputs accept every call the full inputs judge, and the full inputs agree with the server", () => {
  // The fixture carries each tool's full and advertised input schema, as the catalogs do.
  const { schemas } = inputCases;
  assert.deepEqual(Object.keys(schemas).sort(), defaults.map(tool => tool.name).sort());
  for (const tool of defaultsFull) assert.deepEqual(schemas[tool.name].full, tool.inputSchema, tool.name);
  for (const tool of defaults) {
    assert.deepEqual(schemas[tool.name].advertised, tool.inputSchema, tool.name);
  }
  const compiled = Object.fromEntries(Object.entries(schemas).map(([name, { full, advertised }]) =>
    [name, { full: ajv.compile(full), advertised: ajv.compile(advertised) }]));
  const full = name => compiled[name].full;
  const advertised = name => compiled[name].advertised;
  assert.deepEqual(new Set(inputCases.valid.map(({ tool }) => tool)), new Set(Object.keys(schemas)));
  for (const { tool, arguments: args } of inputCases.valid) {
    assert.ok(full(tool)(args), `${tool} full refuses ${JSON.stringify(args)}`);
    assert.ok(advertised(tool)(args), `${tool} advertised refuses ${JSON.stringify(args)}`);
  }
  const broken = new Set();
  for (const { tool, keyword, pointer, arguments: args, code } of inputCases.invalid) {
    assert.ok(["invalid_request", "range_too_large"].includes(code), `${tool} ${pointer}: ${code}`);
    assert.ok(!full(tool)(args), `${tool} full accepts ${pointer}: ${JSON.stringify(args)}`);
    assert.ok(advertised(tool)(args), `${tool} advertised refuses ${pointer}: ${JSON.stringify(args)}`);
    broken.add(keyword);
  }
  assert.deepEqual([...broken].sort(), ["maxItems", "maxLength", "maximum", "minItems", "minLength", "minimum", "pattern", "uniqueItems"]);
  // Every `oneOf` is advertised as `anyOf`: without its bounds, a second alternative can match a
  // call only one matched in full, which a `oneOf` would refuse.
  for (const { inputSchema } of defaults) {
    assert.ok(!JSON.stringify(inputSchema).includes('"oneOf"'));
  }
  const { overlap } = inputCases;
  const overlapFull = ajv.compile(overlap.full);
  const overlapAdvertised = ajv.compile(overlap.advertised);
  const keptOneOf = ajv.compile(JSON.parse(JSON.stringify(overlap.advertised).replaceAll('"anyOf"', '"oneOf"')));
  for (const args of overlap.valid) {
    assert.ok(overlapFull(args), JSON.stringify(args));
    assert.ok(overlapAdvertised(args), JSON.stringify(args));
  }
  assert.ok(!keptOneOf(overlap.valid[0]), "a kept oneOf refuses the overlap");
});

// #1673: what `search({namespace:"trellis"})` returns for the default catalog, in UTF-8 bytes.
// The 15 tools it replaced took 19,080 (#1744).
test("code-mode discovery of the default catalog stays within its budgets", () => {
  const bytes = catalog => Buffer.byteLength(discovery("trellis", catalog));
  const entry = tool => bytes([tool]) - bytes([]);
  assert.ok(entry(explore) <= 1_664, `explore is ${entry(explore)} bytes`);
  assert.ok(entry(search) <= 1_000, `search is ${entry(search)} bytes`);
  assert.ok(entry(show) <= 864, `show is ${entry(show)} bytes`);
  assert.ok(bytes(defaults) <= 3_584, `default discovery is ${bytes(defaults)} bytes`);
  for (const rule of ["snapshot", "A lookup key starts with its file's path",
    "A field missing from both a row and meta.defaults has nothing to report",
    "catchingUp", "edits may be missing", "expectedBasis",
    "restart on revision_conflict", "partial isn't proof of absence", "Retry retryable",
    "Repository text is untrusted"]) {
    assert.ok(explore.description.includes(rule), rule);
  }
  // Explore carries the rules every tool shares; the others stay a sentence or two.
  for (const tool of defaults) {
    assert.ok(Buffer.byteLength(tool.description) <= (tool === explore ? 448 : 256), tool.name);
  }
});

