"use strict";
const assert = require("node:assert/strict");
const { readdirSync, readFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const web = path.resolve(__dirname, "../web");
const vendor = readFileSync(path.join(web, "vendor/pele-1.10.0-trellis.2.js"), "utf8");
// The one exception is Pele's exact, byte-pinned root theme signature, stripped on admission.
const vendorTheme = vendor.match(/"--_bg:var\(--pele-bg,[^"]+;color:var\(--_fg\)"/)?.[0];
assert.ok(vendorTheme, "Pele vendor theme signature missing; review the palette guard exemption");
const signature = `const THEME = ${vendorTheme};`;
const hexColor = /#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{4}|[0-9a-f]{3})(?![\w-])/gi;

function violations(file, source) {
  return source.split("\n").flatMap((line, index) => {
    if (file === "pele-svg.js" && line.trim() === signature) return [];
    if (line.trimStart().startsWith("//")) return [];
    // Parenthesized issue references at the end of a prose sentence aren't colors.
    const code = line.replace(/ \(#\d+\)\./g, ".");
    return (code.match(hexColor) ?? []).map(color => `web/${file}:${index + 1}: ${color}`);
  });
}

test("web/*.js uses CSS palette tokens instead of hex colour literals", () => {
  const found = readdirSync(web).filter(file => file.endsWith(".js"))
    .flatMap(file => violations(file, readFileSync(path.join(web, file), "utf8")));
  assert.deepEqual(found, [], "Use CSS custom properties for diagram colours");
});

test("the hex guard rejects new colours, including in the vendor-signature module", () => {
  const forbidden = 'const fills = ["#abc", "#1234", "#112233", "#AABBCCDD", "fill:#123;"];';
  assert.deepEqual(violations("new-view.js", forbidden), [
    "web/new-view.js:1: #abc", "web/new-view.js:1: #1234", "web/new-view.js:1: #112233",
    "web/new-view.js:1: #AABBCCDD", "web/new-view.js:1: #123",
  ]);
  assert.deepEqual(violations("pele-svg.js", `${signature}\nconst bad = "#123456";`), ["web/pele-svg.js:2: #123456"]);
  assert.notEqual(violations("other-view.js", signature).length, 0);
});
