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
const tools = JSON.parse(readFileSync(new URL("./fixtures/mcp/catalog.json", import.meta.url)));
// #1645: a published full schema inlines each definition wherever that is smaller (every one
// used once, for example), so a test names where a definition sits by its JSON pointer.
const at = (schema, pointer) => pointer.split("/").slice(1).reduce((node, key) => node[key], schema);
const SYMBOL = "/oneOf/0/properties/data/properties/symbols/items/anyOf/0";
const SEARCH_HIT = "/oneOf/0/properties/data/properties/hits/items/anyOf/0";
const SEARCH_INDEX = "/oneOf/0/properties/data/properties/searchIndex";
// #1700: a call list's items are the full item or the slim compact row; this is the full one.
const CALL_ITEM = "/oneOf/0/properties/data/properties/calls/items/anyOf/0";

test("the MCP catalog is a valid tools/list result for the MCP SDK", () => {
  for (const result of [{ tools }, { resultType: "complete", ttlMs: 0, cacheScope: "private", tools }]) {
    const parsed = ListToolsResultSchema.safeParse(result);
    assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
  }
  for (const tool of tools) {
    assert.equal(tool.inputSchema.type, "object", `${tool.name} inputSchema`);
    assert.equal(tool.outputSchema.type, "object", `${tool.name} outputSchema`);
  }
});

test("call surfaces declare a closed reference sample without a cursor", () => {
  for (const name of ["trellis_incoming_calls", "trellis_outgoing_calls", "trellis_call_graph"]) {
    const schema = tools.find(tool => tool.name === name).outputSchema;
    const data = schema.oneOf[0].properties.data;
    assert.ok(data.required.includes("references"));
    assert.ok(data.required.includes("referenceCoverage"));
    const sample = ajv.compile({ $defs: schema.$defs, ...data.properties.references });
    const coverage = ajv.compile({ $defs: schema.$defs, ...data.properties.referenceCoverage });
    assert.ok(sample({ total: 1, omitted: 1, items: [], provenance: [] }));
    assert.ok(!sample({ total: 1, omitted: 1, items: [], provenance: [], nextOffset: 1 }));
    assert.ok(!sample({ total: 9007199254740992, omitted: 0, items: [], provenance: [] }));
    assert.ok(coverage({ gapDocuments: 0 }));
    assert.ok(!coverage({ gapDocuments: 0, gaps: [] }));
  }
});

// These are the default small envelopes; the full catalog above is
// `trellis mcp --tools all --full-output-schemas`.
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
const envelopes = JSON.parse(readFileSync(new URL("./fixtures/mcp/catalog-envelope.json", import.meta.url)));

test("the default envelope catalog is a valid tools/list result for the MCP SDK", () => {
  for (const result of [{ tools: envelopes }, { resultType: "complete", ttlMs: 0, cacheScope: "private", tools: envelopes }]) {
    const parsed = ListToolsResultSchema.safeParse(result);
    assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
  }
  const defaults = tools.filter(tool => tool.name !== "trellis_read_source");
  assert.equal(envelopes.length, 15);
  assert.deepEqual(envelopes.map(tool => tool.name), defaults.map(tool => tool.name));
  envelopes.forEach((envelope, index) => {
    const { outputSchema, inputSchema, ...rest } = envelope;
    const { outputSchema: full, inputSchema: fullInput, ...same } = defaults[index];
    assert.deepEqual(rest, same, envelope.name);
    // #1682: the advertised input keeps every property and required field, without bounds.
    assert.deepEqual(Object.keys(inputSchema.properties), Object.keys(fullInput.properties), envelope.name);
    assert.deepEqual(inputSchema.required, fullInput.required, envelope.name);
    assert.deepEqual(boundsOf(inputSchema), [], envelope.name);
    assert.ok(boundsOf(fullInput).length > 0, envelope.name);
    assert.equal(outputSchema.type, "object", envelope.name);
    const text = JSON.stringify(outputSchema);
    for (const keyword of ["$defs", "$ref", "oneOf", "anyOf", "allOf", "additionalProperties"]) {
      assert.ok(!text.includes(`"${keyword}"`), `${envelope.name}: ${keyword}`);
    }
    // #1698: `data` names its top-level keys, each a coarse type and nothing deeper.
    const { data } = outputSchema.properties;
    assert.equal(data.type, "object", envelope.name);
    assert.ok(Object.keys(data.properties).length > 0, envelope.name);
    for (const [key, loose] of Object.entries(data.properties)) {
      assert.ok(Object.keys(loose).every(name => name === "type" || name === "items"), `${envelope.name}: ${key}`);
      assert.ok(!JSON.stringify(loose).includes("integer"), `${envelope.name}: ${key}`);
    }
    // The shared envelope fields every tool answers with are named.
    const named = Object.keys(outputSchema.properties);
    for (const field of ["schemaVersion", "requestId", "data", "error"]) {
      assert.ok(named.includes(field), `${envelope.name}: ${field}`);
    }
    assert.ok(full.oneOf.length > 1, envelope.name);
  });
});

// `trellis mcp --tools explore` (#1584): one tool, with a small advertised envelope.
const explore = JSON.parse(readFileSync(new URL("./fixtures/mcp/explore-catalog.json", import.meta.url)));

test("the explore catalog is a valid one-tool tools/list result for the MCP SDK", () => {
  for (const result of [{ tools: explore }, { resultType: "complete", ttlMs: 0, cacheScope: "private", tools: explore }]) {
    const parsed = ListToolsResultSchema.safeParse(result);
    assert.ok(parsed.success, JSON.stringify(parsed.error?.issues));
  }
  assert.deepEqual(explore.map(tool => tool.name), ["trellis_explore"]);
  assert.ok(!tools.some(tool => tool.name === "trellis_explore"));
  const [entry] = explore;
  assert.ok(Buffer.byteLength(JSON.stringify(entry)) <= 3072);
  const text = JSON.stringify(entry.outputSchema);
  for (const keyword of ["$defs", "$ref", "oneOf", "anyOf", "allOf", "additionalProperties"]) {
    assert.ok(!text.includes(`"${keyword}"`), keyword);
  }
  const objects = { type: "array", items: { type: "object" } };
  assert.deepEqual(entry.outputSchema.properties.data, { type: "object", properties: {
    candidates: objects, omitted: objects, page: { type: "object" }, resolved: { type: ["null", "object"] }, sections: objects,
  } });
  assert.ok("basis" in entry.outputSchema.properties);
});

// `trellis mcp --tools preview` (#1744): Explore as `--tools explore` lists it, search, and show
// on Explore targets (#1869).
const preview = JSON.parse(readFileSync(new URL("./fixtures/mcp/preview-catalog.json", import.meta.url)));

test("the preview catalog is Explore, search and show, within its discovery budgets", () => {
  assert.ok(ListToolsResultSchema.safeParse({ tools: preview }).success);
  assert.deepEqual(preview.map(tool => tool.name), ["trellis_explore", "trellis_search", "trellis_show"]);
  assert.deepEqual(preview[0], explore[0]);
  assert.ok(![...tools, ...explore].some(tool => tool.name === "trellis_search"));
  assert.deepEqual(Object.keys(preview[1].outputSchema.properties.data.properties).sort(),
    ["completeness", "defaults", "exactName", "hits", "match", "searchIndex"]);
  const bytes = catalog => Buffer.byteLength(discovery("trellis", catalog));
  assert.ok(Buffer.byteLength(preview[1].description) <= 256);
  assert.ok(bytes([preview[1]]) - bytes([]) <= 1_000, `search is ${bytes([preview[1]]) - bytes([])} bytes`);
  assert.ok(bytes([preview[2]]) - bytes([]) <= 864, `show is ${bytes([preview[2]]) - bytes([])} bytes`);
  assert.ok(bytes(preview) <= 3_584, `preview discovery is ${bytes(preview)} bytes`);
});

