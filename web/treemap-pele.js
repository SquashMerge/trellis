"use strict";
// Exact vendored Pele .2 owns layout. Indexed records own identity and evidence.
(() => {
  const NS = "http://www.w3.org/2000/svg";
  const {unsupported, bytes, rootStyle, asButton, colorReader, heatColors, textMeasurer} = window.TrellisPeleSvg;
  // Pele writes the radius and heading-weight variables only for the treemaps that use them.
  const THEMES = [rootStyle(14,{radius:false}), rootStyle(14), rootStyle(14,{heading:true})];
  // The first style attribute must be one of those themes; a second one fails the inline-style check.
  const theme = raw => { const found = raw.match(/ style="([^"]*)"/); return found && THEMES.includes(found[1]) ? found[0] : null; };
  const ADMISSION = {kind:"treemap", theme, active:/<\/?(?:script|style|foreignObject|image|a)\b|<!/i,
    tags:new Set(["svg","g","rect","text","title"]),
    attrs:new Set(["xmlns","class","viewBox","width","height","fill","fill-opacity","role","aria-roledescription","stroke","font-size","data-id","x","y","rx","text-anchor","font-weight"]),
    words:{large:"Treemap SVG too large", root:"Changed Pele Treemap root", theme:"Changed Pele Treemap theme", style:"Unexpected Treemap SVG markup", active:"Unexpected Treemap SVG markup",
      invalid:"Invalid Treemap SVG", element:"Unexpected Treemap SVG element", attribute:"Unexpected Treemap SVG attribute"}};
  const selections = new WeakMap();
  const MIN_WIDTH = 640, MIN_HEIGHT = 360;
  const identity = file => JSON.stringify([file.sourceSetId,file.language,file.path]);
  const directoryKey = directory => JSON.stringify([directory.sourceSetId,directory.path]);
  const compare = (a,b) => a < b ? -1 : a > b ? 1 : 0;
  const validFile = file => !!file && ["sourceSetId","language","path"].every(k => typeof file[k] === "string") && !!file.path && Number.isSafeInteger(file.physicalLines) && file.physicalLines >= 0;
  const parentOf = path => { const slash = path.lastIndexOf("/"); return slash < 0 ? "" : path.slice(0,slash); };
  // `tree` is one projection's {nodes, directories, serial}: the directory item for a path, created with
  // its missing ancestors outermost first, so IDs follow the path.
  function ensureDirectory(tree,sourceSetId,path) {
    const {nodes,directories} = tree, key = directoryKey({sourceSetId,path});
    if (directories.has(key)) return directories.get(key);
    const missing = []; let cursor = path;
    while (!directories.has(directoryKey({sourceSetId,path:cursor}))) {
      missing.push(cursor);
      if (!cursor) break;
      cursor = parentOf(cursor);
    }
    for (let i=missing.length-1;i>=0;i--) {
      const value = missing[i], record = {sourceSetId,path:value}, itemKey = directoryKey(record);
      const item = {id:"D"+(tree.serial++).toString(36),kind:"directory",record,key:itemKey,total:0,children:[]};
      directories.set(itemKey,item); nodes.set(item.id,item);
      if (nodes.size > 12000) unsupported("Treemap has too many nodes");
      if (value) directories.get(directoryKey({sourceSetId,path:parentOf(value)})).children.push(item);
    }
    return directories.get(key);
  }
  // One file with area: its item under its directory, and its lines added to every ancestor.
  function addFile(tree,file,options) {
    const parts = file.path.split("/"); parts.pop();
    const parent = ensureDirectory(tree,file.sourceSetId,parts.join("/"));
    const value = (options.fileValue || options.moduleValue)?.(file);
    const label = file.path.slice(file.path.lastIndexOf("/")+1) + (value == null ? "" : ` · ${value}`);
    const item = {id:"F"+(tree.serial++).toString(36),kind:"file",record:file,key:identity(file),total:file.physicalLines,label,full:`${file.sourceSetId} · ${file.language} · ${file.path} · ${file.physicalLines} physical file lines`,band:options.fileBand?.(file)};
    tree.nodes.set(item.id,item); parent.children.push(item);
    // Totals count each included file exactly once at each ancestor.
    let path = parts.join("/");
    for (;;) {
      ensureDirectory(tree,file.sourceSetId,path).total += file.physicalLines;
      if (!path) break;
      path = parentOf(path);
    }
  }
  // The root shows the caller's observed checkout name; the exact source set stays in the full label.
  function labelDirectory(item,options) {
    const root = item.record.path ? "" : rootName(item.record.sourceSetId,options);
    item.label = `${item.record.path ? item.record.path.slice(item.record.path.lastIndexOf("/")+1) : root} · ${item.total} lines`;
    item.full = `${root && root !== item.record.sourceSetId ? root+" · " : ""}${item.record.sourceSetId} · ${item.record.path || "/"} · ${item.total} physical file lines`;
  }
  // The Mermaid source: one line per node, depth first in key order. Labels each directory and sorts its children on the way.
  function mermaidSource(directories,options) {
    const source = ["treemap-beta"]; let sourceBytes = bytes("treemap-beta\n");
    const roots = [...directories.values()].filter(item => !item.record.path).sort((a,b) => compare(a.key,b.key));
    const stack = roots.slice().reverse().map(item => ({item,depth:0}));
    while (stack.length) {
      const {item,depth} = stack.pop();
      if (item.kind === "directory") labelDirectory(item,options);
      const line = `${"  ".repeat(depth)}"${item.id}"${item.kind === "file" ? `: ${item.total}` : ""}`;
      sourceBytes += bytes(line)+1;
      if (sourceBytes > 512*1024) unsupported("Treemap Mermaid source too large");
      source.push(line);
      if (item.children) {
        item.children.sort((a,b) => compare(a.key,b.key));
        for (let i=item.children.length-1;i>=0;i--) stack.push({item:item.children[i],depth:depth+1});
      }
      if (source.length > 12000) unsupported("Treemap has too many nodes");
    }
    const text = source.join("\n")+"\n";
    if (bytes(text) > 512*1024) unsupported("Treemap Mermaid source too large");
    return text;
  }
  function project(files, options = {}) {
    if (!Array.isArray(files)) unsupported("Invalid Treemap files");
    const tree = {nodes:new Map(), directories:new Map(), serial:0}, seen = new Set(), zeroArea = [];
    let total = 0;
    for (const file of files) if (!validFile(file)) unsupported("Invalid Treemap file");
    const ordered = [...files].sort((a,b) => compare(identity(a),identity(b)));
    for (const file of ordered) {
      if (!validFile(file) || seen.has(identity(file))) unsupported("Invalid or duplicate Treemap file");
      seen.add(identity(file));
      if (!file.physicalLines) { zeroArea.push(file); continue; }
      total += file.physicalLines;
      if (!Number.isSafeInteger(total)) unsupported("Treemap area exceeds integer precision");
      addFile(tree,file,options);
    }
    const {width,height} = layoutSize(files.length-zeroArea.length,options.viewport);
    const source = mermaidSource(tree.directories,options);
    return {source,nodes:tree.nodes,files:ordered,zeroArea,total,config:{treemap:{nodeWidth:width/10,nodeHeight:height/10,showValues:false}},width,height,size:Math.max(width,height)};
  }
  function rootName(sourceSetId,options) {
    const name = options.rootLabel?.(sourceSetId);
    return typeof name === "string" && name ? name : sourceSetId;
  }
  // Without a measured viewport: 100 px per sqrt(file count), 640–4000 px square.
  // With one: the panel's own size. The width never exceeds the panel (#451); only
  // the height grows, when the panel gives a file less than 50×50 px on average, and
  // never beyond 4000 px. Pele's nodeWidth/nodeHeight units are ten pixels.
  function layoutSize(count,viewport) {
    const natural = Math.min(4000,Math.max(640,Math.ceil(Math.sqrt(count)*100)));
    if (!viewport || !Number.isFinite(viewport.width) || !Number.isFinite(viewport.height)) return {width:natural,height:natural};
    const width = Math.min(4000,Math.max(MIN_WIDTH,Math.floor(viewport.width)));
    const height = Math.max(MIN_HEIGHT,Math.floor(viewport.height),Math.ceil(count*2500/width));
    return {width,height:Math.min(4000,height)};
  }
  function checkViewport(root,outer) {
    if (root.getAttribute("class") !== "pele pele-treemap" || root.getAttribute("width") !== String(outer.width) || root.getAttribute("height") !== String(outer.height) || root.getAttribute("viewBox") !== `0 0 ${outer.width} ${outer.height}`) unsupported("Changed Treemap viewport");
  }
  // One top-level group: the sections or the leaves, each at most once (`seen` counts them). Returns its kind.
  function checkGroup(group,seen) {
    const kind = group.getAttribute("class");
    if (group.localName !== "g" || !["pele-sections","pele-leaves"].includes(kind) || group.hasAttribute("data-id")) unsupported("Changed Treemap root structure");
    if (++seen[kind] > 1) unsupported("Duplicate Treemap group");
    if (kind === "pele-sections" && group.getAttribute("font-size") !== "12") unsupported("Changed Treemap header font");
    return kind;
  }
  // One drawn node against its projected item: type, structure, placeholders and geometry inside `outer`. Returns its control.
  function checkTile(node,id,item,kind,outer) {
    const section = item.kind === "directory";
    if (node.localName !== "g" || node.getAttribute("class") !== `pele-node pele-${section ? "section" : "leaf"}` || kind !== (section ? "pele-sections" : "pele-leaves")) unsupported("Changed Treemap node type");
    const children = [...node.children], title = children[0]?.localName === "title" ? children.shift() : null, rect = children.shift(), label = children.shift();
    if (rect?.localName !== "rect" || children.length || (label && label.localName !== "text") || rect.children.length || title?.children.length || label?.children.length) unsupported("Changed Treemap node structure");
    if (title && title.textContent !== id) unsupported("Changed Treemap title placeholder");
    if (label && !(label.textContent === id || (label.textContent.endsWith("…") && label.textContent.length > 1 && id.startsWith(label.textContent.slice(0,-1))))) unsupported("Changed Treemap label placeholder");
    const geometry = Object.fromEntries(["x","y","width","height"].map(key => [key,Number(rect.getAttribute(key))]));
    if (!["x","y","width","height"].every(key => rect.hasAttribute(key) && Number.isFinite(geometry[key]) && geometry[key] >= 0) || geometry.x+geometry.width > outer.width || geometry.y+geometry.height > outer.height) unsupported("Invalid Treemap geometry");
    if (label) checkLabel(label,geometry,section);
    return {node,rect,label,title,item,geometry};
  }
  function checkLabel(label,geometry,section) {
    const fontSize = Number(label.getAttribute("font-size") || (section ? 12 : 14));
    const x = Number(label.getAttribute("x")), y = Number(label.getAttribute("y"));
    if (!Number.isFinite(x) || !Number.isFinite(y) || x < geometry.x || x > geometry.x+geometry.width || y < geometry.y || y > geometry.y+geometry.height || (section ? fontSize !== 12 : !Number.isInteger(fontSize) || fontSize < 8 || fontSize > 14)) unsupported("Invalid Treemap label geometry");
  }
  function checkTotals(root,controls,projection) {
    if (controls.size !== projection.nodes.size || root.querySelectorAll("[data-id]").length !== controls.size || root.querySelectorAll("rect").length !== controls.size || root.querySelectorAll("text").length !== [...controls.values()].filter(c => c.label).length || root.querySelectorAll("title").length !== [...controls.values()].filter(c => c.title).length) unsupported("Incomplete Treemap native map");
  }
  function validatedSvg(raw, projection) {
    const {root, count} = window.TrellisPeleSvg.admit(raw, ADMISSION);
    const outer = {width:projection.width+16, height:projection.height+16};
    checkViewport(root,outer);
    const controls = new Map(), seen = {"pele-sections":0, "pele-leaves":0};
    for (const group of root.children) {
      const kind = checkGroup(group,seen);
      for (const node of group.children) {
        const id = node.getAttribute("data-id"), item = projection.nodes.get(id);
        if (!item || controls.has(id)) unsupported("Missing, extra or duplicate Treemap identity");
        controls.set(id,checkTile(node,id,item,kind,outer));
      }
    }
    checkTotals(root,controls,projection);
    // Full-path accessibility adds one SVG title to every native node that
    // lacks one. Admit that final detached DOM before decoration or handlers.
    const addedTitles = [...controls.values()].filter(control => !control.title).length;
    if (count+addedTitles > 12000) unsupported("Treemap decorated SVG has too many nodes");
    return {root,controls};
  }
  function fit(text,width,measure) {
    // Only label fitting: no new tile, line, font size or geometry is introduced.
    const clean = String(text).replace(/[\u0000-\u001f\u007f]/g," ");
    if (measure(clean) <= width) return clean;
    if (measure("…") > width) return "";
    const chars = Array.from(clean); let low = 0, high = chars.length;
    while (low < high) { const mid = Math.ceil((low+high)/2); if (measure(chars.slice(0,mid).join("")+"…") <= width) low=mid; else high=mid-1; }
    return chars.slice(0,low).join("")+"…";
  }
  function select(container,key) { selections.get(container)?.(key); }
  async function render(container,files,options = {}) {
    const current = () => !options.isCurrent || options.isCurrent();
    if (!current()) return {status:"stale"};
    try {
      if (document.fonts?.ready) await document.fonts.ready;
      if (!current()) return {status:"stale"};
      const measure = textMeasurer();
      if (!measure) unsupported("Treemap text measurement unavailable");
      const projection = project(files,options);
      if (typeof window.pele?.render !== "function") unsupported("Pele asset unavailable");
      const result = await window.pele.render(projection.source,{config:projection.config,fontSize:14,padding:8,responsive:false,links:false,images:false});
      if (!current()) return {status:"stale"};
      const {root,controls} = validatedSvg(result.svg,projection);
      const color = colorReader(), heat = heatColors(color);
      const ink = color("--sm-ink"), text = color("--sm-white"), muted = color("--sm-muted");
      const sectionFill = color("--sm-raised"), sectionStroke = color("--sm-control"), neutral = color("--sm-line");
      const classifications = {__proto__:null, production:color("--sm-lavender"), mixed:color("--sm-amber"), test:color("--sm-info"), none:neutral};
      root.classList.add("trellis-treemap-svg"); root.setAttribute("font-family","Inter, sans-serif"); root.setAttribute("font-size","14");
      for (const {node,rect,label,title,item,geometry} of controls.values()) {
        const section = item.kind === "directory";
        if (label) {
          const size = Number(label.getAttribute("font-size") || (section ? 12 : 14));
          measure.font(`${section ? "bold " : ""}${size}px Inter, sans-serif`);
          const x = Number(label.getAttribute("x"));
          const width = section ? geometry.x+geometry.width-8-x : 2*Math.max(0,Math.min(x-geometry.x-4,geometry.x+geometry.width-4-x));
          label.textContent = fit(item.label,Math.max(0,width),measure);
          if (section) label.setAttribute("font-weight","bold");
          label.setAttribute("fill",section || item.band === 0 || item.band == null || item.band === "none" ? text : ink);
        }
        const tooltip = title || document.createElementNS(NS,"title");
        tooltip.textContent = item.full; if (!title) node.insertBefore(tooltip,rect);
        rect.setAttribute("rx","2");
        rect.setAttribute("fill",section ? sectionFill : (heat[item.band] || classifications[item.band] || neutral));
        if (section) { rect.setAttribute("fill-opacity","1"); rect.setAttribute("stroke",sectionStroke); }
        const testOnly = !section && (item.record.fileRole === "test" || (item.record.roleCounts?.production === 0 && item.record.roleCounts?.test > 0));
        if (testOnly) { rect.setAttribute("stroke-dasharray","4 3"); rect.setAttribute("stroke",muted); }
        asButton(node,item.full,event => {
          event.stopPropagation(); if (!current()) return;
          for (const control of controls.values()) control.node.setAttribute("aria-pressed",String(control.node === node));
          (section ? options.onSelectDirectory : options.onSelectFile)?.(item.record);
        });
        node.setAttribute("aria-pressed",String(options.selectedKey === item.key));
        node.setAttribute(section ? "data-trellis-directory-id" : "data-trellis-file-id",item.key);
      }
      if (!current()) return {status:"stale"};
      container.replaceChildren(root);
      selections.set(container,key => { if (current()) for (const {node,item} of controls.values()) node.setAttribute("aria-pressed",String(item.key === key)); });
      return {status:"ready",projection};
    } catch (error) {
      if (!current()) return {status:"stale"};
      selections.delete(container);
      const message = document.createElement("p"); message.className = "treemap-render-error";
      message.textContent = `Treemap unavailable: ${error.message}`; container.replaceChildren(message);
      return {status:"error",error};
    }
  }
  window.TrellisTreemapPele = {project,validatedSvg,render,select,identity,directoryKey,layoutSize};
})();
