#!/usr/bin/env node
// Deterministic Windows resource staging script for NextEDA NSIS packaging.
// Zero third-party dependencies (Node built-ins only).
//
// Stages into `<out>` (mapped to `resources/` via electron-builder extraResources):
//   - `nexteda-host[.exe]` and `nexteda-cred[.exe]`, which it starts from the same directory
//     (verified non-empty and via `--version`)
//   - Official Node 26 LTS `node.exe` (verified via pinned SHA-256, OpenJS Authenticode signature,
//     and `--permission` network-denial probe)
//   - Auto-discovered bare-name `process` plugin executables from `<target-dir>` (e.g. `nexteda-eda-jlceda.exe`)
//   - Whitelist-staged `plugins/<dir>/` (strictly `nexteda-plugin.json` + `manifest.files`, no symlinks/`..`)
//   - Optional minimal batch `ngspice-47` runtime under `ngspice/` (preserving `COPYING`, excluding CC-BY-SA manual)
//   - Generated `THIRD-PARTY-NOTICES.txt`, including the npm packages bundled into the app and the Rust
//     crates compiled into the staged executables (`third-party.mjs`)
//   - Hard build gate: executes `<out>/nexteda-host[.exe] plugins <out>/plugins`
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { fileURLToPath } from "node:url";
import { collectThirdParty, renderPackages } from "./third-party.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));
const BARE_ENTRY_RE = /^[A-Za-z0-9_-]+$/;
const NODE_SCRIPT_EXTS = [".mjs", ".cjs", ".js"];
const PYTHON_SCRIPT_EXTS = [".py"];
const EXE_SUFFIX = process.platform === "win32" ? ".exe" : "";
const SUBPROCESS_TIMEOUT_MS = 30_000;
const HASH_CHUNK_BYTES = 256 * 1024;
const KNOWN_CLI_FLAGS = new Set([
  "--target-dir",
  "--out",
  "--plugins-dir",
  "--node-cache",
  "--node-binary",
  "--ngspice-dir",
  "--with-ngspice",
  "--lean",
  "--with-seed-cache",
  "--seed-cache-dir",
  "--skip-signature-check",
  "--skip-net-probe",
  "--skip-third-party",
  "--skip-host-check",
]);

// Node 25+ reports a denied connect on the socket's "error" event, not as a synchronous throw,
// so the probe waits for the outcome. Without --permission it prints ECONNREFUSED (or ALLOWED).
export const NET_PROBE_SCRIPT =
  "try { const s = require('net').connect(9, '127.0.0.1'); s.on('connect', () => { s.destroy(); console.log('ALLOWED'); }); s.on('error', (e) => console.log(e.code || e.message)); } catch (e) { console.log(e.code || e.message); }";