test("find and declaration schemas require closed declaration roles", () => {
  for (const [toolName, pointer] of [
    ["trellis_find_symbols", SYMBOL],
    ["trellis_search_symbols", SEARCH_HIT],
    ["trellis_declaration", "/oneOf/0/properties/data/properties/declaration"],
  ]) {
    const definition = at(tools.find(tool => tool.name === toolName).outputSchema, pointer);
    assert.deepEqual(definition.properties.role.enum, ["test", "production"]);
    assert.ok(definition.required.includes("role"));
    assert.equal(definition.additionalProperties, false);
  }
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
  assert.equal(tools.length, 16);
  assert.ok(!tools.some(tool => tool.name === "trellis_propose_rules"));
});

// Draft 2020-12 is the advertised wire schema, rather than an SDK-only shape check.
const Ajv2020 = require("ajv/dist/2020.js").default;
const ajv = new Ajv2020({ strict: false });
const compileAt = (schema, pointer) => ajv.compile({ ...at(schema, pointer), $defs: schema.$defs });
const search = tools.find(tool => tool.name === "trellis_search_symbols");

test("Explore input defaults to compact and accepts only compact or full detail", () => {
  const schema = explore[0].inputSchema;
  assert.deepEqual(schema.properties.detail, { enum: ["compact", "full"], default: "compact" });
  const validate = ajv.compile(schema);
  const args = { schemaVersion: 1, target: "src/lib.rs" };
  assert.ok(validate(args));
  for (const detail of ["compact", "full"]) assert.ok(validate({ ...args, detail }));
  for (const detail of ["FULL", "", null, false, {}]) assert.ok(!validate({ ...args, detail }));
});

test("the opt-in sixteen-tool order and describe version are explicit", () => {
  assert.deepEqual(tools.map(tool => tool.name), [
    "trellis_workspace_describe", "trellis_find_symbols", "trellis_search_symbols",
    "trellis_declaration", "trellis_outgoing_calls", "trellis_incoming_calls",
    "trellis_read_source", "trellis_call_graph", "trellis_references", "trellis_rules_check",
    "trellis_rules_explain", "trellis_show", "trellis_endpoints", "trellis_rules_diff",
    "trellis_rules_for", "trellis_metrics",
  ]);
  const describe = tools[0].outputSchema.oneOf[0].properties.data.properties;
  assert.equal(describe.toolVersion.const, 87);
  assert.equal(search.inputSchema.additionalProperties, false);
  assert.equal(search.inputSchema.properties.limit.default, 10);
  assert.equal(search.inputSchema.properties.limit.maximum, 50);
  const findSymbol = at(tools[1].outputSchema, SYMBOL);
  const hit = at(search.outputSchema, SEARCH_HIT);
  const { rank, matchedBy, ...symbolFields } = hit.properties;
  assert.deepEqual(symbolFields, findSymbol.properties);
  assert.deepEqual(hit.required,
    [...findSymbol.required, "rank", "matchedBy"]);
});

test("ranked metrics success and every failure branch are explicit", () => {
  const { AjvJsonSchemaValidator } = require("@modelcontextprotocol/sdk/validation/ajv");
  const sdk = new AjvJsonSchemaValidator();
  const ranked = tools.find(tool => tool.name === "trellis_metrics");
  const validate = sdk.getValidator(ranked.outputSchema);
  const basis = { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 1 };
  const row = {
    sourceSetId: `source-set:v1:path-${"a".repeat(64)}`, language: "javascript", path: "a.js",
    sid: `sid:v1:${"a".repeat(32)}`, range: { start: 0, end: 12 }, name: null,
    kind: "anonymousFunction", role: "production", value: 0,
  };
  const success = {
    schemaVersion: 1, requestId: "r", workspace: "/w", catchingUp: false, evidenceBasis: basis,
    data: {
      metricsVersion: "metrics:v1", ...basis, scope: "revision", app: null, sourceSetId: null,
      path: null, role: "all", metric: "parameters", min: null, eligibleCount: 2,
      crossingCount: 1, declarations: [row], page: { offset: 0, nextOffset: null, total: 1 },
      partialFiles: [{ sourceSetId: row.sourceSetId, language: row.language, path: row.path,
        reason: "syntax_error", range: { start: 0, end: 12 }, subtrees: 1 }],
    },
    warnings: [{ code: "syntaxOnly", message: "Structural evidence", provenanceId: null }],
    partial: true, truncated: false, truncationReason: null,
  };
  assert.ok(validate(success).valid);
  for (const field of Object.keys(success.data)) {
    const bad = structuredClone(success);
    delete bad.data[field];
    assert.equal(validate(bad).valid, false, `missing data.${field}`);
  }
  for (const patch of [{ kind: "class" }, { value: -1 }, { value: 0.5 }, { extra: 1 },
    { language: "unknown" }, { range: { start: 0 } }, { name: 1 }]) {
    const bad = structuredClone(success);
    Object.assign(bad.data.declarations[0], patch);
    assert.equal(validate(bad).valid, false, JSON.stringify(patch));
  }
  const codes = ["invalid_request", "range_too_large", "unsupported_encoding", "revision_conflict",
    "index_not_ready", "not_found", "too_many_requests", "deadline_exceeded", "rebuild_in_progress",
    "root_changed", "store_unavailable", "checkout_capacity", "daemon_unavailable", "daemon_stopping",
    "outcome_unknown", "input_bounds_exceeded", "invalid_rules", "bounded_work", "response_too_large",
    "workspace_selection_failed", "building"];
  assert.deepEqual(ranked.outputSchema.oneOf.at(-1).properties.error.properties.code.enum, codes);
  for (const code of codes) {
    const failure = {
      schemaVersion: 1, requestId: "r", workspace: "/w", catchingUp: false,
      error: { code, message: "m", retryable: false, currentBasis: null, currentContentHash: null },
    };
    if (code === "building") Object.assign(failure.error, {
      retryable: true, currentBasis: basis, progress: { phase: "reading", completed: 0, total: 1 },
      retryAfterMs: 250,
    });
    assert.ok(validate(failure).valid, code);
    for (const field of ["code", "message", "retryable", "currentBasis", "currentContentHash"]) {
      const bad = structuredClone(failure);
      delete bad.error[field];
      assert.equal(validate(bad).valid, false, `${code} missing ${field}`);
    }
    const bad = structuredClone(failure);
    bad.error.diagnostic = { path: "repo text" };
    assert.equal(validate(bad).valid, false, `${code} diagnostic`);
    delete bad.error.diagnostic;
    bad.error.progress = null;
    if (code !== "building") assert.equal(validate(bad).valid, false, `${code} progress`);
    else {
      assert.ok(validate(bad).valid);
      delete bad.error.retryAfterMs;
      assert.equal(validate(bad).valid, false, "building requires retryAfterMs");
    }
  }
  for (const code of ["rules_not_found", "cancelled", "other"]) {
    assert.equal(validate({
      schemaVersion: 1, requestId: "r",
      error: { code, message: "m", retryable: false, currentBasis: null, currentContentHash: null },
    }).valid, false, code);
  }
});

test("ranked metrics selectors and numeric schema are closed", () => {
  const input = ajv.compile(tools.find(tool => tool.name === "trellis_metrics").inputSchema);
  const base = { schemaVersion: 1, metric: "loc" };
  const sourceSetId = `source-set:v1:path-${"a".repeat(64)}`;
  for (const extra of [{}, { app: "web" }, { min: 0, limit: 50, offset: 9007199254740991 },
    ...["", "src", ".hidden/lib"].map(path => ({ scope: "directory", sourceSetId, path }))])
    assert.ok(input({ ...base, ...extra }), JSON.stringify(input.errors));
  for (const extra of [{ scope: "file" }, { scope: "directory" }, { sourceSetId }, { path: "" },
    { scope: "directory", sourceSetId, path: "", app: "web" },
    ...["/src", "a/../b", "a//b", "a/", "a\\b", "a:b"].map(path => ({ scope: "directory", sourceSetId, path })),
    { min: -1 }, { min: 0.1 }, { min: 9007199254740992 }, { limit: 0 }, { limit: 51 },
    { offset: null }, { role: "any" }, { aggregate: "sum" }])
    assert.equal(input({ ...base, ...extra }), false, JSON.stringify(extra));
  for (const field of Object.keys(tools.find(tool => tool.name === "trellis_metrics").inputSchema.properties))
    assert.equal(input({ ...base, [field]: null }), false, field);
});

