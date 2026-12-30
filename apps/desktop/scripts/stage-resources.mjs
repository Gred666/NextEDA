#!/usr/bin/env node
// Deterministic Windows resource staging script for NextEDA NSIS packaging.
// Zero third-party dependencies (Node built-ins only).
//
// Stages into `<out>` (mapped to `resources/` via electron-builder extraResources):
//   - `nexteda-host[.exe]` and the programs it starts from the same directory (`HOST_PROGRAMS`)
//     (verified non-empty and via `--version`)
//   - Official Node 26 LTS `node.exe` (verified via pinned SHA-256, OpenJS Authenticode signature,
//     and `--permission` network-denial probe)
//   - `seed-cache/` (`--seed-cache`, from `nexteda-pkg plugin collect`): the signed plugins the application
//     installs on first start like ones from a market. There are no others. `--without-plugins` stages none, for
//     trying out an installer; it is not one to publish. `--same-as target/plugins` refuses a cache that lacks a
//     plugin of this repository, or has another version of it.
//   - Optional minimal batch `ngspice-47` runtime under `programs/ngspice/`, where the host looks for it (#579) (preserving `COPYING`, excluding CC-BY-SA manual)
//   - Generated `THIRD-PARTY-NOTICES.txt`, including the npm packages bundled into the app and the Rust
//     crates compiled into the staged executables (`third-party.mjs`)
//   - Hard build gate: the staged programs start, and `nexteda-pkg` installs the whole seed cache
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { fileURLToPath } from "node:url";
import { sha256File } from "../../../scripts/plugin-files.mjs";
import { collectThirdParty, renderPackages } from "./third-party.mjs";

/** The host and what it starts: keys, installing and the network, WebAssembly plugins, other programs, instruments. */
export const HOST_PROGRAMS = [
  "nexteda-host",
  "nexteda-cred",
  "nexteda-pkg",
  "nexteda-wasm",
  "nexteda-run",
  "nexteda-device",
];

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));
const EXE_SUFFIX = process.platform === "win32" ? ".exe" : "";
const SUBPROCESS_TIMEOUT_MS = 30_000;
const KNOWN_CLI_FLAGS = new Set([
  "--target-dir",
  "--out",
  "--node-cache",
  "--node-binary",
  "--ngspice-dir",
  "--with-ngspice",
  "--seed-cache",
  "--without-plugins",
  "--same-as",
  "--skip-signature-check",
  "--skip-net-probe",
  "--skip-third-party",
  "--skip-host-check",
]);

// Node 25+ reports a denied connect on the socket's "error" event, not as a synchronous throw,
// so the probe waits for the outcome. Without --permission it prints ECONNREFUSED (or ALLOWED).
export const NET_PROBE_SCRIPT =
  "try { const s = require('net').connect(9, '127.0.0.1'); s.on('connect', () => { s.destroy(); console.log('ALLOWED'); }); s.on('error', (e) => console.log(e.code || e.message)); } catch (e) { console.log(e.code || e.message); }";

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