/** Stream-hash a file with a fixed 256 KiB buffer (avoids 100 MiB RAM spikes on node.exe). */
export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  const buf = Buffer.allocUnsafe(HASH_CHUNK_BYTES);
  const fd = fs.openSync(filePath, "r");
  try {
    while (true) {
      const bytesRead = fs.readSync(fd, buf, 0, buf.length, null);
      if (bytesRead === 0) break;
      hash.update(bytesRead === buf.length ? buf : buf.subarray(0, bytesRead));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

/** Match crates/host/src/plugins.rs `plugin_tool_slug`. */
export function pluginToolSlug(pluginId) {
  if (typeof pluginId !== "string" || !/^[a-z0-9](?:[a-z0-9]|[.-](?=[a-z0-9]))*$/.test(pluginId)) {
    throw new Error(`invalid plugin id for tool namespacing: ${JSON.stringify(pluginId)}`);
  }
  return pluginId.replace(/[.-]/g, "_");
}

/** Match crates/host/src/plugins.rs `compute_plugin_content_sha256` byte-for-byte. */
export function computePluginContentSha256(pluginDir, files) {
  const sorted = [...new Set(files)].sort();
  const hash = crypto.createHash("sha256");
  for (const rel of sorted) {
    const safePath = resolveSafePluginFile(pluginDir, rel);
    const digest = sha256File(safePath);
    hash.update(`${rel}\0${digest}\n`);
  }
  return hash.digest("hex");
}

export function resolveSafePluginFile(rootDir, relPath) {
  if (typeof relPath !== "string" || !relPath.length) {
    throw new Error("empty relative path in plugin manifest");
  }
  if (relPath.includes("\0") || relPath.includes("\\")) {
    throw new Error(`unsafe relative path in manifest: ${relPath}`);
  }
  if (relPath.startsWith("/") || /^[A-Za-z]:/.test(relPath)) {
    throw new Error(`absolute path rejected in manifest: ${relPath}`);
  }
  const parts = relPath.split("/");
  for (const p of parts) {
    if (!p || p === "." || p === "..") {
      throw new Error(`path traversal or empty segment rejected in manifest: ${relPath}`);
    }
  }
  // Check every path component for symlinks/reparse points.
  let cur = rootDir;
  for (let i = 0; i < parts.length; i++) {
    cur = path.join(cur, parts[i]);
    const st = fs.lstatSync(cur);
    if (st.isSymbolicLink()) {
      throw new Error(`symbolic link rejected in plugin tree: ${relPath}`);
    }
    if (i < parts.length - 1 && !st.isDirectory()) {
      throw new Error(`expected directory along path: ${relPath}`);
    }
    if (i === parts.length - 1 && !st.isFile()) {
      throw new Error(`expected regular file in manifest: ${relPath}`);
    }
  }
  return cur;
}

function lstatOrNull(filePath) {
  try {
    return fs.lstatSync(filePath);
  } catch (err) {
    if (err && err.code === "ENOENT") return null;
    throw err;
  }
}

function copyRegularFile(src, dest, { requireNonEmpty = false } = {}) {
  const st = fs.lstatSync(src);
  if (st.isSymbolicLink() || !st.isFile()) {
    throw new Error(`refusing to stage non-regular file or symlink: ${src}`);
  }
  if (requireNonEmpty && st.size === 0) {
    throw new Error(`refusing to stage empty binary: ${src}`);
  }
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  fs.copyFileSync(src, dest);
}

function normalizeForComparison(p) {
  const resolved = path.resolve(p);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

function isSameOrAncestor(candidate, target) {
  const rel = path.relative(normalizeForComparison(candidate), normalizeForComparison(target));
  return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
}

function assertSafeOutDir(outDir, protectedPaths) {
  const resolvedOut = path.resolve(outDir);
  if (path.parse(resolvedOut).root === resolvedOut) {
    throw new Error(`refusing to wipe unsafe outDir (filesystem root): ${resolvedOut}`);
  }
  for (const p of protectedPaths) {
    if (!p) continue;
    if (isSameOrAncestor(resolvedOut, p)) {
      throw new Error(`refusing to wipe unsafe outDir (${resolvedOut}) overlapping ${path.resolve(p)}`);
    }
  }
}

async function downloadFile(url, destPath) {
  fs.mkdirSync(path.dirname(destPath), { recursive: true });
  const tmpPath = `${destPath}.tmp-${process.pid}-${Date.now()}`;
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`download failed (${res.status} ${res.statusText}): ${url}`);
  }
  if (!res.body) {
    throw new Error(`download returned empty body: ${url}`);
  }
  try {
    await pipeline(Readable.fromWeb(res.body), fs.createWriteStream(tmpPath));
    fs.renameSync(tmpPath, destPath);
  } catch (err) {
    fs.rmSync(tmpPath, { force: true });
    throw err;
  }
}

/**
 * Environment for the Windows PowerShell 5.1 child that reads the signature. A PSModulePath
 * inherited from PowerShell 7 (as on GitHub's Windows runners) makes 5.1 fail to load
 * Microsoft.PowerShell.Security, so Get-AuthenticodeSignature returns nothing; drop it and
 * let 5.1 use its own default.
 */
export function authenticodeEnv(baseEnv, exePath) {
  const env = { NEXTEDA_SIG_TARGET: exePath };
  for (const [k, v] of Object.entries(baseEnv)) {
    if (k.toLowerCase() === "psmodulepath" || k === "NEXTEDA_SIG_TARGET") continue;
    env[k] = v;
  }
  return env;
}

export function verifyWindowsAuthenticode(exePath, expectedSubjectPart) {
  const psScript =
    "$sig = Get-AuthenticodeSignature -LiteralPath $env:NEXTEDA_SIG_TARGET; " +
    'Write-Output ("STATUS=" + $sig.Status); ' +
    'Write-Output ("SUBJECT=" + ($sig.SignerCertificate.Subject))';
  const res = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", psScript], {
    env: authenticodeEnv(process.env, exePath),
    encoding: "utf8",
    timeout: SUBPROCESS_TIMEOUT_MS,
  });
  if (res.error || res.status !== 0) {
    const detail = res.error?.message || res.stderr?.trim() || res.stdout?.trim() || "unknown error";
    throw new Error(`Get-AuthenticodeSignature failed for ${exePath}: ${detail}`);
  }
  const statusMatch = res.stdout.match(/^STATUS=(.+)$/m);
  const subjectMatch = res.stdout.match(/^SUBJECT=(.*)$/m);
  const status = statusMatch?.[1]?.trim();
  const subject = subjectMatch?.[1]?.trim() ?? "";
  if (status !== "Valid") {
    const stderr = res.stderr?.trim();
    throw new Error(
      `Authenticode signature invalid for ${exePath}: status=${status || "unknown"}${stderr ? ` (${stderr})` : ""}`,
    );
  }
  if (expectedSubjectPart && !subject.includes(expectedSubjectPart)) {
    throw new Error(
      `Authenticode signer subject mismatch for ${exePath}: got "${subject}", expected "${expectedSubjectPart}"`,
    );
  }
  return { status, subject };
}

