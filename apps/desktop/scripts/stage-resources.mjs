#!/usr/bin/env node
// Deterministic Windows resource staging script for NextEDA NSIS packaging.
// Zero third-party dependencies (Node built-ins only).
//
// Stages into `<out>` (mapped to `resources/` via electron-builder extraResources):
//   - `nexteda-host[.exe]` (verified via `--version`)
//   - Official Node 26 LTS `node.exe` (verified via pinned SHA-256, OpenJS Authenticode signature,
//     and `--permission` network-denial probe)
//   - Auto-discovered bare-name `process` plugin executables from `<target-dir>` (e.g. `nexteda-eda-jlceda.exe`)
//   - Whitelist-staged `plugins/<dir>/` (strictly `nexteda-plugin.json` + `manifest.files`, no symlinks/`..`)
//   - Optional minimal batch `ngspice-47` runtime under `ngspice/` (preserving `COPYING`, excluding CC-BY-SA manual)
//   - Generated `THIRD-PARTY-NOTICES.txt`
//   - Hard build gate: executes `<out>/nexteda-host[.exe] plugins <out>/plugins`
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));
const BARE_ENTRY_RE = /^[A-Za-z0-9_-]+$/;
const EXE_SUFFIX = process.platform === "win32" ? ".exe" : "";

export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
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

function copyRegularFile(src, dest) {
  const st = fs.lstatSync(src);
  if (st.isSymbolicLink() || !st.isFile()) {
    throw new Error(`refusing to stage non-regular file or symlink: ${src}`);
  }
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  fs.copyFileSync(src, dest);
}

async function downloadFile(url, destPath) {
  fs.mkdirSync(path.dirname(destPath), { recursive: true });
  const tmpPath = `${destPath}.tmp-${process.pid}`;
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(`download failed (${res.status} ${res.statusText}): ${url}`);
  }
  const buf = Buffer.from(await res.arrayBuffer());
  fs.writeFileSync(tmpPath, buf);
  fs.renameSync(tmpPath, destPath);
}

export function verifyWindowsAuthenticode(exePath, expectedSubjectPart) {
  const psScript =
    "$sig = Get-AuthenticodeSignature -FilePath $env:NEXTEDA_SIG_TARGET; " +
    'Write-Output ("STATUS=" + $sig.Status); ' +
    'Write-Output ("SUBJECT=" + ($sig.SignerCertificate.Subject))';
  const res = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", psScript], {
    env: { ...process.env, NEXTEDA_SIG_TARGET: exePath },
    encoding: "utf8",
  });
  if (res.status !== 0) {
    throw new Error(`Get-AuthenticodeSignature failed for ${exePath}: ${res.stderr}`);
  }
  const statusMatch = res.stdout.match(/^STATUS=(.+)$/m);
  const subjectMatch = res.stdout.match(/^SUBJECT=(.*)$/m);
  const status = statusMatch?.[1]?.trim();
  const subject = subjectMatch?.[1]?.trim() ?? "";
  if (status !== "Valid") {
    throw new Error(`Authenticode signature invalid for ${exePath}: status=${status ?? "unknown"}`);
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
  const actualSha = sha256File(nodePath);
  if (actualSha !== nodeMeta.sha256) {
    throw new Error(`node runtime SHA-256 mismatch: expected ${nodeMeta.sha256}, got ${actualSha}`);
  }

  let signature = null;
  if (!skipSignatureCheck && process.platform === "win32") {
    signature = verifyWindowsAuthenticode(nodePath, nodeMeta.authenticodeSubjectContains);
  }

  if (!skipNetProbe) {
    const ver = spawnSync(nodePath, ["--version"], { encoding: "utf8" });
    if (ver.status !== 0) {
      throw new Error(`node --version failed (${ver.status}): ${ver.stderr}`);
    }
    const verStr = ver.stdout.trim();
    const majorMatch = verStr.match(/^v(\d+)\./);
    const major = majorMatch ? Number(majorMatch[1]) : 0;
    if (major < nodeMeta.minMajor) {
      throw new Error(`node major version ${major} (${verStr}) is below required ${nodeMeta.minMajor}`);
    }

    const probe = spawnSync(
      nodePath,
      [
        "--permission",
        "-e",
        "try { require('net').connect(9, '127.0.0.1'); console.log('ALLOWED'); } catch (e) { console.log(e.code || e.message); }",
      ],
      { encoding: "utf8" },
    );
    if (probe.status !== 0 || probe.stdout.trim() !== "ERR_ACCESS_DENIED") {
      throw new Error(
        `bundled Node failed --permission network-denial probe: status=${probe.status} stdout=${JSON.stringify(probe.stdout.trim())} stderr=${JSON.stringify(probe.stderr.trim())}`,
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
  const baseDir =
    fs.existsSync(prefixed) &&
    !fs.lstatSync(prefixed).isSymbolicLink() &&
    fs.lstatSync(prefixed).isDirectory()
      ? prefixed
      : ngspiceSourceDir;

  const includeRes = meta.whitelist.includePatterns.map((p) => new RegExp(p, "i"));
  const excludeRes = meta.whitelist.excludePatterns.map((p) => new RegExp(p, "i"));
  const staged = [];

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
        const targetRel = /^COPYING$/i.test(rel) ? "docs/COPYING" : rel;
        copyRegularFile(absPath, path.join(outNgspiceDir, targetRel));
        staged.push(targetRel);
      }
    }
  }

  walk(baseDir, "");

  for (const req of meta.whitelist.requiredFiles) {
    if (!staged.includes(req)) {
      throw new Error(`minimal ngspice staging missing required file: ${req}`);
    }
  }
  if (!staged.includes("docs/COPYING")) {
    throw new Error("minimal ngspice staging missing required license file: docs/COPYING (or root COPYING)");
  }
  return staged.sort();
}

