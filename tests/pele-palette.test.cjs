"use strict";
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { chromium } = require("./browser/node_modules/playwright");

const web = path.resolve(__dirname, "../web");
const scripts = ["vendor/pele-1.10.0-trellis.2.js", "pele-svg.js", "architecture-routing.js", "architecture-pele.js", "treemap-pele.js"];
const html = `<!doctype html>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self'; style-src 'self'">
<link rel="stylesheet" href="/style.css">
${scripts.map(file => `<script src="/${file}" defer></script>`).join("\n")}
<div id="architecture"></div><div id="treemap"></div>`;

test("Architecture and Treemap palette snapshots and CSS token overrides", async () => {
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    const origin = "http://127.0.0.1:43990";
    await page.route(`${origin}/**`, route => {
      const file = new URL(route.request().url()).pathname.slice(1);
      if (file === "style.css") return route.fulfill({contentType:"text/css; charset=utf-8", body:readFileSync(path.join(web, file))});
      if (scripts.includes(file)) return route.fulfill({contentType:"text/javascript; charset=utf-8", body:readFileSync(path.join(web, file))});
      return route.fulfill({contentType:"text/html; charset=utf-8", body:html});
    });
    await page.goto(origin);
    const draw = (expectMissing = false) => page.evaluate(async expectMissing => {
      const architectureCanvas = document.querySelector("#architecture");
      const treemapCanvas = document.querySelector("#treemap");
      const bands = [0, 1, 2, 3, "production", "mixed", "test", "none"];
      const files = bands.map((band, index) => ({
        sourceSetId:"repo", language:"rust", path:`file${index}.rs`, physicalLines:10,
        fileRole:band === "test" ? "test" : "production",
      }));
      const bandOf = file => bands[Number(file.path.match(/\d+/)[0])];
      const layers = [{name:"Open", order:0, shared:false}, {name:"Folded", order:1, shared:false}];
      const modules = files.slice(0, 4).map(file => ({identity:{...file, sid:file.path}, layer:"Open"}));
      const view = {state:"ready", layers, modules, edges:[]};
      const architecture = await window.TrellisArchitecturePele.render(architectureCanvas, view, {
        moduleBand:module => bandOf(module.identity),
        display:{layers:new Set(layers.map(layer => layer.name)), expanded:name => name === "Open",
          entries:(name, rows) => rows.map(module => ({type:"module", module, name:module.identity.path})), edge:() => true},
      });
      const treemap = await window.TrellisTreemapPele.render(treemapCanvas, files, {fileBand:bandOf});
      if (expectMissing) {
        return [[architecture, architectureCanvas], [treemap, treemapCanvas]].map(([outcome, canvas]) => ({
          status: outcome.status, code: outcome.error?.code, message: canvas.textContent, hasSvg: Boolean(canvas.querySelector("svg")),
        }));
      }
      if (architecture.status !== "ready" || treemap.status !== "ready") {
        throw Error(architecture.error?.message || treemap.error?.message);
      }
      const paint = (canvas, id) => {
        const node = canvas.querySelector(`[data-id="${id}"]`);
        const rect = node.querySelector(":scope > rect");
        return [rect.getAttribute("fill"), rect.getAttribute("stroke"), node.querySelector("text").getAttribute("fill")];
      };
      const architectureItems = [...architecture.projection.nodes.values()];
      const treemapItems = [...treemap.projection.nodes.values()];
      const geometry = canvas => [...canvas.querySelectorAll("svg, rect, g, text, tspan")].map(node =>
        [...node.attributes].filter(attr => attr.name !== "fill" && attr.name !== "stroke").map(attr => [attr.name, attr.value]));
      return {
        architecture:{
          primary:paint(architectureCanvas, architectureItems.find(item => item.kind === "S").id),
          alternate:paint(architectureCanvas, architectureItems.find(item => item.kind === "L").id),
          heat:architectureItems.filter(item => item.kind === "M").sort((a,b) => a.band - b.band).map(item => paint(architectureCanvas, item.id)),
        },
        treemap:{
          section:paint(treemapCanvas, treemapItems.find(item => item.kind === "directory").id),
          leaves:bands.map(band => paint(treemapCanvas, treemapItems.find(item => item.kind === "file" && item.band === band).id)),
        },
        geometry:[geometry(architectureCanvas), geometry(treemapCanvas)],
      };
    }, expectMissing);

    const initial = await draw();
    assert.deepEqual(initial.architecture, {
      primary:["#1D1E2A", "#777A8E", null],
      alternate:["#14151D", "#777A8E", "#B8BAC8"],
      heat:[["#343644", "#777A8E", "#F7F7FB"], ["#FFC20A", "#777A8E", "#0B0C10"],
        ["#FFAA10", "#777A8E", "#0B0C10"], ["#FF7A00", "#777A8E", "#0B0C10"]],
    });
    assert.deepEqual(initial.treemap, {
      section:["#1D1E2A", "#777A8E", "#F7F7FB"],
      leaves:[["#343644", null, "#F7F7FB"], ["#FFC20A", null, "#0B0C10"],
        ["#FFAA10", null, "#0B0C10"], ["#FF7A00", null, "#0B0C10"],
        ["#ABA5FF", null, "#0B0C10"], ["#FFAA10", null, "#0B0C10"],
        ["#85C7FF", "#B8BAC8", "#0B0C10"], ["#343644", null, "#F7F7FB"]],
    });

    await page.evaluate(() => {
      const sheet = document.styleSheets[0];
      sheet.insertRule(":root { --heat-0: #123456; --heat-1: #234567; --heat-2: #345678; --heat-3: #456789; --sm-raised: #56789A; --sm-lavender: #6789AB; }", sheet.cssRules.length);
    });
    const changed = await draw();
    const overrideHeat = ["#123456", "#234567", "#345678", "#456789"];
    assert.deepEqual(changed.architecture.heat.map(([fill]) => fill), overrideHeat);
    assert.deepEqual(changed.treemap.leaves.slice(0, 4).map(([fill]) => fill), overrideHeat);
    assert.equal(changed.architecture.primary[0], "#56789A");
    assert.equal(changed.architecture.alternate[0], initial.architecture.alternate[0]);
    assert.equal(changed.treemap.section[0], "#56789A");
    assert.equal(changed.treemap.leaves[4][0], "#6789AB");
    assert.equal(changed.treemap.leaves[7][0], initial.treemap.leaves[7][0]);
    assert.deepEqual(changed.geometry, initial.geometry);

    await page.evaluate(() => {
      const sheet = document.styleSheets[0];
      sheet.insertRule(":root { --heat-1: initial; }", sheet.cssRules.length);
    });
    const missing = await draw(true);
    assert.deepEqual(missing, ["Architecture diagram unavailable", "Treemap unavailable"].map(prefix => ({
      status: "error", code: "missing_palette_token", message: `${prefix}: Missing CSS palette token --heat-1`, hasSvg: false,
    })));
  } finally {
    await browser.close();
  }
});