export function verifyNodeRuntimeBinary(
  nodePath,
  nodeMeta,
  { skipSignatureCheck = false, skipNetProbe = false } = {},
) {
  const st = fs.lstatSync(nodePath);
  if (st.isSymbolicLink() || !st.isFile()) {
    throw new Error(`node runtime must be a regular file (not symlink): ${nodePath}`);
  }
  const actualSha = sha256File(nodePath);
  if (actualSha !== nodeMeta.sha256) {
    throw new Error(`node runtime SHA-256 mismatch: expected ${nodeMeta.sha256}, got ${actualSha}`);
  }

  let signature = null;
  if (!skipSignatureCheck && process.platform === "win32") {
    signature = verifyWindowsAuthenticode(nodePath, nodeMeta.authenticodeSubjectContains);
  }

  if (!skipNetProbe) {
    const ver = spawnSync(nodePath, ["--version"], {
      encoding: "utf8",
      timeout: SUBPROCESS_TIMEOUT_MS,
    });
    if (ver.error || ver.status !== 0) {
      const detail = ver.error?.message || ver.stderr?.trim() || "unknown error";
      throw new Error(`node --version failed (${ver.status}): ${detail}`);
    }
    const verStr = ver.stdout.trim();
    const majorMatch = verStr.match(/^v(\d+)\./);
    const major = majorMatch ? Number(majorMatch[1]) : 0;
    if (major < nodeMeta.minMajor) {
      throw new Error(`node major version ${major} (${verStr}) is below required ${nodeMeta.minMajor}`);
    }

    const probe = spawnSync(nodePath, ["--permission", "-e", NET_PROBE_SCRIPT], {
      encoding: "utf8",
      timeout: SUBPROCESS_TIMEOUT_MS,
    });
    if (probe.error || probe.status !== 0 || probe.stdout.trim() !== "ERR_ACCESS_DENIED") {
      throw new Error(
        `bundled Node failed --permission network-denial probe: status=${probe.status} error=${probe.error?.message ?? "none"} stdout=${JSON.stringify((probe.stdout ?? "").trim())} stderr=${JSON.stringify((probe.stderr ?? "").trim())}`,
      );
    }
  }

  return { sha256: actualSha, signature };
}

export function stageNgspiceMinimal(ngspiceSourceDir, outNgspiceDir, meta = NGSPICE_META) {
  const rootStat = fs.lstatSync(ngspiceSourceDir);
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    throw new Error(`ngspice source dir must be a real directory: ${ngspiceSourceDir}`);
  }
  const prefixed = path.join(ngspiceSourceDir, meta.binaryArchive.rootPrefix);
  const prefixedStat = lstatOrNull(prefixed);
  const baseDir =
    prefixedStat && !prefixedStat.isSymbolicLink() && prefixedStat.isDirectory()
      ? prefixed
      : ngspiceSourceDir;

  const includeRes = meta.whitelist.includePatterns.map((p) => new RegExp(p, "i"));
  const excludeRes = meta.whitelist.excludePatterns.map((p) => new RegExp(p, "i"));
  const staged = new Set();

  function walk(absDir, relPrefix) {
    const entries = fs
      .readdirSync(absDir, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const absPath = path.join(absDir, entry.name);
      const st = fs.lstatSync(absPath);
      if (st.isSymbolicLink()) {
        throw new Error(`symlink rejected in ngspice source tree: ${absPath}`);
      }
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (st.isDirectory()) {
        walk(absPath, rel);
      } else if (st.isFile()) {
        if (excludeRes.some((r) => r.test(rel))) continue;
        if (!includeRes.some((r) => r.test(rel))) continue;
        const targetRel = /^(?:docs\/)?COPYING$/i.test(rel) ? "docs/COPYING" : rel;
        copyRegularFile(absPath, path.join(outNgspiceDir, targetRel));
        staged.add(targetRel);
      }
    }
  }

  walk(baseDir, "");

  for (const req of meta.whitelist.requiredFiles) {
    if (!staged.has(req)) {
      throw new Error(`minimal ngspice staging missing required file: ${req}`);
    }
  }
  if (!staged.has("docs/COPYING")) {
    throw new Error("minimal ngspice staging missing required license file: docs/COPYING (or root COPYING)");
  }
  return [...staged].sort();
}

