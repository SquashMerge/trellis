// How OpenCode code mode shows an MCP tool to the model (#1673): `search()` returns each
// tool's path, description and a TypeScript signature rendered from its input and output
// schemas. This is a JavaScript port of `renderSchema` and its helpers from OpenCode's
// packages/codemode/src/codemode/tool-schema.ts (commit 212add509ac2, shipped in OpenCode
// 2.5.1) and of the search item assembly in tool-runtime.ts, for raw JSON Schema tools in
// pretty mode only. On the 2026-12-12 catalog it reproduces a captured
// `search({namespace:"trellis"})` result byte for byte.
//
// The ported code is under OpenCode's license:
//
// MIT License
//
// Copyright (c) 2025 opencode
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

const renderLiteral = (value) => JSON.stringify(value) ?? "unknown";
const identifierSegment = /^[A-Za-z_$][A-Za-z0-9_$]*$/;
const renderKey = (name) => (identifierSegment.test(name) ? name : JSON.stringify(name));
const definitionName = (ref) => {
  const m = /^#\/(\$defs|definitions)\/([^/]+)$/.exec(ref);
  return m ? m[2].replaceAll("~1", "/").replaceAll("~0", "~") : undefined;
};
const intersection = (members) => {
  const concrete = members.filter((m) => m !== "unknown");
  if (concrete.length === 0) return "unknown";
  if (concrete.length === 1) return concrete[0];
  return concrete.map((m) => (m.includes(" | ") ? `(${m})` : m)).join(" & ");
};
const MAX_RENDER_DEPTH = 8;
const hasUnresolvedRef = (schema, definitions) => {
  const clean = new Set();
  let cycles = 0;
  const visit = (schema, seen, visited) => {
    if (visited.has(schema)) { cycles++; return false; }
    if (clean.has(schema)) return false;
    const before = cycles;
    const nextVisited = new Set([...visited, schema]);
    if (schema.$ref !== undefined) {
      const name = definitionName(schema.$ref);
      if (name === undefined || definitions[name] === undefined || seen.has(name)) return true;
      if (visit(definitions[name], new Set([...seen, name]), nextVisited)) return true;
    }
    const unresolved = [
      ...(schema.anyOf ?? []), ...(schema.oneOf ?? []), ...(schema.allOf ?? []),
      ...Object.values(schema.properties ?? {}),
      ...(schema.items === undefined ? [] : [schema.items]),
      ...(typeof schema.additionalProperties === "object" ? [schema.additionalProperties] : []),
    ].some((item) => visit(item, seen, nextVisited));
    if (!unresolved && cycles === before) clean.add(schema);
    return unresolved;
  };
  return visit(schema, new Set(), new Set());
};
const docTags = (schema) => {
  const tags = [];
  if (schema.deprecated === true) tags.push("@deprecated");
  if (schema.default !== undefined) tags.push(`@default ${JSON.stringify(schema.default)}`);
  if (typeof schema.format === "string") tags.push(`@format ${schema.format}`);
  const integer = schema.type === "integer";
  if (integer) tags.push("@integer");
  if (typeof schema.minimum === "number" && !(integer && schema.minimum === Number.MIN_SAFE_INTEGER)) tags.push(`@minimum ${schema.minimum}`);
  if (typeof schema.maximum === "number" && !(integer && schema.maximum === Number.MAX_SAFE_INTEGER)) tags.push(`@maximum ${schema.maximum}`);
  if (typeof schema.exclusiveMinimum === "number") tags.push(`@exclusiveMinimum ${schema.exclusiveMinimum}`);
  if (typeof schema.exclusiveMaximum === "number") tags.push(`@exclusiveMaximum ${schema.exclusiveMaximum}`);
  if (typeof schema.multipleOf === "number") tags.push(`@multipleOf ${schema.multipleOf}`);
  if (typeof schema.minLength === "number") tags.push(`@minLength ${schema.minLength}`);
  if (typeof schema.maxLength === "number") tags.push(`@maxLength ${schema.maxLength}`);
  if (typeof schema.pattern === "string") tags.push(`@pattern ${schema.pattern}`);
  if (typeof schema.minItems === "number") tags.push(`@minItems ${schema.minItems}`);
  if (typeof schema.maxItems === "number") tags.push(`@maxItems ${schema.maxItems}`);
  if (schema.uniqueItems === true) tags.push("@uniqueItems true");
  return tags;
};
const docLines = (schema, width) => {
  const summary = docTags(schema).join(" ");
  const lines = (schema.description ?? "").split("\n").map((l) => l.replace(/\s+$/, ""));
  while (lines.length > 0 && lines[0].trim() === "") lines.shift();
  while (lines.length > 0 && lines[lines.length - 1].trim() === "") lines.pop();
  const inline = lines.length === 1 ? `${lines[0]}${lines[0].endsWith(".") ? "" : "."} ${summary}` : summary;
  return summary && lines.length === 1 && !summary.includes("\n") && width + inline.length + 7 <= 120
    ? [inline]
    : [...lines, ...(summary ? summary.split("\n") : [])];
};
const jsdoc = (schema, pad) => {
  const content = docLines(schema, pad.length);
  const types = typeof schema.type === "string" ? [schema.type] : (schema.type ?? []);
  const append = (label, child) => {
    docLines(child, pad.length + label.length + 2).forEach((line, index) => {
      if (index === 0) { content.push(`${label}: ${line}`); return; }
      content.push(line ? `  ${line}` : "");
    });
  };
  if (types.includes("array") && schema.items) append("Each item", schema.items);
  if ((types.includes("object") || schema.properties) && typeof schema.additionalProperties === "object") {
    append(Object.keys(schema.properties ?? {}).length > 0 ? "Each additional value" : "Each value", schema.additionalProperties);
  }
  if (content.length === 0) return "";
  const escaped = content.map((l) => l.replaceAll("*/", "* /"));
  if (escaped.length === 1 && pad.length + escaped[0].length + 7 <= 120) return `${pad}/** ${escaped[0]} */\n`;
  return `${pad}/**\n${escaped.map((l) => `${pad} *${l === "" ? "" : ` ${l}`}`).join("\n")}\n${pad} */\n`;
};
const renderSchema = (schema, ctx, depth = 0, seen = new Set()) => {
  if (depth > MAX_RENDER_DEPTH) return "unknown";
  const nested = schema.definitions === undefined && schema.$defs === undefined
    ? ctx : { ...ctx, definitions: { ...ctx.definitions, ...(schema.definitions ?? {}), ...(schema.$defs ?? {}) } };
  if (schema.$ref) {
    const name = definitionName(schema.$ref);
    if (!name || !nested.definitions[name] || seen.has(name)) return "unknown";
    return intersection([
      renderSchema(nested.definitions[name], nested, depth, new Set([...seen, name])),
      renderSchema({ ...schema, $ref: undefined }, nested, depth + 1, seen),
    ]);
  }
  if (schema.const !== undefined) return renderLiteral(schema.const);
  if (schema.enum) return schema.enum.map(renderLiteral).join(" | ");
  const alternatives = schema.anyOf ?? schema.oneOf;
  if (alternatives) {
    if (alternatives.some((i) => i.type === "number") && alternatives.every((i) => i.type === "number")) return "number";
    if (alternatives.length === 2 && alternatives[0]?.type === "object" && alternatives[0].properties === undefined
      && alternatives[1]?.type === "array" && alternatives[1].items === undefined) return "{}";
    const members = alternatives.map((i) => renderSchema(i, nested, depth + 1, seen));
    if (members.some((m) => m === "unknown")) return "unknown";
    return intersection([members.join(" | "), renderSchema({ ...schema, anyOf: undefined, oneOf: undefined }, nested, depth + 1, seen)]);
  }
  if (schema.allOf) {
    if (schema.allOf.some((i) => hasUnresolvedRef(i, nested.definitions))) return "unknown";
    const members = schema.allOf.map((i) => renderSchema(i, nested, depth + 1, seen));
    return intersection([renderSchema({ ...schema, allOf: undefined }, nested, depth + 1, seen), ...members]);
  }
  if (Array.isArray(schema.type)) return schema.type.map((t) => renderSchema({ ...schema, type: t }, nested, depth + 1, seen)).join(" | ");
  if (schema.type === "string") return "string";
  if (schema.type === "number" || schema.type === "integer") return "number";
  if (schema.type === "boolean") return "boolean";
  if (schema.type === "null") return "null";
  if (schema.type === "array") return `Array<${renderSchema(schema.items ?? {}, nested, depth + 1, seen)}>`;
  if (schema.type === "object" || schema.properties) {
    const required = new Set(schema.required ?? []);
    const properties = Object.entries(schema.properties ?? {});
    const additional = schema.additionalProperties;
    const indexType = additional && typeof additional === "object" ? renderSchema(additional, nested, depth + 1, seen) : undefined;
    const field = ([name, value]) => `${renderKey(name)}${required.has(name) ? "" : "?"}: ${renderSchema(value, nested, depth + 1, seen)}`;
    if (properties.length === 0 && indexType === undefined) return "{}";
    const pad = "  ".repeat(depth + 1);
    const lines = properties.map((e) => `${jsdoc(e[1], pad)}${pad}${field(e)},`);
    if (indexType !== undefined) lines.push(`${pad}[key: string]: ${indexType},`);
    return `{\n${lines.join("\n")}\n${"  ".repeat(depth)}}`;
  }
  return "unknown";
};
const render = (schema) => { try { return renderSchema(schema, { definitions: {} }); } catch { return "unknown"; } };
// The parameter type the model sees for a tool's input.
export const inputType = (tool) => render(tool.inputSchema);
export const signature = (namespace, tool) => {
  const input = render(tool.inputSchema);
  return `tools.${namespace}.${tool.name}${input === "{}" ? "()" : `(${input})`}: Promise<${render(tool.outputSchema)}>`;
};
// What `search({namespace})` returns for every tool: items sorted by path.
export const discovery = (namespace, tools) => {
  const items = tools
    .map((tool) => ({ path: `tools.${namespace}.${tool.name}`, description: tool.description, signature: signature(namespace, tool) }))
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return JSON.stringify({ items, remaining: 0, next: null });
};
