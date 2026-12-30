#!/usr/bin/env node
// Builds self-contained offline plugins/view-3d/board.html and updates manifest contentSha256.
// `--check` uses Node built-ins only (zero external dependencies).
// Building needs three@0.188.0 and esbuild@0.28.2 (`--node-modules <dir>`): the same output, byte for byte.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const MAX_VIEW_BYTES = 8 << 20;

export function computeContentSha256(pluginDir, files) {
  const hash = crypto.createHash("sha256");
  for (const rel of [...new Set(files)].sort()) {
    const fileDigest = crypto.createHash("sha256").update(fs.readFileSync(path.join(pluginDir, rel))).digest("hex");
    hash.update(`${rel}\0${fileDigest}\n`);
  }
  return hash.digest("hex");
}

/** Of everything the page is made from here, so that CI, which cannot rebuild it, sees a page left behind. */
export function sourceSha256(pluginDir) {
  const hash = crypto.createHash("sha256");
  for (const rel of ["build.mjs", ...fs.readdirSync(path.join(pluginDir, "src")).sort().map((f) => `src/${f}`)]) {
    hash.update(`${rel}\0${fs.readFileSync(path.join(pluginDir, rel), "utf8").replace(/\r\n/g, "\n")}\0`);
  }
  return hash.digest("hex");
}

function checkOnly() {
  const m = JSON.parse(fs.readFileSync(path.join(DIR, "nexteda-plugin.json"), "utf8"));
  const buf = fs.readFileSync(path.join(DIR, "board.html"));
  if (buf.length > MAX_VIEW_BYTES) throw new Error(`board.html exceeds 8 MiB (${buf.length} B)`);
  if (buf.includes(0x0d)) throw new Error("board.html must use LF endings");
  if (!buf.includes(`<meta name="source-sha256" content="${sourceSha256(DIR)}">`))
    throw new Error("src/ or build.mjs changed after board.html was built: build it again");
  const actual = computeContentSha256(DIR, m.files);
  if (actual !== m.contentSha256) throw new Error(`contentSha256 mismatch: ${actual}`);
  console.log(`ok: board.html ${(buf.length / 1024).toFixed(1)} KiB, sha256=${actual}`);
}

async function build(nodeModulesDir) {
  const esbuild = await import(nodeModulesDir ? pathToFileURL(path.join(nodeModulesDir, "esbuild/lib/main.js")).href : "esbuild");
  const res = await esbuild.build({
    entryPoints: [path.join(DIR, "src/app.mjs")], bundle: true, minify: true, treeShaking: true,
    format: "iife", target: "es2022", write: false, ...(nodeModulesDir ? { nodePaths: [nodeModulesDir] } : {}),
  });
  const js = Buffer.from(res.outputFiles[0].contents).toString("utf8").replaceAll("</script", "<\\/script");
  const css = fs.readFileSync(path.join(DIR, "src/styles.css"), "utf8").replace(/\r\n/g, "\n").trim();
  const body = `<canvas id="c" aria-label="PCB 3D 视图"></canvas><div id="state" class="state" role="status"></div><nav class="bar" aria-label="3D 视图控制"><div class="seg" role="group" aria-label="视图面"><button type="button" data-side="top" aria-pressed="true">顶面</button><button type="button" data-side="bottom" aria-pressed="false">底面</button></div><button type="button" data-act="fit" title="适应窗口 (F)">适应</button><button type="button" data-act="out" aria-label="缩小" title="缩小 (-)">−</button><button type="button" data-act="in" aria-label="放大" title="放大 (+)">+</button></nav>`;
  const html = `<!doctype html>\n<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>3D</title><meta name="source-sha256" content="${sourceSha256(DIR)}"><style>\n${css}\n</style></head><body>${body}<script>\n${js}\n</script></body></html>\n`;
  fs.writeFileSync(path.join(DIR, "board.html"), html, "utf8");
  const mp = path.join(DIR, "nexteda-plugin.json");
  const m = JSON.parse(fs.readFileSync(mp, "utf8"));
  m.contentSha256 = computeContentSha256(DIR, m.files);
  fs.writeFileSync(mp, `${JSON.stringify(m, null, 2)}\n`, "utf8");
  checkOnly();
}

const args = process.argv.slice(2);
if (args.includes("--check")) checkOnly();
else if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await build(args.includes("--node-modules") ? args[args.indexOf("--node-modules") + 1] : null);
}