export function parseHostPluginsOutput(stdout) {
  const ids = new Set();
  for (const rawLine of String(stdout ?? "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const id = line.split("\t")[0]?.trim();
    if (id) ids.add(id);
  }
  return ids;
}

export function stageSeedCache(seedCacheSrcDir, outSeedDir) {
  const rootStat = fs.lstatSync(seedCacheSrcDir);
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    throw new Error(`seed-cache source dir must be a real directory: ${seedCacheSrcDir}`);
  }
  const indexSrc = path.join(seedCacheSrcDir, "marketplace.json");
  const indexStat = lstatOrNull(indexSrc);
  if (!indexStat || indexStat.isSymbolicLink() || !indexStat.isFile()) {
    throw new Error(`seed-cache missing regular marketplace.json: ${indexSrc}`);
  }
  const index = JSON.parse(fs.readFileSync(indexSrc, "utf8"));
  if (!Array.isArray(index.plugins) || index.plugins.length === 0) {
    throw new Error(`seed-cache marketplace.json must list at least one plugin entry: ${indexSrc}`);
  }

  fs.mkdirSync(outSeedDir, { recursive: true });
  copyRegularFile(indexSrc, path.join(outSeedDir, "marketplace.json"), { requireNonEmpty: true });

  const rootsSrc = path.join(seedCacheSrcDir, "trust-roots.json");
  const rootsStat = lstatOrNull(rootsSrc);
  if (rootsStat) {
    if (rootsStat.isSymbolicLink() || !rootsStat.isFile()) {
      throw new Error(`seed-cache trust-roots.json must be a regular file: ${rootsSrc}`);
    }
    copyRegularFile(rootsSrc, path.join(outSeedDir, "trust-roots.json"), { requireNonEmpty: true });
  }

  const staged = [];
  const seenIds = new Set();
  for (const entry of index.plugins) {
    if (!entry || typeof entry.id !== "string" || typeof entry.source !== "string") {
      throw new Error("seed-cache marketplace.json contains an entry missing id or source");
    }
    if (seenIds.has(entry.id)) {
      throw new Error(`duplicate seed-cache plugin id: ${entry.id}`);
    }
    seenIds.add(entry.id);
    if (/^[a-z]+:\/\//i.test(entry.source)) {
      throw new Error(
        `seed-cache entry ${entry.id} must use a local relative archive path, not URL: ${entry.source}`,
      );
    }
    const safeSrc = resolveSafePluginFile(seedCacheSrcDir, entry.source);
    const actualSha = sha256File(safeSrc);
    if (typeof entry.archiveSha256 === "string" && entry.archiveSha256 !== actualSha) {
      throw new Error(
        `seed-cache archiveSha256 mismatch for ${entry.id}: expected ${entry.archiveSha256}, got ${actualSha}`,
      );
    }
    copyRegularFile(safeSrc, path.join(outSeedDir, ...entry.source.split("/")), { requireNonEmpty: true });
    staged.push({
      id: entry.id,
      version: entry.version ?? "0.0.0",
      source: entry.source,
      archiveSha256: actualSha,
    });
  }
  return staged;
}