export function buildThirdPartyNotices({ stagedPlugins, nodeMeta, ngspiceMeta, withNgspice }) {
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
      `   Compliance: ${ngspiceMeta.sourceArchive.complianceNote}`,
      "",
    );
  }

  lines.push("Built-in Staged Plugins", "-----------------------");
  for (const p of stagedPlugins) {
    lines.push(`- ${p.id} v${p.version} (${p.kind}) — License: ${p.license}`);
    if (p.noticeText) {
      lines.push("  NOTICE:");
      for (const nl of p.noticeText.replace(/\r/g, "").trim().split("\n")) {
        lines.push(`    ${nl}`);
      }
    }
  }
  lines.push("");
  return `${lines.join("\n")}\n`;
}

export async function stageResources(opts) {
  const repoRoot = path.resolve(opts.repoRoot ?? DEFAULT_REPO_ROOT);
  const pluginsSrcRoot = path.resolve(opts.pluginsDir ?? path.join(repoRoot, "plugins"));
  const targetDir = path.resolve(opts.targetDir);
  const outDir = path.resolve(opts.outDir);
  const exeSuffix = opts.exeSuffix ?? EXE_SUFFIX;
  const nodeMeta = opts.nodeMeta ?? NODE_META;
  const ngspiceMeta = opts.ngspiceMeta ?? NGSPICE_META;

  // Clean and recreate staging output directory cleanly.
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  // 1. Stage nexteda-host binary and verify --version (unless custom verifier skipped in unit mock).
  const hostName = `nexteda-host${exeSuffix}`;
  const hostSrc = path.join(targetDir, hostName);
  if (!fs.existsSync(hostSrc)) {
    throw new Error(`missing host binary: ${hostSrc}`);
  }
  const hostDest = path.join(outDir, hostName);
  copyRegularFile(hostSrc, hostDest);
  if (!opts.skipHostCheck) {
    const ver = spawnSync(hostDest, ["--version"], { encoding: "utf8" });
    if (ver.status !== 0) {
      throw new Error(`staged ${hostName} --version failed (${ver.status}): ${ver.stderr}`);
    }
  }

  // 2. Stage and verify pinned Node 26 LTS runtime.
  let nodeSrcPath = opts.nodeBinary ? path.resolve(opts.nodeBinary) : null;
  if (!nodeSrcPath) {
    const cacheDir = path.resolve(opts.nodeCache ?? path.join(outDir, "..", ".node-cache"));
    const cachedFile = path.join(cacheDir, `${nodeMeta.version}-${nodeMeta.filename}`);
    if (!fs.existsSync(cachedFile) || sha256File(cachedFile) !== nodeMeta.sha256) {
      await downloadFile(nodeMeta.url, cachedFile);
    }
    nodeSrcPath = cachedFile;
  }
  const nodeVerify = verifyNodeRuntimeBinary(nodeSrcPath, nodeMeta, {
    skipSignatureCheck: Boolean(opts.skipSignatureCheck),
    skipNetProbe: Boolean(opts.skipNetProbe),
  });
  const nodeDest = path.join(outDir, opts.nodeFilename ?? nodeMeta.filename);
  copyRegularFile(nodeSrcPath, nodeDest);

  // 3. Whitelist-stage plugins/ and auto-discover bare-name process plugin executables.
  const pluginsOutRoot = path.join(outDir, "plugins");
  fs.mkdirSync(pluginsOutRoot, { recursive: true });

  const pluginDirs = fs
    .readdirSync(pluginsSrcRoot, { withFileTypes: true })
    .filter((e) => !e.isSymbolicLink() && e.isDirectory())
    .map((e) => e.name)
    .sort();

  const stagedPlugins = [];
  const bareExecutables = [];

  for (const dirName of pluginDirs) {
    const srcPluginDir = path.join(pluginsSrcRoot, dirName);
    const manifestSrc = path.join(srcPluginDir, "nexteda-plugin.json");
    if (!fs.existsSync(manifestSrc)) continue;
    const manifestStat = fs.lstatSync(manifestSrc);
    if (manifestStat.isSymbolicLink() || !manifestStat.isFile()) {
      throw new Error(`symlink or non-file manifest rejected: ${manifestSrc}`);
    }
    const manifest = JSON.parse(fs.readFileSync(manifestSrc, "utf8"));
    if (!manifest.id || !Array.isArray(manifest.files) || typeof manifest.contentSha256 !== "string") {
      throw new Error(`invalid plugin manifest at ${manifestSrc}`);
    }

    // Verify source integrity BEFORE copying.
    const actualSrcSha = computePluginContentSha256(srcPluginDir, manifest.files);
    if (actualSrcSha !== manifest.contentSha256) {
      throw new Error(
        `plugin ${manifest.id} contentSha256 mismatch before staging: manifest=${manifest.contentSha256} actual=${actualSrcSha}`,
      );
    }

    const destPluginDir = path.join(pluginsOutRoot, dirName);
    fs.mkdirSync(destPluginDir, { recursive: true });
    copyRegularFile(manifestSrc, path.join(destPluginDir, "nexteda-plugin.json"));

    let noticeText = null;
    for (const rel of manifest.files) {
      const safeSrc = resolveSafePluginFile(srcPluginDir, rel);
      const destFile = path.join(destPluginDir, ...rel.split("/"));
      copyRegularFile(safeSrc, destFile);
      if (rel === "NOTICE") {
        noticeText = fs.readFileSync(safeSrc, "utf8");
      }
    }

    // Re-verify staged copy integrity.
    const stagedSha = computePluginContentSha256(destPluginDir, manifest.files);
    if (stagedSha !== manifest.contentSha256) {
      throw new Error(`plugin ${manifest.id} contentSha256 mismatch after staging`);
    }

    // Auto-discover bare-name native process executables (e.g. nexteda-eda-jlceda, nexteda-datasheet, nexteda-ngspice).
    if (
      manifest.kind === "process" &&
      typeof manifest.entry === "string" &&
      BARE_ENTRY_RE.test(manifest.entry)
    ) {
      const binName = `${manifest.entry}${exeSuffix}`;
      const binSrc = path.join(targetDir, binName);
      if (!fs.existsSync(binSrc)) {
        throw new Error(`missing bare-name process plugin executable for ${manifest.id}: ${binSrc}`);
      }
      copyRegularFile(binSrc, path.join(outDir, binName));
      bareExecutables.push(binName);
    }

    stagedPlugins.push({
      dir: dirName,
      id: manifest.id,
      version: manifest.version,
      kind: manifest.kind,
      license: manifest.license,
      fileCount: manifest.files.length,
      noticeText,
    });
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

  // 5. Hard build gate: run staged nexteda-host plugins <out>/plugins.
  if (!opts.skipHostCheck) {
    const check = spawnSync(hostDest, ["plugins", pluginsOutRoot], { encoding: "utf8" });
    if (check.status !== 0) {
      throw new Error(
        `staged host plugin verification failed (${check.status}): ${check.stderr || check.stdout}`,
      );
    }
    for (const p of stagedPlugins) {
      if (!check.stdout.includes(p.id)) {
        throw new Error(`staged host plugins output missing expected plugin id: ${p.id}`);
      }
    }
  }

  // 6. Generate THIRD-PARTY-NOTICES.txt.
  const notices = buildThirdPartyNotices({
    stagedPlugins,
    nodeMeta,
    ngspiceMeta,
    withNgspice: Boolean(opts.withNgspice),
  });
  fs.writeFileSync(path.join(outDir, "THIRD-PARTY-NOTICES.txt"), notices, "utf8");

  return {
    outDir,
    hostBinary: hostName,
    nodeSha256: nodeVerify.sha256,
    bareExecutables: bareExecutables.sort(),
    stagedPlugins: stagedPlugins.map(({ noticeText: _n, ...rest }) => rest),
    ngspiceFileCount: ngspiceFiles.length,
  };
}

function parseCliArgs(argv) {
  const opts = { withNgspice: false, skipSignatureCheck: false, skipNetProbe: false, skipHostCheck: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--target-dir") opts.targetDir = argv[++i];
    else if (a === "--out") opts.outDir = argv[++i];
    else if (a === "--plugins-dir") opts.pluginsDir = argv[++i];
    else if (a === "--node-cache") opts.nodeCache = argv[++i];
    else if (a === "--node-binary") opts.nodeBinary = argv[++i];
    else if (a === "--ngspice-dir") opts.ngspiceDir = argv[++i];
    else if (a === "--with-ngspice") opts.withNgspice = true;
    else if (a === "--skip-signature-check") opts.skipSignatureCheck = true;
    else if (a === "--skip-net-probe") opts.skipNetProbe = true;
    else if (a === "--skip-host-check") opts.skipHostCheck = true;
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