export function buildThirdPartyNotices({
  stagedPlugins,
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
      `4. ngspice-${ngspiceMeta.version} Minimal Batch Runtime (programs/ngspice/)`,
      `   License: ${ngspiceMeta.license}`,
      "   Notice File: resources/programs/ngspice/docs/COPYING",
      `   Upstream Binary Archive: ${ngspiceMeta.binaryArchive.filename} (SHA-256: ${ngspiceMeta.binaryArchive.sha256})`,
      `   Corresponding Source Archive: ${ngspiceMeta.sourceArchive.filename} (SHA-256: ${ngspiceMeta.sourceArchive.sha256})`,
      `   Upstream Source URL: ${ngspiceMeta.sourceArchive.url}`,
      `   Compliance: ${ngspiceMeta.sourceArchive.complianceNote}`,
      "",
    );
  }

  lines.push("Plugins", "-------");
  if (stagedPlugins.length === 0) lines.push("None come with this installer.");
  for (const p of stagedPlugins) {
    lines.push(`- ${p.id} v${p.version} (${p.kind}) — License: ${p.license}`);
    if (p.licenseRel) {
      lines.push(`  License File: resources/seed-cache/packages/${p.id}/${p.licenseRel}`);
    }
    if (p.noticeText) {
      lines.push("  NOTICE:");
      for (const nl of p.noticeText.replace(/\r/g, "").trim().split("\n")) {
        lines.push(`    ${nl}`);
      }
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

function copyTree(src, dest) {
  for (const entry of fs.readdirSync(src, { withFileTypes: true })) {
    const [from, to] = [path.join(src, entry.name), path.join(dest, entry.name)];
    // A link is neither: copyRegularFile refuses it.
    if (entry.isDirectory()) copyTree(from, to);
    else copyRegularFile(from, to);
  }
}

/**
 * Copy a seed cache as `nexteda-pkg plugin collect` writes it, and return what the notices say of each
 * plugin in it. Whether the signatures hold is for the staged `nexteda-pkg` to say (`checkSeedCache`).
 */
export function stageSeedCache(srcDir, destDir) {
  const packagesDir = path.join(srcDir, "packages");
  for (const dir of [srcDir, packagesDir]) {
    if (!lstatOrNull(dir)?.isDirectory()) throw new Error(`seed cache must be a real directory: ${dir}`);
  }
  copyRegularFile(path.join(srcDir, "trust-roots.json"), path.join(destDir, "trust-roots.json"), {
    requireNonEmpty: true,
  });
  const names = fs.readdirSync(packagesDir).sort();
  const ids = names.filter((name) => !name.endsWith(".endorsement.json"));
  if (ids.length === 0) throw new Error(`seed cache holds no packages: ${packagesDir}`);
  const pairs = ids.flatMap((id) => [id, `${id}.endorsement.json`]);
  const odd = [...names.filter((n) => !pairs.includes(n)), ...pairs.filter((n) => !names.includes(n))];
  if (odd.length > 0) throw new Error(`seed cache: ${odd[0]} has no package or no endorsement`);
  return ids.map((id) => {
    const from = path.join(packagesDir, id);
    if (!lstatOrNull(from)?.isDirectory()) throw new Error(`seed cache: ${from} is not a folder`);
    copyTree(from, path.join(destDir, "packages", id));
    const signed = `${id}.endorsement.json`;
    copyRegularFile(path.join(packagesDir, signed), path.join(destDir, "packages", signed));
    const manifest = JSON.parse(fs.readFileSync(path.join(from, "nexteda-plugin.json"), "utf8"));
    if (manifest.id !== id) throw new Error(`seed cache: ${from} holds ${manifest.id}`);
    const has = (name) => manifest.files.includes(name);
    const notice = ["NOTICE", "NOTICE.txt"].find(has);
    return {
      id,
      version: manifest.version,
      kind: manifest.kind,
      license: manifest.license,
      licenseRel: ["LICENSE", "LICENSE.txt"].find(has) ?? null,
      noticeText: notice ? fs.readFileSync(path.join(from, notice), "utf8") : null,
    };
  });
}

/** Every plugin in `sourcesDir` has to be among `staged`, in that version: a release brings what it was made with. */
function assertSameAs(staged, sourcesDir) {
  const missing = fs
    .readdirSync(sourcesDir)
    .map((name) => path.join(sourcesDir, name, "nexteda-plugin.json"))
    .filter((manifest) => fs.existsSync(manifest))
    .map((manifest) => JSON.parse(fs.readFileSync(manifest, "utf8")))
    .filter(({ id, version }) => !staged.some((p) => p.id === id && p.version === version))
    .map(({ id, version }) => `${id} ${version}`);
  if (missing.length > 0) {
    throw new Error(`sign and publish these to the official market first: ${missing.join(", ")}`);
  }
}

/** The staged program must install every seeded package, going by the root key built into it. */
function checkSeedCache(outDir, exeSuffix, ids) {
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-seed-check-"));
  try {
    const run = spawnSync(
      path.join(outDir, `nexteda-pkg${exeSuffix}`),
      ["plugin", "seed", path.join(outDir, "seed-cache")],
      {
        encoding: "utf8",
        timeout: SUBPROCESS_TIMEOUT_MS,
        env: { ...process.env, NEXTEDA_DATA_DIR: dataDir },
      },
    );
    if (run.error || run.status !== 0) {
      const detail = run.error?.message || run.stderr?.trim() || run.stdout?.trim() || "unknown error";
      throw new Error(`the staged program does not take this seed cache (${run.status}): ${detail}`);
    }
    const installed = JSON.parse(run.stdout).installed.map((p) => p.id);
    const missing = ids.filter((id) => !installed.includes(id));
    if (missing.length > 0) {
      throw new Error(`the staged program did not install ${missing.join(", ")} from the seed cache`);
    }
  } finally {
    fs.rmSync(dataDir, { recursive: true, force: true });
  }
}

export async function stageResources(opts) {
  const repoRoot = path.resolve(opts.repoRoot ?? DEFAULT_REPO_ROOT);
  if (Boolean(opts.seedCache) === Boolean(opts.withoutPlugins)) {
    throw new Error(
      "say which plugins come along: --seed-cache <dir> (nexteda-pkg plugin collect <dir>), or --without-plugins",
    );
  }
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
    opts.seedCache,
    opts.withNgspice ? opts.ngspiceDir : null,
    opts.nodeBinary,
    nodeCacheDir,
  ]);

  // Clean and recreate staging output directory cleanly.
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  // 1. Stage nexteda-host and the helpers it starts (must be non-empty regular files) and verify --version.
  const hostDest = path.join(outDir, `nexteda-host${exeSuffix}`);
  for (const program of HOST_PROGRAMS) {
    const name = `${program}${exeSuffix}`;
    const src = path.join(targetDir, name);
    if (!lstatOrNull(src)) {
      throw new Error(`missing ${program}: ${src}`);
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

  // 3. The signed plugins it brings along.
  const stagedPlugins = opts.seedCache
    ? stageSeedCache(path.resolve(opts.seedCache), path.join(outDir, "seed-cache"))
    : [];
  if (opts.sameAs) assertSameAs(stagedPlugins, path.resolve(opts.sameAs));

  // 4. Optional minimal ngspice-47 batch runtime staging.
  let ngspiceFiles = [];
  if (opts.withNgspice) {
    if (!opts.ngspiceDir) {
      throw new Error("--with-ngspice requires --ngspice-dir <extracted-dir>");
    }
    ngspiceFiles = stageNgspiceMinimal(
      path.resolve(opts.ngspiceDir),
      path.join(outDir, "programs", "ngspice"),
      ngspiceMeta,
    );
  }

  // 5. Hard build gate: the staged program takes every one of them, going by the root key built into it.
  if (!opts.skipHostCheck && stagedPlugins.length > 0) {
    checkSeedCache(
      outDir,
      exeSuffix,
      stagedPlugins.map((p) => p.id),
    );
  }

  // 6. Generate THIRD-PARTY-NOTICES.txt: our plugins, the runtimes, and the npm packages and Rust crates
  // inside the app bundle and the staged executables (fails when one of them states no license).
  const thirdParty =
    opts.thirdParty ?? (opts.skipThirdParty ? null : collectThirdParty({ repoRoot, bins: HOST_PROGRAMS }));
  const notices = buildThirdPartyNotices({
    stagedPlugins,
    nodeMeta,
    ngspiceMeta,
    withNgspice: Boolean(opts.withNgspice),
    thirdParty,
  });
  fs.writeFileSync(path.join(outDir, "THIRD-PARTY-NOTICES.txt"), notices, "utf8");

  return {
    outDir,
    hostBinary: path.basename(hostDest),
    nodeSha256: nodeVerify.sha256,
    stagedPlugins: stagedPlugins.map(({ noticeText: _n, licenseRel: _l, ...rest }) => rest),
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
    } else if (a === "--node-cache") {
      opts.nodeCache = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--node-binary") {
      opts.nodeBinary = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--ngspice-dir") {
      opts.ngspiceDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--seed-cache") {
      opts.seedCache = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--same-as") {
      opts.sameAs = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--with-ngspice") opts.withNgspice = true;
    else if (a === "--without-plugins") opts.withoutPlugins = true;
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