export function buildThirdPartyNotices({
  stagedPlugins,
  seedCacheEntries = [],
  lean = false,
  nodeMeta,
  ngspiceMeta,
  withNgspice,
  thirdParty = null,
}) {
  const lines = [
    "NextEDA — Third-Party Software & License Notices",
    "================================================",
    "",
    "1. NextEDA Core & Official Plugins",
    "   License: Apache-2.0 (see repository LICENSE)",
    "",
    `2. Node.js Runtime (${nodeMeta.version}, ${nodeMeta.platform})`,
    `   License: ${nodeMeta.license}`,
    `   Source: ${nodeMeta.url}`,
    `   SHA-256: ${nodeMeta.sha256}`,
    `   License text (including the third-party code Node.js bundles): https://github.com/nodejs/node/blob/${nodeMeta.version}/LICENSE`,
    "",
    "3. Electron / Chromium Runtime",
    "   License: MIT / BSD-3-Clause (see bundled LICENSES.chromium.html & LICENSE in application directory)",
    "",
  ];

  if (withNgspice) {
    lines.push(
      `4. ngspice-${ngspiceMeta.version} Minimal Batch Runtime (ngspice/)`,
      `   License: ${ngspiceMeta.license}`,
      "   Notice File: resources/ngspice/docs/COPYING",
      `   Upstream Binary Archive: ${ngspiceMeta.binaryArchive.filename} (SHA-256: ${ngspiceMeta.binaryArchive.sha256})`,
      `   Corresponding Source Archive: ${ngspiceMeta.sourceArchive.filename} (SHA-256: ${ngspiceMeta.sourceArchive.sha256})`,
      `   Upstream Source URL: ${ngspiceMeta.sourceArchive.url}`,
      `   Compliance: ${ngspiceMeta.sourceArchive.complianceNote}`,
      "",
    );
  }

  lines.push("Built-in Staged Plugins", "-----------------------");
  if (lean && stagedPlugins.length === 0) {
    lines.push(
      "- None (lean unbundled installer; plugins install on demand from signed registry or seed-cache)",
    );
  }
  for (const p of stagedPlugins) {
    lines.push(`- ${p.id} v${p.version} (${p.kind}) — License: ${p.license}`);
    if (p.licenseRel) {
      lines.push(`  License File: resources/plugins/${p.dir}/${p.licenseRel}`);
    }
    if (p.noticeText) {
      lines.push("  NOTICE:");
      for (const nl of p.noticeText.replace(/\r/g, "").trim().split("\n")) {
        lines.push(`    ${nl}`);
      }
    }
  }
  if (seedCacheEntries.length > 0) {
    lines.push(
      "",
      "Offline Seed-Cache Packages (resources/seed-cache/)",
      "---------------------------------------------------",
    );
    for (const s of seedCacheEntries) {
      lines.push(`- ${s.id} v${s.version} (${s.source}, SHA-256: ${s.archiveSha256})`);
    }
  }
  lines.push("");
  if (thirdParty) {
    lines.push(
      ...renderPackages("npm packages bundled into the application (app.asar)", thirdParty.npm),
      ...renderPackages(`Rust crates compiled into the executables (${thirdParty.target})`, thirdParty.rust),
    );
  } else {
    lines.push(
      "npm packages and Rust crates: NOT LISTED (staged with --skip-third-party; never ship this build)",
      "",
    );
  }
  return `${lines.join("\n")}\n`;
}