test("declaration advertises a boolean body opt-in and has a closed body schema", () => {
  const declaration = tools.find(tool => tool.name === "trellis_declaration");
  const compact = envelopes.find(tool => tool.name === declaration.name);
  const args = ajv.compile(declaration.inputSchema);
  const base = {schemaVersion: 1, lookupKey: "src/lib.rs::run"};
  assert.ok(args(base));
  assert.ok(args({...base, includeBody: true}));
  assert.ok(args({...base, includeBody: false}));
  assert.equal(args({...base, includeBody: "true"}), false);
  // #1698: the advertised `data` names `body`, coarsely; the full schema describes it.
  assert.deepEqual(compact.outputSchema.properties.data.properties.body, {type: "object"});
  const full = declaration.outputSchema;
  const body = ajv.compile({...full.oneOf[0].properties.data.properties.body, $defs: full.$defs});
  assert.ok(body({text: "", truncated: true, omittedLines: 1}));
  assert.equal(body({text: "", truncated: true}), false);
  assert.equal(body({text: "", truncated: true, omittedLines: 1, extra: true}), false);
});

test("describe configuration is optional, closed, and separate from query readiness", () => {
  const validate = compileAt(tools[0].outputSchema, SEARCH_INDEX);
  const availability = { backend: "cpu", unavailableReason: "model_not_configured" };
  const configuration = {
    configFile: "/home/test/.config/trellis/config.toml", modelsDir: "/home/test/models",
    modelName: "voyageai/voyage-4-nano", modelRevision: "reviewed-revision",
    modelPath: "/home/test/models/voyageai/voyage-4-nano/reviewed-revision", backend: "auto",
    sources: { modelsDir: "default", model: "config_file", backend: "environment" },
  };
  assert.ok(validate(availability), JSON.stringify(validate.errors));
  assert.ok(validate({ ...availability, configuration }), JSON.stringify(validate.errors));
  assert.ok(validate({ ...availability, configuration: { ...configuration, modelPath: null } }));
  for (const field of Object.keys(configuration)) {
    const incomplete = { ...configuration };
    delete incomplete[field];
    assert.equal(validate({ ...availability, configuration: incomplete }), false, field);
  }
  for (const invalid of [
    null,
    { ...configuration, extra: true },
    { ...configuration, backend: "gpu" },
    { ...configuration, modelPath: 7 },
    { ...configuration, sources: { ...configuration.sources, model: "other" } },
    { ...configuration, sources: { ...configuration.sources, extra: "default" } },
    { ...configuration, sources: { model: "default", backend: "default" } },
  ]) {
    assert.equal(validate({ ...availability, configuration: invalid }), false);
  }
  const validateReadiness = compileAt(search.outputSchema, SEARCH_INDEX);
  const readiness = { state: "unavailable", modelId: null, modelName: null, backend: "cpu",
    declarations: 1, embedded: 0, lexical: "complete", unavailableReason: "model_not_configured" };
  assert.ok(validateReadiness(readiness), JSON.stringify(validateReadiness.errors));
  assert.equal(validateReadiness({ ...readiness, configuration }), false);
});

test("native coverage labels do not claim the selected semantic tier", () => {
  const scope = "/properties/data/properties/scopeCoverage/items";
  const languageStatus = {
    trellis_workspace_describe: "/oneOf/0/properties/data/properties/languages/items",
    trellis_find_symbols: `/oneOf/0${scope}`, trellis_search_symbols: `/oneOf/0${scope}`,
    trellis_declaration: `/oneOf/1${scope}`, trellis_outgoing_calls: `/oneOf/1${scope}`,
    trellis_incoming_calls: "/$defs/LanguageStatus", trellis_call_graph: `/oneOf/1${scope}`,
  };
  for (const tool of tools) {
    if (!(tool.name in languageStatus)) continue;
    const validate = compileAt(tool.outputSchema, languageStatus[tool.name]);
    const coverage = { selected: 2, complete: 1, partial: 1, failed: 0, unselected: 0 };
    const documentStatus = { olderBasis: 3, catchingUp: 1, needsReimport: 0 };
    const opaqueSkips = { macroInvocation: 9, attributeItem: 2, macroDefinition: 0, other: 1 };
    const sites = { bound: 90, unresolved: 3, noEvidence: 7, opaqueSkips, producerCalls: 5 };
    const semantic = { available: true, producerId: "rust-analyzer", freshness: "fresh",
      coverage, note: null, reimport: null, documentStatus, sites };
    if (tool.name === "trellis_workspace_describe") semantic.partialReasons = null;
    const status = { language: "rust", nativeCoverageTier: "syntax", coverage, semantic };
    assert.ok(validate(status), `${tool.name}: ${JSON.stringify(validate.errors)}`);
    assert.equal(validate({ ...status, nativeCoverageTier: "semantic" }), false, tool.name);
    const { nativeCoverageTier, ...legacy } = status;
    assert.equal(validate({ ...legacy, evidenceTier: "syntax" }), false, tool.name);
    assert.equal(validate({ ...status, evidenceTier: "syntax" }), false, tool.name);
    const reimport = { state: "needsReimport", reason: "producer profile pin changed" };
    assert.ok(validate({ ...status, semantic: { ...semantic, reimport } }), tool.name);
    const { reimport: _, ...missing } = semantic;
    assert.equal(validate({ ...status, semantic: missing }), false, tool.name);
    // #930: per-status counts replace the #620 per-document list; both are closed.
    const { documentStatus: __, ...uncounted } = semantic;
    assert.equal(validate({ ...status, semantic: { ...uncounted, documents: [] } }), false, tool.name);
    for (const invalid of [{ olderBasis: 3, catchingUp: 1 }, { ...documentStatus, current: 0 },
      { ...documentStatus, olderBasis: -1 }, { ...documentStatus, catchingUp: "1" }]) {
      assert.equal(validate({ ...status, semantic: { ...semantic, documentStatus: invalid } }), false, tool.name);
    }
    for (const invalid of [{ state: "fresh", reason: "changed" }, { state: "needsReimport" },
      { ...reimport, extra: true }, { ...reimport, reason: "" }]) {
      assert.equal(validate({ ...status, semantic: { ...semantic, reimport: invalid } }), false, tool.name);
    }
    // #1637: the site summary is required and closed, with counts by gap kind.
    const { sites: ___, ...unsited } = semantic;
    assert.equal(validate({ ...status, semantic: unsited }), false, tool.name);
    const { noEvidence: ____, ...short } = sites;
    for (const invalid of [short, { ...sites, total: 100 }, { ...sites, bound: -1 },
      { ...sites, producerCalls: undefined }, { ...sites, producerCalls: -1 },
      { ...sites, opaqueSkips: { ...opaqueSkips, other: "1" } },
      { ...sites, opaqueSkips: { ...opaqueSkips, procMacro: 0 } }]) {
      assert.equal(validate({ ...status, semantic: { ...semantic, sites: invalid } }), false, tool.name);
    }
  }
  // The field rename must not rewrite item-level evidence semantics.
  assert.deepEqual(at(tools[1].outputSchema, SYMBOL).properties.evidenceTier,
    { const: "syntax" });
  assert.deepEqual(at(tools[4].outputSchema, CALL_ITEM).properties.evidenceTier.enum,
    ["syntax", "semantic"]);
});

