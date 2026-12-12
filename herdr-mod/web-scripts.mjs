// The Trellis browser scripts the mod bundles unchanged (no dependencies; used by the esbuild
// plugin in web-plugin.mjs and by the Node test loader in test/hooks.mjs).
//
// `import make from "trellis-web:<name>"` loads web/<file> and wraps the classic script in
// `export default function (<globals>) { <script>; return <what it publishes>; }`. The
// caller passes the globals the script expects, so nothing touches the runtime's globalThis.
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const web = resolve(dirname(fileURLToPath(import.meta.url)), "..", "web");

const WEB = {
  // Pele reads only `globalThis.OffscreenCanvas`, `globalThis.document` and `globalThis.fonts`;
  // the parameter shadows the real global, so the caller decides how text is measured.
  pele: { file: "vendor/pele-1.10.0-trellis.2.js", params: "globalThis", result: "pele" },
  // The index snapshot pair's shared form (pure); the daemon client wraps it with the mod's typed errors.
  "index-pin": { file: "index-pin.js", params: "window", result: "window.TrellisIndexPinCore" },
  // The shared checks and words for a daemon answer (pure); the daemon client wraps them too.
  "dto-core": { file: "dto-core.js", params: "window", result: "window.TrellisDtoCore" },
  "metric-heat": { file: "metric-heat.js", params: "window", result: "window.TrellisMetricHeat" },
  // The summary display (`createDisplay`) and the module helpers (pure).
  "architecture-display": { file: "architecture-display.js", params: "window", result: "window.TrellisArchitectureDisplay" },
  // Apps, All apps layout, interface cards and inspector facts (pure).
  "architecture-apps": { file: "architecture-apps.js", params: "window", result: "window.TrellisArchitectureApps" },
  // The Deviations tree model (pure); its DOM view is not bundled.
  "deviations-model": { file: "deviations-model.js", params: "window", result: "window.TrellisDeviationsModel" },
  // What the Pele adapters share (SVG admission, button semantics, the text measurer); they read it from `window`, so load it first.
  "pele-svg": { file: "pele-svg.js", params: "window, document, DOMParser, TextEncoder", result: "window.TrellisPeleSvg" },
  // The arrow routing arithmetic the Architecture adapter reads from `window` (pure); load it first.
  "architecture-routing": { file: "architecture-routing.js", params: "window", result: "window.TrellisArchitectureRouting" },
  "architecture-pele": { file: "architecture-pele.js", params: "window, document, DOMParser, TextEncoder", result: "window.TrellisArchitecturePele" },
  // The shared source-range check the two Sequence scripts read from `window`; load it first.
  "source-witness": { file: "source-witness.js", params: "window", result: "window.TrellisSourceWitness" },
  // The language-neutral Sequence model (labels, lanes, display) and the per-container render owner
  // the adapter takes (pure). The browser's empty and error states (sequence.js) are not bundled.
  "sequence-model": { file: "sequence-model.js", params: "window", result: "window.TrellisSequence" },
  "sequence-pele": { file: "sequence-pele.js", params: "window, document, DOMParser, TextEncoder", result: "window.TrellisPeleSequence" },
};

// The mod uses the base :root palette, not selector-specific overrides or CSS fallbacks.
// Keep this list in sync with the tokens consumed by src/diagram.js and Architecture Pele.
const REQUIRED_PALETTE = ["sm-ink", "sm-white", "sm-muted", "sm-control", "sm-surface", "sm-raised",
  "sm-line", "sm-error", "sm-gold", "node", "card", "heat-0", "heat-1", "heat-2", "heat-3"];
const MAX_ALIAS_DEPTH = 16;

export function resolvePalette(text) {
  const root = text.replace(/\/\*[\s\S]*?\*\//g, "").match(/(?:^|})\s*:root\s*\{([^{}]*)\}/)?.[1] ?? "";
  const declarations = new Map([...root.matchAll(/(?:^|;)\s*--([\w-]+)\s*:\s*([^;]*)/g)]
    .map(([, name, value]) => [name, value.trim()]));
  function resolveColor(name, chain = []) {
    const trace = [...chain, name].map(token => `--${token}`).join(" -> ");
    const fail = reason => { throw new Error(`Herdr palette in web/style.css: ${reason} (${trace})`); };
    if (chain.includes(name)) fail("CSS token alias cycle");
    if (chain.length > MAX_ALIAS_DEPTH) fail(`CSS token alias depth exceeds ${MAX_ALIAS_DEPTH}`);
    const value = declarations.get(name);
    if (value === undefined) fail("missing required CSS token");
    if (/^#[0-9a-f]{6}$/i.test(value)) return value.toUpperCase();
    const alias = /^var\(\s*--([\w-]+)\s*\)$/.exec(value);
    if (!alias) fail(`unsupported CSS palette value ${JSON.stringify(value)}; expected #RRGGBB or var(--token)`);
    return resolveColor(alias[1], [...chain, name]);
  }
  return Object.fromEntries(REQUIRED_PALETTE.map(name => [name, resolveColor(name)]));
}

// Data read from the web app's own files at build time, so the mod can't drift from them:
// the palette tokens of style.css, and the Architecture toolbar's Color by and
// Aggregation choices from index.html.
const DATA = {
  tokens: { file: "style.css", read: resolvePalette },
  controls: { file: "index.html", read: (text) => {
    const options = (id) => {
      const select = new RegExp(`<select id="${id}">([\\s\\S]*?)</select>`).exec(text)?.[1];
      if (!select) throw new Error(`select #${id} not found in index.html`);
      return [...select.matchAll(/<option value="([^"]+)"( selected)?>([^<]+)<\/option>/g)].map((m) => ({ value: m[1], label: m[3], selected: Boolean(m[2]) }));
    };
    return { metrics: options("architecture-color"), aggregates: options("architecture-aggregate") };
  } },
};

/** Every `trellis-web:<name>` the loader serves. `.trellis/rules.toml` maps the same names (#1131). */
export const WEB_MODULE_NAMES = [...Object.keys(WEB), ...Object.keys(DATA)];

/** The ES module source for `trellis-web:<name>`, and the file it comes from. */
export function webModule(name) {
  if (DATA[name]) {
    const file = join(web, DATA[name].file);
    return { contents: `export default ${JSON.stringify(DATA[name].read(readFileSync(file, "utf8")))};\n`, file };
  }
  const spec = WEB[name];
  if (!spec) throw new Error(`unknown trellis-web module ${name}`);
  const file = join(web, spec.file);
  const source = readFileSync(file, "utf8");
  // Pele's own headless text widths (Helvetica metrics, per 1000 em, base-36 pairs for
  // U+0020..U+007E): the mod measures with the same table Pele lays out with.
  const table = name === "pele" ? /var wp="([0-9a-z]{190})"/.exec(source)?.[1] : null;
  if (name === "pele" && !table) throw new Error("Pele width table not found");
  const contents = `export default function (${spec.params}) {\n${source}\n;return ${spec.result};\n}\n` +
    (table ? `export const widthTable = ${JSON.stringify(table)};\n` : "");
  return { contents, file };
}