export async function stageResources(opts) {
  const repoRoot = path.resolve(opts.repoRoot ?? DEFAULT_REPO_ROOT);
  const lean = Boolean(opts.lean);
  const pluginsSrcRoot = lean ? null : path.resolve(opts.pluginsDir ?? path.join(repoRoot, "plugins"));
  const targetDir = path.resolve(opts.targetDir);
  const outDir = path.resolve(opts.outDir);
  const exeSuffix = opts.exeSuffix ?? EXE_SUFFIX;
  const nodeMeta = opts.nodeMeta ?? NODE_META;
  const ngspiceMeta = opts.ngspiceMeta ?? NGSPICE_META;
  const nodeCacheDir = opts.nodeBinary
    ? null
    : path.resolve(opts.nodeCache ?? path.join(outDir, "..", ".node-cache"));

  assertSafeOutDir(outDir, [
    repoRoot,
    targetDir,
    pluginsSrcRoot,
    opts.withSeedCache ? opts.seedCacheDir : null,
    opts.withNgspice ? opts.ngspiceDir : null,
    opts.nodeBinary,
    nodeCacheDir,
  ]);

  // Clean and recreate staging output directory cleanly.
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  // 1. Stage nexteda-host and nexteda-cred (must be non-empty regular files) and verify --version.
  const hostName = `nexteda-host${exeSuffix}`;
  const hostDest = path.join(outDir, hostName);
  for (const [name, what] of [
    [hostName, "host"],
    [`nexteda-cred${exeSuffix}`, "credential helper"],
  ]) {
    const src = path.join(targetDir, name);
    if (!lstatOrNull(src)) {
      throw new Error(`missing ${what} binary: ${src}`);
    }
    const dest = path.join(outDir, name);
    copyRegularFile(src, dest, { requireNonEmpty: true });
    if (!opts.skipHostCheck) {
      const ver = spawnSync(dest, ["--version"], {
        encoding: "utf8",
        timeout: SUBPROCESS_TIMEOUT_MS,
      });
      if (ver.error || ver.status !== 0) {
        const detail = ver.error?.message || ver.stderr?.trim() || "unknown error";
        throw new Error(`staged ${name} --version failed (${ver.status}): ${detail}`);
      }
    }
  }

  // 2. Stage and verify pinned Node 26 LTS runtime (hashing only once on valid cache hit).
  const verifyNodeOpts = {
    skipSignatureCheck: Boolean(opts.skipSignatureCheck),
    skipNetProbe: Boolean(opts.skipNetProbe),
  };
  let nodeSrcPath = opts.nodeBinary ? path.resolve(opts.nodeBinary) : null;
  let nodeVerify;
  if (nodeSrcPath) {
    nodeVerify = verifyNodeRuntimeBinary(nodeSrcPath, nodeMeta, verifyNodeOpts);
  } else {
    const cachedFile = path.join(nodeCacheDir, `${nodeMeta.version}-${nodeMeta.filename}`);
    const cachedStat = lstatOrNull(cachedFile);
    if (cachedStat && (cachedStat.isSymbolicLink() || !cachedStat.isFile())) {
      throw new Error(`cached node runtime must be a regular file (not symlink): ${cachedFile}`);
    }
    if (cachedStat) {
      try {
        nodeVerify = verifyNodeRuntimeBinary(cachedFile, nodeMeta, verifyNodeOpts);
      } catch (err) {
        if (!String(err?.message ?? "").includes("node runtime SHA-256 mismatch")) {
          throw err;
        }
        await downloadFile(nodeMeta.url, cachedFile);
        nodeVerify = verifyNodeRuntimeBinary(cachedFile, nodeMeta, verifyNodeOpts);
      }
    } else {
      await downloadFile(nodeMeta.url, cachedFile);
      nodeVerify = verifyNodeRuntimeBinary(cachedFile, nodeMeta, verifyNodeOpts);
    }
    nodeSrcPath = cachedFile;
  }
  const nodeDest = path.join(outDir, opts.nodeFilename ?? nodeMeta.filename);
  copyRegularFile(nodeSrcPath, nodeDest, { requireNonEmpty: true });

  // 3. Whitelist-stage plugins/ (unless --lean unbundled mode) and optional offline seed-cache/.
  const stagedPlugins = [];
  const bareExecutables = new Set();
  const pluginsOutRoot = path.join(outDir, "plugins");

  if (!lean) {
    const pluginsSrcStat = fs.lstatSync(pluginsSrcRoot);
    if (pluginsSrcStat.isSymbolicLink() || !pluginsSrcStat.isDirectory()) {
      throw new Error(`plugins source dir must be a real directory: ${pluginsSrcRoot}`);
    }
    fs.mkdirSync(pluginsOutRoot, { recursive: true });

    const pluginDirs = fs
      .readdirSync(pluginsSrcRoot, { withFileTypes: true })
      .filter((e) => !e.isSymbolicLink() && e.isDirectory())
      .map((e) => e.name)
      .sort();

    const seenIds = new Set();
    const seenSlugs = new Map();

    for (const dirName of pluginDirs) {
      const srcPluginDir = path.join(pluginsSrcRoot, dirName);
      const manifestSrc = path.join(srcPluginDir, "nexteda-plugin.json");
      const manifestStat = lstatOrNull(manifestSrc);
      if (!manifestStat) continue;
      if (manifestStat.isSymbolicLink() || !manifestStat.isFile()) {
        throw new Error(`symlink or non-file manifest rejected: ${manifestSrc}`);
      }
      const manifest = JSON.parse(fs.readFileSync(manifestSrc, "utf8"));
      if (!manifest.id || !Array.isArray(manifest.files) || typeof manifest.contentSha256 !== "string") {
        throw new Error(`invalid plugin manifest at ${manifestSrc}`);
      }
      if (seenIds.has(manifest.id)) {
        throw new Error(`duplicate plugin id: ${manifest.id}`);
      }
      seenIds.add(manifest.id);
      const slug = pluginToolSlug(manifest.id);
      if (seenSlugs.has(slug)) {
        throw new Error(
          `tool namespace slug collision: ${manifest.id} and ${seenSlugs.get(slug)} both map to "${slug}"`,
        );
      }
      seenSlugs.set(slug, manifest.id);

      const uniqueFiles = [...new Set(manifest.files)];

      // Verify source integrity BEFORE copying.
      const actualSrcSha = computePluginContentSha256(srcPluginDir, uniqueFiles);
      if (actualSrcSha !== manifest.contentSha256) {
        throw new Error(
          `plugin ${manifest.id} contentSha256 mismatch before staging: manifest=${manifest.contentSha256} actual=${actualSrcSha}`,
        );
      }

      const destPluginDir = path.join(pluginsOutRoot, dirName);
      fs.mkdirSync(destPluginDir, { recursive: true });
      copyRegularFile(manifestSrc, path.join(destPluginDir, "nexteda-plugin.json"));

      let noticeText = null;
      let licenseRel = null;
      for (const rel of uniqueFiles) {
        const safeSrc = resolveSafePluginFile(srcPluginDir, rel);
        const destFile = path.join(destPluginDir, ...rel.split("/"));
        copyRegularFile(safeSrc, destFile);
        if (rel === "NOTICE" || rel === "NOTICE.txt") {
          noticeText = fs.readFileSync(safeSrc, "utf8");
        } else if (rel === "LICENSE" || rel === "LICENSE.txt") {
          licenseRel = rel;
        }
      }

      // Re-verify staged copy integrity.
      const stagedSha = computePluginContentSha256(destPluginDir, uniqueFiles);
      if (stagedSha !== manifest.contentSha256) {
        throw new Error(`plugin ${manifest.id} contentSha256 mismatch after staging`);
      }

      // Validate wasm & process plugin entries (Node, Python, WASM, or bare native executables).
      if (manifest.kind === "wasm") {
        if (typeof manifest.entry !== "string" || !manifest.entry.endsWith(".wasm")) {
          throw new Error(
            `wasm plugin ${manifest.id} entry ${JSON.stringify(manifest.entry)} must end with .wasm`,
          );
        }
        if (!uniqueFiles.includes(manifest.entry)) {
          throw new Error(
            `wasm plugin ${manifest.id} entry ${JSON.stringify(manifest.entry)} is not listed in manifest.files`,
          );
        }
        const perms = manifest.permissions ?? {};
        if (
          perms.filesystem !== "none" ||
          (perms.output && perms.output !== "none") ||
          perms.network !== "none"
        ) {
          throw new Error(
            `wasm plugin ${manifest.id} must declare pure-compute permissions (filesystem/output/network = none)`,
          );
        }
      } else if (manifest.kind === "process") {
        if (typeof manifest.entry !== "string" || !manifest.entry.length) {
          throw new Error(`process plugin ${manifest.id} has no entry`);
        }
        if (BARE_ENTRY_RE.test(manifest.entry)) {
          const binName = `${manifest.entry}${exeSuffix}`;
          const binSrc = path.join(targetDir, binName);
          if (!lstatOrNull(binSrc)) {
            throw new Error(`missing bare-name process plugin executable for ${manifest.id}: ${binSrc}`);
          }
          if (bareExecutables.has(binName)) {
            throw new Error(`duplicate bare-name process plugin executable claimed: ${binName}`);
          }
          copyRegularFile(binSrc, path.join(outDir, binName), { requireNonEmpty: true });
          bareExecutables.add(binName);
        } else if (NODE_SCRIPT_EXTS.some((ext) => manifest.entry.endsWith(ext))) {
          if (!uniqueFiles.includes(manifest.entry)) {
            throw new Error(
              `process plugin ${manifest.id} entry ${JSON.stringify(manifest.entry)} is not listed in manifest.files`,
            );
          }
          const extBins = manifest.permissions?.externalBinary;
          if (!Array.isArray(extBins) || !extBins.includes("node")) {
            throw new Error(
              `process plugin ${manifest.id} runs a Node script without declaring externalBinary "node"`,
            );
          }
        } else if (PYTHON_SCRIPT_EXTS.some((ext) => manifest.entry.endsWith(ext))) {
          if (!uniqueFiles.includes(manifest.entry)) {
            throw new Error(
              `process plugin ${manifest.id} entry ${JSON.stringify(manifest.entry)} is not listed in manifest.files`,
            );
          }
          const extBins = manifest.permissions?.externalBinary;
          if (!Array.isArray(extBins) || (!extBins.includes("python") && !extBins.includes("python3"))) {
            throw new Error(
              `process plugin ${manifest.id} runs a Python script without declaring externalBinary "python"`,
            );
          }
        } else {
          throw new Error(
            `process plugin ${manifest.id} entry ${JSON.stringify(manifest.entry)} is neither a bare executable nor a supported Node/Python script`,
          );
        }
      }

      stagedPlugins.push({
        dir: dirName,
        id: manifest.id,
        version: manifest.version,
        kind: manifest.kind,
        license: manifest.license,
        fileCount: uniqueFiles.length,
        licenseRel,
        noticeText,
      });
    }

    if (stagedPlugins.length === 0) {
      throw new Error(`no valid plugins found in ${pluginsSrcRoot}`);
    }
  }

  let seedCacheEntries = [];
  if (opts.withSeedCache) {
    if (!opts.seedCacheDir) {
      throw new Error("--with-seed-cache requires --seed-cache-dir <dir>");
    }
    seedCacheEntries = stageSeedCache(path.resolve(opts.seedCacheDir), path.join(outDir, "seed-cache"));
  }

  // 4. Optional minimal ngspice-47 batch runtime staging.
  let ngspiceFiles = [];
  if (opts.withNgspice) {
    if (!opts.ngspiceDir) {
      throw new Error("--with-ngspice requires --ngspice-dir <extracted-dir>");
    }
    ngspiceFiles = stageNgspiceMinimal(
      path.resolve(opts.ngspiceDir),
      path.join(outDir, "ngspice"),
      ngspiceMeta,
    );
  }

  // 5. Hard build gate: run staged nexteda-host plugins <out>/plugins (when non-lean).
  if (!lean && !opts.skipHostCheck) {
    const check = spawnSync(hostDest, ["plugins", pluginsOutRoot], {
      encoding: "utf8",
      timeout: SUBPROCESS_TIMEOUT_MS,
    });
    if (check.error || check.status !== 0) {
      const detail = check.error?.message || check.stderr?.trim() || check.stdout?.trim() || "unknown error";
      throw new Error(`staged host plugin verification failed (${check.status}): ${detail}`);
    }
    const reportedIds = parseHostPluginsOutput(check.stdout);
    for (const p of stagedPlugins) {
      if (!reportedIds.has(p.id)) {
        throw new Error(`staged host plugins output missing expected plugin id: ${p.id}`);
      }
    }
    if (reportedIds.size !== stagedPlugins.length) {
      throw new Error(
        `staged host plugins count mismatch: host reported ${reportedIds.size}, staged ${stagedPlugins.length}`,
      );
    }
  }

  // 6. Generate THIRD-PARTY-NOTICES.txt: our plugins, the runtimes, and the npm packages and Rust crates
  // inside the app bundle and the staged executables (fails when one of them states no license).
  const thirdParty =
    opts.thirdParty ??
    (opts.skipThirdParty
      ? null
      : collectThirdParty({
          repoRoot,
          bins: [
            "nexteda-host",
            "nexteda-cred",
            ...[...bareExecutables].map((b) => b.slice(0, b.length - exeSuffix.length)),
          ],
        }));
  const notices = buildThirdPartyNotices({
    stagedPlugins,
    seedCacheEntries,
    lean,
    nodeMeta,
    ngspiceMeta,
    withNgspice: Boolean(opts.withNgspice),
    thirdParty,
  });
  fs.writeFileSync(path.join(outDir, "THIRD-PARTY-NOTICES.txt"), notices, "utf8");

  return {
    outDir,
    lean,
    hostBinary: hostName,
    nodeSha256: nodeVerify.sha256,
    bareExecutables: [...bareExecutables].sort(),
    stagedPlugins: stagedPlugins.map(({ noticeText: _n, licenseRel: _l, ...rest }) => rest),
    seedCacheCount: seedCacheEntries.length,
    ngspiceFileCount: ngspiceFiles.length,
    thirdPartyCounts: thirdParty ? { npm: thirdParty.npm.length, rust: thirdParty.rust.length } : null,
  };
}