// #1700: call lists page with `offset`; compact rows are Explore's slim call rows, with the
// page's shared values in `data.defaults`.
test("call lists accept offset and validate slim compact rows and the page", () => {
  for (const name of ["trellis_incoming_calls", "trellis_outgoing_calls"]) {
    const tool = tools.find(tool => tool.name === name);
    const input = ajv.compile(tool.inputSchema);
    const valid = { schemaVersion: 1, lookupKey: "src/a.rs::f" };
    assert.ok(input({ ...valid, offset: 0, limit: 50 }), JSON.stringify(input.errors));
    for (const offset of [-1, 1.5, "50", null]) assert.equal(input({ ...valid, offset }), false, `${name} ${offset}`);
    const data = tool.outputSchema.oneOf[0].properties.data;
    const items = data.properties[name === "trellis_incoming_calls" ? "callers" : "calls"];
    const item = ajv.compile({ $defs: tool.outputSchema.$defs, ...items.items });
    const slim = { path: "src/b.rs", line: 4, calleeText: "f", disposition: "resolved" };
    if (name === "trellis_incoming_calls") Object.assign(slim, { callerLookupKey: "src/b.rs::g", bindingMatch: "boundHere" });
    assert.ok(item(slim), JSON.stringify(item.errors));
    assert.ok(item({ ...slim, target: { kind: "internal", syntaxId: `sid:v1:${"c".repeat(32)}`, path: "src/c.rs" } }),
      JSON.stringify(item.errors));
    assert.equal(item({ ...slim, callId: `occ:v2:${"b".repeat(32)}` }), false);
    assert.equal(item({ ...slim, target: { kind: "internal", syntaxId: `sid:v1:${"c".repeat(32)}` } }), false);
    // #1790: the first native call may carry the answer's status, scoped to native calls,
    // with no cursor; the page is a cursor only.
    const list = { scope: "nativeCalls", status: "partial", gapDocuments: 27 };
    assert.ok(item({ ...slim, list }), JSON.stringify(item.errors));
    // #1795: only incoming calls may be `textual`.
    const textual = { ...list, status: "textual" };
    if (name === "trellis_incoming_calls") assert.ok(item({ ...slim, list: textual }), JSON.stringify(item.errors));
    for (const invalid of [{ ...list, nextOffset: 50 }, (({ scope, ...rest }) => rest)(list),
      { ...list, scope: "calls" }, (({ gapDocuments, ...rest }) => rest)(list),
      ...(name === "trellis_incoming_calls" ? [{ ...list, status: "textual-ish" }] : [textual])]) {
      assert.equal(item({ ...slim, list: invalid }), false, JSON.stringify(invalid));
    }
    const page = ajv.compile({ $defs: tool.outputSchema.$defs, ...data.properties.page });
    assert.ok(page({ offset: 50, nextOffset: null }), JSON.stringify(page.errors));
    const completeness = { status: "complete", truncated: false, boundSites: 3, unprovenSites: 0, gapDocuments: 0 };
    assert.equal(page({ offset: 50, nextOffset: null, completeness }), false);
    const expectedBasis = { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 7 };
    assert.ok(page({ offset: 0, nextOffset: 50,
      nextCall: { tool: name, arguments: { ...valid, offset: 50, expectedBasis } } }), JSON.stringify(page.errors));
    assert.equal(page({ offset: 0, nextOffset: 50,
      nextCall: { tool: name, arguments: { ...valid, offset: 50 } } }), false);
    assert.equal(page({ offset: 0, nextOffset: 50,
      nextCall: { tool: name, arguments: { ...valid, offset: 50, expectedBasis, view: "x" } } }), false);
    assert.equal(page({ offset: 0 }), false);
    assert.equal(page({ offset: 0, nextOffset: 50,
      nextCall: { tool: "trellis_call_graph", arguments: {} } }), false);
    assert.ok(data.required.includes("page") && !data.required.includes("documents"), name);
    const defaults = ajv.compile({ $defs: tool.outputSchema.$defs, ...data.properties.defaults });
    assert.ok(defaults({ freshness: "fresh", evidenceTier: "semantic", language: "rust" }), JSON.stringify(defaults.errors));
    assert.equal(defaults({ callId: "x" }), false);
  }
});

test("search accepts only its closed public input", () => {
  const validate = ajv.compile(search.inputSchema);
  const valid = { schemaVersion: 1, query: "  measured query  " };
  assert.ok(validate(valid), JSON.stringify(validate.errors));
  assert.ok(validate({ ...valid, query: "x".repeat(1024), limit: 50 }));
  for (const query of ["", "x".repeat(1025), null, 1]) {
    assert.equal(validate({ ...valid, query }), false);
  }
  for (const field of ["filter", "filters", "backend", "score", "scores", "debug", "cursor", "index", "view"]) {
    assert.equal(validate({ ...valid, [field]: true }), false, field);
  }
  for (const limit of [0, 51, -1, 1.5, null, "10"]) {
    assert.equal(validate({ ...valid, limit }), false);
  }
});

test("search status and rank membership definitions are closed", () => {
  const validateStatus = compileAt(search.outputSchema, SEARCH_INDEX);
  const status = { state: "unavailable", modelId: null, modelName: null, backend: null,
    declarations: 3, embedded: 0, lexical: "complete", unavailableReason: null };
  for (const backend of [null, "cpu", "metal"]) {
    assert.ok(validateStatus({ ...status, backend }), JSON.stringify(validateStatus.errors));
  }
  assert.ok(validateStatus({ ...status, unavailableReason: "vector_budget_exceeded" }));
  assert.equal(validateStatus({ ...status, unavailableReason: "other" }), false);
  assert.equal(validateStatus({ ...status, backend: "auto" }), false);
  assert.equal(validateStatus({ ...status, score: 1 }), false);
  for (const field of Object.keys(status)) {
    const missing = { ...status };
    delete missing[field];
    assert.equal(validateStatus(missing), false, field);
  }
  const hit = at(search.outputSchema, SEARCH_HIT);
  const validateArms = ajv.compile(hit.properties.matchedBy);
  for (const arms of [["lexical"], ["vector"], ["lexical", "vector"]]) {
    assert.ok(validateArms(arms));
  }
  for (const arms of [[], ["vector", "lexical"], ["lexical", "lexical"], ["other"]]) {
    assert.equal(validateArms(arms), false);
  }
  const validateRank = ajv.compile(hit.properties.rank);
  assert.ok(validateRank(1));
  for (const rank of [0, -1, 1.5, null]) assert.equal(validateRank(rank), false);
});

test("call graph accepts only its closed, unclamped public input", () => {
  const graph = tools.find(tool => tool.name === "trellis_call_graph");
  const validate = ajv.compile(graph.inputSchema);
  const valid = { schemaVersion: 1, symbolId: `sid:v1:${"a".repeat(32)}` };
  assert.ok(validate(valid), JSON.stringify(validate.errors));
  assert.ok(validate({ ...valid, depth: 0, maxNodes: 1, maxCalls: 0 }));
  assert.ok(validate({ ...valid, depth: 5, maxNodes: 150, maxCalls: 500, semanticProducerId: null }));
  assert.ok(validate({ ...valid, semanticProducerId: "scip-typescript" }));
  assert.equal(graph.inputSchema.properties.direction.default, "callees");
  for (const direction of ["callees", "callers"]) assert.ok(validate({ ...valid, direction }));
  for (const direction of [null, "incoming", 1]) assert.equal(validate({ ...valid, direction }), false);
  assert.match(graph.description, /what reaches X within N calls/);
  for (const depth of [6, -1, 1.5, null, "2"]) assert.equal(validate({ ...valid, depth }), false, `depth ${depth}`);
  for (const maxNodes of [0, 151, 1.5, null, "2"]) assert.equal(validate({ ...valid, maxNodes }), false, `maxNodes ${maxNodes}`);
  for (const maxCalls of [-1, 501, 1.5, null, "2"]) assert.equal(validate({ ...valid, maxCalls }), false, `maxCalls ${maxCalls}`);
  for (const semanticProducerId of ["", 1, true]) assert.equal(validate({ ...valid, semanticProducerId }), false);
  for (const field of ["limit", "view", "revisionId", "sourceSetId", "cursor", "unknown"]) {
    assert.equal(validate({ ...valid, [field]: 1 }), false, field);
  }
  assert.equal(validate({ schemaVersion: 1 }), false);
  assert.equal(validate({ ...valid, symbolId: "sid:v1:ABC" }), false);
  assert.equal(graph.inputSchema.properties.depth.default, 2);
  // #665: defaults sized to the response; compact:true has its own larger defaults.
  assert.equal(graph.inputSchema.properties.maxNodes.default, 8);
  assert.equal(graph.inputSchema.properties.maxCalls.default, 10);
  assert.equal(graph.inputSchema.properties.compact.default, false);
  assert.ok(validate({ ...valid, compact: true }));
  for (const compact of [null, 1, "true"]) assert.equal(validate({ ...valid, compact }), false);
});

test("outgoing calls accept a closed includeExternal; incoming calls do not", () => {
  const valid = { schemaVersion: 1, symbolId: `sid:v1:${"a".repeat(32)}` };
  const outgoing = ajv.compile(tools.find(tool => tool.name === "trellis_outgoing_calls").inputSchema);
  const incoming = ajv.compile(tools.find(tool => tool.name === "trellis_incoming_calls").inputSchema);
  for (const includeExternal of [true, false]) {
    assert.ok(outgoing({ ...valid, compact: true, includeExternal }));
  }
  for (const includeExternal of [null, 1, "true"]) assert.equal(outgoing({ ...valid, includeExternal }), false);
  assert.equal(incoming({ ...valid, includeExternal: true }), false);
});

// #944: a compact outgoing call has no site label or name hints, and compact incoming
// scope rows may be fewer than five but never none; the full shapes still validate.
test("compact call items drop hints and labels; compact incoming keeps at least one scope row", () => {
  const outgoing = tools.find(tool => tool.name === "trellis_outgoing_calls").outputSchema;
  const item = compileAt(outgoing, CALL_ITEM);
  const compact = {
    callId: `occ:v2:${"b".repeat(32)}`, ownerSyntaxId: `sid:v1:${"a".repeat(32)}`, ordinal: 0, doc: 0,
    lines: { start: 3, end: 3 }, range: { start: 40, end: 50 }, calleeRange: { start: 40, end: 43 },
    calleeText: "new", calleeTextTruncated: false, disposition: "unresolved", targetId: null,
    boundaryReason: "missingEvidence", evidenceTier: "syntax", freshness: "fresh", staleBecause: [],
    projection: null, historicalFreshness: null,
  };
  assert.ok(item(compact), JSON.stringify(item.errors));
  const full = { ...compact, binding: null, semanticBasisRef: null, displayKey: "src/a.rs#run@byte:40:new",
    nativeCandidates: { items: [], omitted: 3, complete: false } };
  assert.ok(item(full), JSON.stringify(item.errors));
  assert.equal(item({ ...compact, nativeCandidates: { items: [], omitted: 3, complete: true } }), false);
  for (const name of ["callId", "lines", "calleeText", "disposition"]) {
    const { [name]: _, ...missing } = compact;
    assert.equal(item(missing), false, name);
  }
  const incoming = tools.find(tool => tool.name === "trellis_incoming_calls").outputSchema;
  const scope = ajv.compile({ $defs: incoming.$defs,
    ...incoming.oneOf[0].properties.data.properties.scopeCoverage });
  const counts = { selected: 2, complete: 2, partial: 0, failed: 0, unselected: 0 };
  const row = (language) => ({ language, nativeCoverageTier: "syntax", coverage: counts,
    semantic: { available: false, producerId: null, freshness: "unavailable", coverage: counts, note: null,
      reimport: null, documentStatus: { olderBasis: 0, catchingUp: 0, needsReimport: 0 },
      sites: { bound: 0, unresolved: 0, noEvidence: 4,
        opaqueSkips: { macroInvocation: 0, attributeItem: 0, macroDefinition: 0, other: 0 },
        producerCalls: 0 } } });
  const languages = ["java", "rust", "python", "javascript", "typescript"];
  assert.ok(scope([row("javascript")]), JSON.stringify(scope.errors));
  assert.ok(scope(languages.map(row)), JSON.stringify(scope.errors));
  assert.equal(scope([]), false);
  assert.equal(scope([...languages, "rust"].map(row)), false);
  // The lookup-candidates answer keeps its five rows.
  const alternatives = ajv.compile({ $defs: incoming.$defs,
    ...incoming.oneOf[1].properties.data.properties.scopeCoverage });
  assert.equal(alternatives([row("javascript")]), false);
});

// #818: the advertised input schema admits exactly the per-view argument shapes the server does.
test("trellis_show input admits one target per view, and its outcomes are closed", () => {
  const show = tools.find(tool => tool.name === "trellis_show");
  assert.deepEqual(show.annotations, { destructiveHint: false, idempotentHint: false, openWorldHint: false, readOnlyHint: true });
  const input = ajv.compile(show.inputSchema);
  const sid = `sid:v1:${"a".repeat(32)}`;
  for (const ok of [
    { schemaVersion: 1, view: "sequence", symbolId: sid },
    { schemaVersion: 1, view: "class", lookupKey: "src/a.rs::A" },
    { schemaVersion: 1, view: "source", path: "src/a.rs", line: 1, workspace: "/repo" },
  ]) assert.ok(input(ok), JSON.stringify([ok, input.errors]));
  for (const bad of [
    { schemaVersion: 1, view: "sequence" },
    { schemaVersion: 1, view: "sequence", symbolId: sid, lookupKey: "k" },
    { schemaVersion: 1, view: "class", symbolId: sid, line: 2 },
    { schemaVersion: 1, view: "source", path: "src/a.rs" },
    { schemaVersion: 1, view: "source", path: "src/a.rs", line: 0 },
    { schemaVersion: 1, view: "source", path: "src/a.rs", line: 1, symbolId: sid },
    { schemaVersion: 1, view: "architecture", symbolId: sid },
    { schemaVersion: 1, view: "sequence", symbolId: sid, other: true },
  ]) assert.ok(!input(bad), JSON.stringify(bad));
  const output = ajv.compile(show.outputSchema);
  const envelope = (data) => ({ schemaVersion: 1, requestId: 1, workspace: "/repo", catchingUp: false,
    evidenceBasis: { indexGeneration: "12345678-1234-4123-8123-123456789abc", indexRevision: 1 },
    data: { view: "sequence", message: "m", ...data }, warnings: [], partial: false, truncated: false, truncationReason: null });
  assert.ok(output(envelope({ outcome: "recorded", generation: 7 })), JSON.stringify(output.errors));
  for (const outcome of ["no_viewer", "not_found", "stale", "invalid"]) assert.ok(output(envelope({ outcome, generation: null })), outcome);
  assert.ok(!output(envelope({ outcome: "recorded", generation: null })), "recorded carries its generation");
  assert.ok(!output(envelope({ outcome: "stale", generation: 7 })), "only recorded has a generation");
  assert.ok(!output(envelope({ outcome: "partial", generation: null })));
  // #979: a request recorded for the viewers is `recorded`, not `shown`.
  assert.ok(!output(envelope({ outcome: "shown", generation: 7 })), "shown is not an outcome");
});