function requireArgValue(argv, index, flag) {
  const val = argv[index + 1];
  if (val === undefined || val === "" || KNOWN_CLI_FLAGS.has(val)) {
    throw new Error(`${flag} requires a value`);
  }
  return val;
}

export function parseCliArgs(argv) {
  const opts = {
    lean: false,
    withSeedCache: false,
    withNgspice: false,
    skipSignatureCheck: false,
    skipNetProbe: false,
    skipHostCheck: false,
    skipThirdParty: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--target-dir") {
      opts.targetDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--out") {
      opts.outDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--plugins-dir") {
      opts.pluginsDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--node-cache") {
      opts.nodeCache = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--node-binary") {
      opts.nodeBinary = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--ngspice-dir") {
      opts.ngspiceDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--seed-cache-dir") {
      opts.seedCacheDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--lean") opts.lean = true;
    else if (a === "--with-seed-cache") opts.withSeedCache = true;
    else if (a === "--with-ngspice") opts.withNgspice = true;
    else if (a === "--skip-signature-check") opts.skipSignatureCheck = true;
    else if (a === "--skip-net-probe") opts.skipNetProbe = true;
    else if (a === "--skip-host-check") opts.skipHostCheck = true;
    else if (a === "--skip-third-party") opts.skipThirdParty = true;
    else throw new Error(`unknown argument: ${a}`);
  }
  if (!opts.targetDir) throw new Error("--target-dir is required");
  if (!opts.outDir) throw new Error("--out is required");
  return opts;
}

const isMain =
  process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));
if (isMain) {
  stageResources(parseCliArgs(process.argv.slice(2)))
    .then((summary) => {
      console.log(JSON.stringify(summary, null, 2));
    })
    .catch((err) => {
      console.error(`stage-resources FAILED: ${err.message || err}`);
      process.exit(1);
    });
}