// #798: the building error of each architecture tool, and of find, search and the call graph
// (their `app` filter, #1278), takes exactly the ratified shape, with the admitted basis and a
// null content hash.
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
  for (const name of ["trellis_references", "trellis_rules_check", "trellis_rules_explain",
    "trellis_find_symbols", "trellis_search_symbols", "trellis_call_graph"]) {
    const validate = ajv.compile(tools.find((tool) => tool.name === name).outputSchema);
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

// #780: describe's opt-in coverage document request and page are closed.
test("describe coverage documents are an opt-in closed request and page", () => {
  const describe = tools[0];
  const input = ajv.compile(describe.inputSchema);
  for (const coverageDocuments of [{}, { language: "rust" }, { language: "typescript", limit: 50, offset: 7 }]) {
    assert.ok(input({ schemaVersion: 1, coverageDocuments }), JSON.stringify(input.errors));
  }
  for (const coverageDocuments of [null, true, { language: "go" }, { limit: 0 }, { limit: 51 },
    { offset: -1 }, { state: "failed" }]) {
    assert.equal(input({ schemaVersion: 1, coverageDocuments }), false, JSON.stringify(coverageDocuments));
  }
  const data = describe.outputSchema.oneOf[0].properties.data;
  assert.ok(!data.required.includes("coverageDocuments"));
  const page = ajv.compile({ $schema: describe.outputSchema.$schema, $defs: describe.outputSchema.$defs,
    ...data.properties.coverageDocuments });
  const item = { language: "rust", path: "src/b.rs", state: "failed", reasons: ["notInProducerOutput"] };
  const valid = { items: [item, { ...item, state: "partial", reasons: ["nativeGaps", "capped"] }],
    page: { offset: 0, nextOffset: null, total: 2 } };
  assert.ok(page(valid), JSON.stringify(page.errors));
  for (const invalid of [
    { ...valid, items: [{ ...item, state: "complete" }] },
    { ...valid, items: [{ ...item, reasons: [] }] },
    { ...valid, items: [{ ...item, reasons: ["excluded_failed_by_producer"] }] },
    { ...valid, items: [{ ...item, diagnostic: "x" }] },
    { items: [] },
  ]) assert.equal(page(invalid), false, JSON.stringify(invalid));
});

// #775: references groupBy is closed, depth is bounded, and group rows are closed.
test("references groupBy input and group rows are closed", () => {
  const references = tools.find(tool => tool.name === "trellis_references");
  const input = ajv.compile(references.inputSchema);
  for (const ok of [{ groupBy: "file" }, { groupBy: "directory", depth: 1 }, { groupBy: "package", limit: 50 }]) {
    assert.ok(input({ schemaVersion: 1, ...ok }), JSON.stringify(input.errors));
  }
  for (const bad of [{ groupBy: "module" }, { groupBy: null }, { groupBy: "directory", depth: 0 },
    { groupBy: "directory", depth: 33 }, { groupBy: "directory", depth: "2" }]) {
    assert.equal(input({ schemaVersion: 1, ...bad }), false, JSON.stringify(bad));
  }
  const data = references.outputSchema.oneOf[0].properties.data;
  assert.ok(data.required.includes("groups") && data.required.includes("groupBy"));
  const rows = ajv.compile({ $schema: references.outputSchema.$schema, $defs: references.outputSchema.$defs,
    ...data.properties.groups });
  const serde = { kind: "externalPackage", sourceSetId: "s", language: "rust", package: "serde", standardLibrary: false };
  const row = { source: "src/app", target: "src/lib", sites: 3, production: 2, test: 1 };
  assert.ok(rows([row, { ...row, target: serde }, { ...row, target: null }]), JSON.stringify(rows.errors));
  for (const invalid of [{ ...row, target: { ...serde, extra: 1 } }, { ...row, kindCounts: {} },
    (({ test, ...rest }) => rest)(row)]) {
    assert.equal(rows([invalid]), false, JSON.stringify(invalid));
  }
  // #1790: the first row of each paged array may carry the answer's status, unscoped and with
  // no cursor; the page is a cursor only.
  const list = { status: "partial", gapDocuments: 1 };
  assert.ok(rows([{ ...row, list }]), JSON.stringify(rows.errors));
  for (const invalid of [{ ...list, scope: "nativeCalls" }, { ...list, nextOffset: 5 },
    (({ status, ...rest }) => rest)(list)]) {
    assert.equal(rows([{ ...row, list: invalid }]), false, JSON.stringify(invalid));
  }
  assert.ok(!data.properties.page.required.includes("completeness"));
  const page = ajv.compile({ $schema: references.outputSchema.$schema, $defs: references.outputSchema.$defs,
    ...data.properties.page });
  assert.ok(page({ offset: 0, nextOffset: 5, total: 9 }), JSON.stringify(page.errors));
  const completeness = { status: "partial", truncated: false, boundSites: 4, unprovenSites: 1, gapDocuments: 0 };
  assert.equal(page({ offset: 0, nextOffset: 5, total: 9, completeness }), false);
});

// #864: each tool advertises one closed `Failure` envelope. It accepts every failure the
// contract defines and rejects what no tool emits: an unknown code or field, a half-attributed
// workspace, an attempted workspace or reason beside an answering workspace, a malformed
// attempted workspace, and (on the architecture tools) a building error without its exact
// #798 shape. The oracle below restates that shape from the contract, independently of the
// catalog, and runs through the SDK's own validator.
test("each tool's one failure schema accepts exactly the #864 failure shape", () => {
  const { AjvJsonSchemaValidator } = require("@modelcontextprotocol/sdk/validation/ajv");
  const sdk = new AjvJsonSchemaValidator();
  const basis = { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 7 };
  const resolved = ["invalid_request", "range_too_large", "unsupported_encoding", "revision_conflict",
    "index_not_ready", "not_found", "too_many_requests", "deadline_exceeded", "rebuild_in_progress",
    "root_changed", "store_unavailable", "checkout_capacity", "daemon_unavailable", "daemon_stopping", "outcome_unknown",
    "input_bounds_exceeded"];
  const reasons = ["not_absolute", "not_checkout", "identity_changed", "unavailable"];
  const architecture = ["trellis_references", "trellis_rules_check", "trellis_rules_explain",
    "trellis_endpoints", "trellis_rules_diff"];
  // #851: an `app` filter of these fails as the rules check does, and answers `building`
  // while the core builds (#1278).
  const appFiltered = ["trellis_find_symbols", "trellis_search_symbols", "trellis_call_graph", "trellis_metrics"];
  // #1376: rules_for fails as the rules tools do, but reads no core, so never `building`.
  const rulesFor = ["trellis_rules_for"];
  // #1690: a call list's producer reference read past the site bound is `bounded_work`.
  const referencePaged = ["trellis_incoming_calls", "trellis_outgoing_calls"];
  // #930: every tool may answer `response_too_large` for a finished answer over the cap.
  const codesOf = (name) => [...resolved,
    ...(architecture.includes(name) || rulesFor.includes(name)
      ? ["invalid_rules", "rules_not_found", "bounded_work"]
      : appFiltered.includes(name) ? ["invalid_rules", "bounded_work"]
        : referencePaged.includes(name) ? ["bounded_work"] : []),
    "response_too_large", "workspace_selection_failed",
    ...(architecture.includes(name) || appFiltered.includes(name) ? ["building"] : [])];
  const keys = (object, allowed) => Object.keys(object).every((key) => allowed.includes(key));
  const common = ["code", "message", "retryable", "currentBasis", "currentContentHash"];
  const attemptedOk = (value) => value !== null && typeof value === "object" && !Array.isArray(value)
    && keys(value, ["kind", "value", "utf8Bytes", "truncated", "jsonType"])
    && ["path", "invalid_type"].includes(value.kind);
  const expected = (name, failure) => {
    const { error } = failure;
    if (!keys(failure, ["schemaVersion", "requestId", "error", "workspace", "catchingUp"])) return false;
    if (("workspace" in failure) !== ("catchingUp" in failure)) return false;
    if (!common.every((key) => key in error) || typeof error.message !== "string") return false;
    if (typeof error.retryable !== "boolean") return false;
    if (!codesOf(name).includes(error.code)) return false;
    const building = architecture.includes(name) || appFiltered.includes(name)
      ? ["progress", "retryAfterMs"] : [];
    if (!keys(error, [...common, "attemptedWorkspace", "reason", ...building])) return false;
    if ("reason" in error && !reasons.includes(error.reason)) return false;
    if ("attemptedWorkspace" in error && !attemptedOk(error.attemptedWorkspace)) return false;
    if ("workspace" in failure && ("attemptedWorkspace" in error || "reason" in error)) return false;
    if (error.code === "building")
      return "progress" in error && "retryAfterMs" in error && error.retryable === true
        && error.currentBasis !== null && error.currentContentHash === null;
    return !("progress" in error) && !("retryAfterMs" in error);
  };
  const failures = [];
  for (const code of [...resolved, "workspace_selection_failed", "building", "invalid_rules",
    "rules_not_found", "bounded_work", "response_too_large", "bogus"])
    for (const retryable of [true, false])
      for (const reason of [undefined, "unavailable", "different_repository"])
        for (const attemptedWorkspace of [undefined, { kind: "invalid_type", jsonType: "array" }, { kind: "other" }])
          for (const currentBasis of [null, basis])
            for (const extra of [{}, { progress: null, retryAfterMs: 250 }, { progress: null }, { junk: 1 }])
              for (const workspace of [[], ["workspace", "catchingUp"], ["workspace"], ["catchingUp"]]) {
                const error = { code, message: "m", retryable, currentBasis, currentContentHash: null, ...extra };
                if (reason !== undefined) error.reason = reason;
                if (attemptedWorkspace !== undefined) error.attemptedWorkspace = attemptedWorkspace;
                const failure = { schemaVersion: 1, requestId: "r", error };
                if (workspace.includes("workspace")) failure.workspace = "/w";
                if (workspace.includes("catchingUp")) failure.catchingUp = false;
                failures.push(failure);
              }
  let accepted = 0;
  for (const tool of tools) {
    const validate = sdk.getValidator(tool.outputSchema);
    for (const failure of failures) {
      const want = expected(tool.name, failure);
      accepted += want;
      assert.equal(validate(failure).valid, want, `${tool.name} ${JSON.stringify(failure)}`);
    }
    // The root keeps one failure branch, last, and the old per-shape definitions are gone.
    // #1645: the one `Failure` is written in place there.
    assert.deepEqual(tool.outputSchema.oneOf.at(-1).required, ["schemaVersion", "requestId", "error"], tool.name);
    for (const gone of ["Failure", "NoWorkspaceFailure", "AttemptedWorkspace", "ResolvedFailureCode",
      "BuildingError", "LocatedRuleError"])
      assert.ok(!(gone in tool.outputSchema.$defs), `${tool.name} ${gone}`);
  }
  assert.ok(accepted > 2000, `${accepted} accepted failures`);
});

// #851: the `app` filter is one bounded string on exactly the tools that take it.
test("the app filter is a closed string on references, check, find, search, the call graph and endpoints", () => {
  const sid = `sid:v1:${"a".repeat(32)}`;
  const base = {
    trellis_references: {}, trellis_rules_check: {}, trellis_endpoints: {},
    trellis_metrics: { metric: "cognitive" },
    trellis_find_symbols: { query: "a" }, trellis_search_symbols: { query: "a" },
    trellis_call_graph: { symbolId: sid },
  };
  for (const tool of tools) {
    const input = ajv.compile(tool.inputSchema);
    const args = base[tool.name];
    if (!args) {
      assert.ok(!("app" in tool.inputSchema.properties), tool.name);
      continue;
    }
    for (const app of ["web", "web/package.json", "a".repeat(4096)])
      assert.ok(input({ schemaVersion: 1, ...args, app }), `${tool.name} ${JSON.stringify(input.errors)}`);
    for (const app of ["", "a".repeat(4097), 7, null])
      assert.equal(input({ schemaVersion: 1, ...args, app }), false, `${tool.name} ${JSON.stringify(app)}`);
  }
});

// #851: describe's apps are a closed inventory, required on every answer.
test("describe apps are a closed, required inventory", () => {
  const describe = tools[0];
  const data = describe.outputSchema.oneOf[0].properties.data;
  assert.ok(data.required.includes("apps"));
  const apps = ajv.compile({ $defs: describe.outputSchema.$defs, ...data.properties.apps });
  const app = { name: "web", source: "manifest", kind: "npm", manifest: "web/package.json", roots: ["web"],
    entries: [], languages: ["javascript"], fileCount: 2 };
  const authored = { ...app, name: "console", source: "override", kind: null, manifest: null, roots: ["admin"] };
  for (const ok of [
    { state: "ready", items: [authored, app], noApp: { fileCount: 0 } },
    { state: "building", items: [], noApp: null },
    { state: "invalidRules", items: [], noApp: null },
    { state: "unavailable", items: [], noApp: null },
    // #854: runnable Maven and Gradle modules.
    { state: "ready", items: [{ ...app, kind: "maven" }, { ...app, kind: "gradle" }], noApp: null },
  ]) assert.ok(apps(ok), JSON.stringify(apps.errors));
  for (const bad of [
    { state: "partial", items: [], noApp: null },
    { state: "ready", items: [{ ...app, kind: "sbt" }], noApp: null },
    { state: "ready", items: [{ ...app, languages: ["go"] }], noApp: null },
    { state: "ready", items: [{ ...app, extra: 1 }], noApp: null },
    { state: "ready", items: [(({ fileCount, ...rest }) => rest)(app)], noApp: null },
    { state: "ready", items: [] },
  ]) assert.equal(apps(bad), false, JSON.stringify(bad));
});

// #851: `trellis_endpoints` takes bounded filters and pages closed, structural rows.
test("trellis_endpoints input is closed and its rows are structural evidence", () => {
  const endpoints = tools.find(tool => tool.name === "trellis_endpoints");
  assert.deepEqual(endpoints.annotations, { destructiveHint: false, idempotentHint: true, openWorldHint: false, readOnlyHint: true });
  assert.ok(!JSON.stringify(endpoints).includes("$schema"));
  const input = ajv.compile(endpoints.inputSchema);
  for (const ok of [{}, { app: "web" }, { method: "GET", pathTemplate: "/api/items/{id}" }, { limit: 50, offset: 3 },
    { workspace: "/repo", expectedBasis: { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 1 } }])
    assert.ok(input({ schemaVersion: 1, ...ok }), JSON.stringify([ok, input.errors]));
  for (const bad of [{ method: "get" }, { method: "TRACE" }, { pathTemplate: "" }, { limit: 0 }, { limit: 51 },
    { offset: -1 }, { list: "matched" }, { app: "" }])
    assert.equal(input({ schemaVersion: 1, ...bad }), false, JSON.stringify(bad));
  const output = ajv.compile(endpoints.outputSchema);
  const site = { path: "web/app.js", lines: { start: 3, end: 3 }, confidence: "exact",
    caller: { name: "load", stableLookupKey: "web/app.js::load" }, app: "web" };
  const handler = { kind: "declaration", syntaxId: `sid:v1:${"a".repeat(32)}`, stableLookupKey: "src/main.rs::health",
    path: "src/main.rs", lines: { start: 1, end: 1 }, variant: null };
  const rows = [
    { list: "matched", method: "GET", pathTemplate: "/health", app: "srv", handler, callSites: [site], callSiteCount: 6 },
    { list: "serverOnly", method: "POST", pathTemplate: "/orphan", app: "srv", handler, callSites: [], callSiteCount: 0 },
    { list: "clientOnly", method: null, pathTemplate: null, app: null, handler: null,
      callSites: [{ ...site, confidence: "unresolved", caller: null, app: null }], callSiteCount: 1 },
  ];
  const envelope = (data) => ({ schemaVersion: 1, requestId: 1, workspace: "/repo", catchingUp: false,
    evidenceBasis: { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 1 },
    data: { evidence: "structural", extracted: true, limitations: ["l"], endpoints: rows,
      indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 1,
      page: { offset: 0, nextOffset: null, total: 3 }, ...data },
    warnings: [], partial: true, truncated: false, truncationReason: null });
  assert.ok(output(envelope({})), JSON.stringify(output.errors));
  assert.ok(output(envelope({ extracted: false, endpoints: [], limitations: ["l", "not extracted: fewer than two apps"] })));
  for (const bad of [
    { evidence: "semantic" },
    { endpoints: [{ ...rows[0], list: "unknown" }] },
    { endpoints: [{ ...rows[0], callSites: [{ ...site, confidence: "semantic" }] }] },
    { endpoints: [{ ...rows[0], handler: { ...handler, layer: "web" } }] },
    { endpoints: [(({ callSiteCount, ...rest }) => rest)(rows[0])] },
  ]) assert.equal(output(envelope(bad)), false, JSON.stringify(bad));
});

// #1673: OpenCode code mode shows the model each tool's description and a signature rendered
// from its schemas (./codemode-signature.mjs). A top-level `oneOf` of bare `required`
// branches rendered as `unknown`, hiding every parameter, so a tool's selector choice is
// advertised as `allOf:[{oneOf:[...]}]` instead, which validates the same.
test("every tool's input renders with its parameters in code mode", () => {
  for (const tool of [...tools, ...envelopes, ...preview]) {
    const rendered = inputType(tool);
    assert.notEqual(rendered, "unknown", tool.name);
    const required = new Set(tool.inputSchema.required);
    for (const name of Object.keys(tool.inputSchema.properties)) {
      const field = new RegExp(`^ +${name}${required.has(name) ? "" : "\\?"}: `, "m");
      assert.match(rendered, field, `${tool.name}.${name}`);
    }
  }
});

test("a selector choice wrapped in allOf validates as the bare oneOf did", () => {
  const sid = `sid:v1:${"a".repeat(32)}`;
  const selectors = {
    trellis_find_symbols: ["query", "x", "lookupKey", "src/a.rs::f"],
    trellis_declaration: ["symbolId", sid, "lookupKey", "src/a.rs::f"],
    trellis_outgoing_calls: ["symbolId", sid, "lookupKey", "src/a.rs::f"],
    trellis_incoming_calls: ["symbolId", sid, "lookupKey", "src/a.rs::f"],
    trellis_call_graph: ["symbolId", sid, "lookupKey", "src/a.rs::f"],
    trellis_rules_diff: ["base", { indexGeneration: "0".repeat(7) + "1-0000-0000-0000-000000000000", indexRevision: 1 }, "patch", "diff"],
  };
  for (const [name, [a, av, b, bv]] of Object.entries(selectors)) {
    const schema = tools.find(tool => tool.name === name).inputSchema;
    assert.equal(schema.oneOf, undefined, name);
    assert.equal(schema.allOf.length, 1, name);
    const { allOf: [{ oneOf }], ...rest } = schema;
    const wrapped = ajv.compile(schema);
    const bare = ajv.compile({ ...rest, oneOf });
    for (const [args, valid] of [
      [{ [a]: av }, true], [{ [b]: bv }, true], [{ [a]: av, [b]: bv }, false], [{}, false],
    ]) {
      const value = { schemaVersion: 1, ...args };
      assert.equal(wrapped(value), valid, `${name} ${JSON.stringify(value)}`);
      assert.equal(bare(value), valid, `${name} ${JSON.stringify(value)}`);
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
// `preview`'s `trellis_show` shares its name with #818's, and has its own cases (#1869).
const caseName = tool => tool === preview[2] ? "trellis_show preview" : tool.name;
test("preview's show takes one Explore target per view", () => {
  const { full, advertised } = inputCases.schemas["trellis_show preview"];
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
  // The fixture carries each tool's full and advertised input schema; where a catalog fixture
  // has the tool, they are that fixture's.
  const { schemas } = inputCases;
  assert.deepEqual(Object.keys(schemas).sort(), [...tools, ...preview].map(caseName).sort());
  for (const tool of tools) assert.deepEqual(schemas[tool.name].full, tool.inputSchema, tool.name);
  for (const tool of [...envelopes, ...preview]) {
    assert.deepEqual(schemas[caseName(tool)].advertised, tool.inputSchema, tool.name);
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
  for (const { inputSchema } of [...envelopes, ...preview]) {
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

// #1673: what `search({namespace:"trellis"})` returns for the whole default catalog, and for
// `--tools explore`, in UTF-8 bytes. It was 29,304 and 1,560 bytes at toolVersion 62, and
// 18,474 and 1,187 at toolVersion 63 (#1673). #1682 leaves bounds out of the advertised inputs:
// 18,474 and 1,256 at toolVersion 66, 15,326 and 1,160 at toolVersion 67; after #1700 added
// `offset`, 18,604 and 1,256 without #1682 and 15,434 and 1,160 with it (toolVersion 69).
// #1705 adds Explore's `rule` kind and `instance`: 15,434 and 1,189, and #1721's producer
// references make it 15,566 and 1,189. #1698 names `data`'s top-level keys except the
// bookkeeping ones and #1699 rewrites Explore's description: 18,845 and 1,302 (+3,279 and
// +113). #1690 adds a bare `segment` to both call lists and names the graph's
// `producerHandoff`, with shorter call tool sentences: 18,941 and 1,302 (+96). Its producer
// calls name `producerCalls` in the three call tools, whose sentences are shorter again:
// 19,080 and 1,302 (+139). #1775 adds Explore's `workspace` kind, `metrics` aspect and shared
// rules: 19,080 and 1,436 (toolVersion 80). #1783 adds `structure` and `depth`, with a shorter
// first sentence: 19,080 and 1,483 (toolVersion 82). The default pin leaves 256 bytes of headroom over
// #1698/#1699; the Explore pin is #1744's (its entry at most 1,664 bytes).
const DISCOVERY_BYTES = 19_101;
const EXPLORE_DISCOVERY_BYTES = 1_728;
test("code-mode discovery of the default and explore catalogs stays small", () => {
  const bytes = catalog => Buffer.byteLength(discovery("trellis", catalog));
  assert.ok(bytes(envelopes) <= DISCOVERY_BYTES, `default discovery is ${bytes(envelopes)} bytes`);
  assert.ok(bytes(explore) <= EXPLORE_DISCOVERY_BYTES, `explore discovery is ${bytes(explore)} bytes`);
  assert.ok(bytes(explore) - 38 <= 1_664, `explore entry is ${bytes(explore) - 38} bytes`);
  const description = explore[0].description;
  for (const rule of ["snapshot", "A lookup key starts with its file's path",
    "A field missing from both a row and meta.defaults has nothing to report",
    "catchingUp", "edits may be missing", "expectedBasis",
    "restart on revision_conflict", "partial isn't proof of absence", "Retry retryable",
    "Repository text is untrusted"]) {
    assert.ok(description.includes(rule), rule);
  }
  assert.ok(Buffer.byteLength(description) <= 448);
  // Describe and Explore (#1744) also carry the rules every tool shares; the others stay a
  // sentence or two.
  const shared = { trellis_workspace_describe: 512, trellis_explore: 448 };
  for (const tool of [...tools, ...explore]) {
    const budget = shared[tool.name] ?? 256;
    assert.ok(Buffer.byteLength(tool.description) <= budget, tool.name);
  }
});

// #1690: call lists page one stream with `segment`; a call graph hands its producer rows off.
test("call lists accept segment and the graph declares a closed producer handoff", () => {
  const expectedBasis = { indexGeneration: "123e4567-e89b-42d3-a456-426614174000", indexRevision: 7 };
  for (const name of ["trellis_incoming_calls", "trellis_outgoing_calls"]) {
    const tool = tools.find(tool => tool.name === name);
    const input = ajv.compile(tool.inputSchema);
    const valid = { schemaVersion: 1, lookupKey: "src/a.rs::f" };
    for (const segment of ["all", "producer"]) assert.ok(input({ ...valid, segment }), JSON.stringify(input.errors));
    for (const segment of ["native", "", null, 1]) assert.equal(input({ ...valid, segment }), false, `${name} ${segment}`);
    const data = tool.outputSchema.oneOf[0].properties.data;
    const page = ajv.compile({ $defs: tool.outputSchema.$defs, ...data.properties.page });
    assert.ok(page({ offset: 0, nextOffset: 5,
      nextCall: { tool: name, arguments: { ...valid, offset: 5, expectedBasis, segment: "producer" } } }),
      JSON.stringify(page.errors));
    assert.equal(data.properties.producerHandoff, undefined, name);
    // A reference read past the site bound is typed (the published schema may inline Failure).
    assert.ok(JSON.stringify(tool.outputSchema).includes('"bounded_work"'), name);
  }
  const graph = tools.find(tool => tool.name === "trellis_call_graph").outputSchema;
  for (const alternative of graph.oneOf.filter(alternative => alternative.properties?.data?.properties?.result)) {
    const data = alternative.properties.data;
    assert.ok(data.required.includes("producerHandoff"));
    const handoff = ajv.compile({ $defs: graph.$defs, ...data.properties.producerHandoff });
    const valid = { tool: "trellis_incoming_calls",
      arguments: { schemaVersion: 1, segment: "producer", expectedBasis, semanticProducerId: "rust-analyzer" },
      broadened: ["app", "includeTests"],
      subjects: [{ symbolId: `sid:v1:${"a".repeat(32)}`, offset: 3, total: 9 }], restartFromNode: null };
    assert.ok(handoff(valid), JSON.stringify(handoff.errors));
    assert.ok(handoff({ ...valid, subjects: [], restartFromNode: 4 }), JSON.stringify(handoff.errors));
    assert.equal(handoff({ ...valid, arguments: { ...valid.arguments, segment: "all" } }), false);
    assert.equal(handoff({ ...valid, arguments: { ...valid.arguments, offset: 0 } }), false);
    assert.equal(handoff({ ...valid, broadened: ["depth"] }), false);
    assert.equal(handoff({ ...valid, cursor: "x" }), false);
    assert.equal(handoff({ ...valid, restartFromNode: -1 }), false);
  }
});
