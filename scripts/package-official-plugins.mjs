#!/usr/bin/env node
/**
 * Deterministic official portable plugin packager for NextEDA's zero-server static registry (#587).
 *
 * Packages the OS-independent plugins (`pack-*` data/skill packs, Node `process` plugins and
 * WebAssembly ones), as `build-plugins.mjs` puts them together, into byte-reproducible `.zip` archives using only Node.js built-ins:
 *   - Whitelists `nexteda-plugin.json` plus every file declared in `manifest.files` (no tests or
 *     extra files leaked into release archives).
 *   - Verifies UTF-8 (no BOM), no symlinks, strict equal-plugin manifest limits (`name <= 40`,
 *     `description` present and `<= 80`), and exact `contentSha256` integrity.
 *   - Computes the exact host package `digest = sha256(manifestHash + "\n" + contentSha256 + "\n")`.
 *   - Writes `assets/<id>-<version>.zip`, `assets/SHA256SUMS.txt`, and `marketplace.unsigned.json`
 *     (`schemaVersion: 3`) ready for `nexteda-pkg plugin sign-endorsement` and `sign-index` (#579).
 *   - With `--trust-roots`, also writes `seed-cache/`, which an installer brings along for computers
 *     that never go online (`stage-resources.mjs --seed-cache`, `nexteda-pkg plugin seed`).
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { deflateRawSync } from "node:zlib";
import { buildPlugins } from "./build-plugins.mjs";

export const PORTABLE_OFFICIAL_PLUGINS = Object.freeze([
  "bringup",
  "impedance-check",
  "mfg-check",
  "pack-jlceda-basics",
  "pack-mcu-hardware-skills",
  "pack-schematic-review",
  "pack-scpi-instruments",
  "pack-stackup-jlcpcb",
  "review-schematic",
  "script-check",
  "supply-jlcpcb",
  "view-3d",
]);

/**
 * Official Rust bare-name executable plugins paired with the host binary directory.
 * Listed explicitly so unexpected changes in `plugins/` are caught by unit tests.
 */
export const HOST_PAIRED_NATIVE_PLUGINS = Object.freeze([
  "datasheet-extract",
  "dev-scpi",
  "dev-ut61eplus",
  "eda-jlceda",
  "experience-library",
  "sim-ngspice",
]);

export const DEFAULT_RELEASE_BASE_URL =
  "https://github.com/Gred666/nexteda-registry/releases/download/official-v0.1.0";

const MAX_NAME_CHARS = 40;
const MAX_DESCRIPTION_CHARS = 80;
const MAX_VERSION_CHARS = 32;
const FIXED_DOS_TIME = 0x0000; // 00:00:00
const FIXED_DOS_DATE = 0x0021; // 1980-01-01
const UTF8_FLAG = 0x0800;

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

export function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC32_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

export function sha256Hex(data) {
  return createHash("sha256").update(data).digest("hex");
}

function compareUtf8(a, b) {
  return Buffer.compare(Buffer.from(a, "utf8"), Buffer.from(b, "utf8"));
}

function charCount(str) {
  return [...str].length;
}

function assertSafeRelativePath(rel) {
  if (typeof rel !== "string" || rel.length === 0) {
    throw new Error(`Invalid relative file path: ${JSON.stringify(rel)}`);
  }
  if (rel.startsWith("/") || rel.includes("\\") || rel.includes("\0")) {
    throw new Error(`Unsafe plugin file path: ${rel}`);
  }
  for (const part of rel.split("/")) {
    if (part.length === 0 || part === "." || part === "..") {
      throw new Error(`Traversal or empty segment in plugin file path: ${rel}`);
    }
  }
}

function readRegularFileNoSymlink(rootDir, rel) {
  assertSafeRelativePath(rel);
  const parts = rel.split("/");
  let cur = rootDir;
  for (const part of parts) {
    cur = path.join(cur, part);
    const st = fs.lstatSync(cur);
    if (st.isSymbolicLink()) {
      throw new Error(`Refusing symbolic link inside plugin: ${rel}`);
    }
  }
  const finalStat = fs.lstatSync(cur);
  if (!finalStat.isFile()) {
    throw new Error(`Plugin entry is not a regular file: ${rel}`);
  }
  return fs.readFileSync(cur);
}

/**
 * Compute exact NextEDA host `contentSha256` and package `digest` for a plugin directory.
 * Mirrors `inspect_plugin` in `crates/host/src/user_plugins.rs`.
 */
export function inspectPortablePlugin(pluginDir) {
  const manifestBytes = readRegularFileNoSymlink(pluginDir, "nexteda-plugin.json");
  if (
    manifestBytes.length >= 3 &&
    manifestBytes[0] === 0xef &&
    manifestBytes[1] === 0xbb &&
    manifestBytes[2] === 0xbf
  ) {
    throw new Error(`${pluginDir}: nexteda-plugin.json must not start with UTF-8 BOM`);
  }
  const raw = manifestBytes.toString("utf8");
  const manifest = JSON.parse(raw);

  if (!manifest.id || typeof manifest.id !== "string") {
    throw new Error(`${pluginDir}: manifest missing string id`);
  }
  if (!manifest.name || charCount(manifest.name) > MAX_NAME_CHARS) {
    throw new Error(
      `${manifest.id}: name must be 1..=${MAX_NAME_CHARS} chars (got ${charCount(manifest.name ?? "")})`,
    );
  }
  if (!manifest.description || charCount(manifest.description) > MAX_DESCRIPTION_CHARS) {
    throw new Error(
      `${manifest.id}: description must be 1..=${MAX_DESCRIPTION_CHARS} chars (got ${charCount(manifest.description ?? "")})`,
    );
  }
  if (!manifest.version || charCount(manifest.version) > MAX_VERSION_CHARS) {
    throw new Error(`${manifest.id}: version must be 1..=${MAX_VERSION_CHARS} chars`);
  }
  if (!["pack", "process", "wasm"].includes(manifest.kind)) {
    throw new Error(`${manifest.id}: unsupported portable plugin kind ${manifest.kind}`);
  }
  if (manifest.kind === "process") {
    const entry = manifest.entry ?? "";
    if (!/\.(mjs|cjs|js)$/.test(entry)) {
      throw new Error(`${manifest.id}: portable process plugin must have a JS entry (got ${entry})`);
    }
  }
  if (!Array.isArray(manifest.files)) {
    throw new Error(`${manifest.id}: manifest.files must be an array`);
  }

  const fileMap = new Map();
  for (const rel of manifest.files) {
    if (fileMap.has(rel)) {
      throw new Error(`${manifest.id}: duplicate path in files[]: ${rel}`);
    }
    const bytes = readRegularFileNoSymlink(pluginDir, rel);
    fileMap.set(rel, bytes);
  }

  const sortedFileEntries = [...fileMap.entries()].sort(([a], [b]) => compareUtf8(a, b));
  const contentHasher = createHash("sha256");
  for (const [rel, bytes] of sortedFileEntries) {
    contentHasher.update(Buffer.from(rel, "utf8"));
    contentHasher.update(Buffer.from([0]));
    contentHasher.update(Buffer.from(sha256Hex(bytes), "utf8"));
    contentHasher.update(Buffer.from("\n", "utf8"));
  }
  const contentSha256 = contentHasher.digest("hex");

  if (manifest.contentSha256 && manifest.contentSha256 !== contentSha256) {
    throw new Error(
      `${manifest.id}: contentSha256 mismatch (manifest=${manifest.contentSha256}, actual=${contentSha256})`,
    );
  }

  const manifestHash = sha256Hex(manifestBytes);
  const digest = sha256Hex(Buffer.from(`${manifestHash}\n${contentSha256}\n`, "utf8"));

  const archiveEntries = [["nexteda-plugin.json", manifestBytes], ...sortedFileEntries].sort(([a], [b]) =>
    compareUtf8(a, b),
  );

  return {
    manifest,
    manifestHash,
    contentSha256,
    digest,
    archiveEntries,
  };
}

/**
 * Build a byte-deterministic standard ZIP archive from `[relativePath, Buffer]` pairs.
 * Uses fixed DOS epoch timestamp, UTF-8 names, regular Unix mode 0644, and DEFLATE when smaller.
 */
export function buildDeterministicZip(entries) {
  const sorted = [...entries].sort(([a], [b]) => compareUtf8(a, b));
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const [name, raw] of sorted) {
    const nameBuf = Buffer.from(name, "utf8");
    const crc = crc32(raw);
    const deflated = deflateRawSync(raw, { level: 9 });
    const useDeflate = deflated.length < raw.length;
    const method = useDeflate ? 8 : 0;
    const payload = useDeflate ? deflated : raw;

    // Local File Header (30 bytes + filename)
    const lfh = Buffer.alloc(30);
    lfh.writeUInt32LE(0x04034b50, 0); // signature
    lfh.writeUInt16LE(20, 4); // version needed (2.0)
    lfh.writeUInt16LE(UTF8_FLAG, 6); // general purpose flags
    lfh.writeUInt16LE(method, 8); // compression method
    lfh.writeUInt16LE(FIXED_DOS_TIME, 10);
    lfh.writeUInt16LE(FIXED_DOS_DATE, 12);
    lfh.writeUInt32LE(crc, 14);
    lfh.writeUInt32LE(payload.length, 18);
    lfh.writeUInt32LE(raw.length, 22);
    lfh.writeUInt16LE(nameBuf.length, 26);
    lfh.writeUInt16LE(0, 28); // extra length
    localParts.push(lfh, nameBuf, payload);

    // Central Directory Header (46 bytes + filename)
    const cdh = Buffer.alloc(46);
    cdh.writeUInt32LE(0x02014b50, 0); // signature
    cdh.writeUInt16LE(0x0314, 4); // version made by: Unix (3), spec 2.0 (20)
    cdh.writeUInt16LE(20, 6); // version needed
    cdh.writeUInt16LE(UTF8_FLAG, 8);
    cdh.writeUInt16LE(method, 10);
    cdh.writeUInt16LE(FIXED_DOS_TIME, 12);
    cdh.writeUInt16LE(FIXED_DOS_DATE, 14);
    cdh.writeUInt32LE(crc, 16);
    cdh.writeUInt32LE(payload.length, 20);
    cdh.writeUInt32LE(raw.length, 24);
    cdh.writeUInt16LE(nameBuf.length, 28);
    cdh.writeUInt16LE(0, 30); // extra length
    cdh.writeUInt16LE(0, 32); // comment length
    cdh.writeUInt16LE(0, 34); // disk number start
    cdh.writeUInt16LE(0, 36); // internal file attrs
    cdh.writeUInt32LE((0o100644 << 16) >>> 0, 38); // external file attrs (regular file)
    cdh.writeUInt32LE(offset, 42); // relative offset of local header
    centralParts.push(cdh, nameBuf);

    offset += lfh.length + nameBuf.length + payload.length;
  }

  const centralDir = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0); // End of central directory signature
  eocd.writeUInt16LE(0, 4); // disk number
  eocd.writeUInt16LE(0, 6); // disk with central directory
  eocd.writeUInt16LE(sorted.length, 8); // entries on this disk
  eocd.writeUInt16LE(sorted.length, 10); // total entries
  eocd.writeUInt32LE(centralDir.length, 12); // central directory size
  eocd.writeUInt32LE(offset, 16); // central directory offset
  eocd.writeUInt16LE(0, 20); // comment length

  return Buffer.concat([...localParts, centralDir, eocd]);
}

/**
 * Package all portable official plugins into `.zip` release assets + `marketplace.unsigned.json`.
 */
export function packageOfficialPlugins({
  pluginsRoot,
  outDir,
  releaseBaseUrl = DEFAULT_RELEASE_BASE_URL,
  mirrorBaseUrls = [],
  sequence = 1,
  published = new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  expires = "2027-12-31T00:00:00Z",
  pluginDirs = PORTABLE_OFFICIAL_PLUGINS,
  signBin = null,
  officialKeyPath = null,
  officialRole = "nexteda-official",
  indexKeyPath = null,
  trustRootsPath = null,
}) {
  if (trustRootsPath && !(signBin && officialKeyPath)) {
    throw new Error("a seed cache holds signed packages only: --trust-roots needs --sign-bin and --official-key");
  }
  const assetsDir = path.join(outDir, "assets");
  // A package left from an earlier run would be uploaded with the rest, missing from the checksums.
  fs.rmSync(assetsDir, { recursive: true, force: true });
  fs.mkdirSync(assetsDir, { recursive: true });

  const base = releaseBaseUrl.replace(/\/+$/, "");
  const mirrors = mirrorBaseUrls.map((u) => u.replace(/\/+$/, ""));
  const checksums = [];
  const entries = [];
  const packaged = [];

  for (const dirName of pluginDirs) {
    const pluginDir = path.join(pluginsRoot, dirName);
    const info = inspectPortablePlugin(pluginDir);
    const zipName = `${info.manifest.id}-${info.manifest.version}.zip`;
    const zipBytes = buildDeterministicZip(info.archiveEntries);
    const zipPath = path.join(assetsDir, zipName);
    fs.writeFileSync(zipPath, zipBytes);

    const zipSha256 = sha256Hex(zipBytes);
    checksums.push(`${zipSha256}  ${zipName}`);

    let endorsement;
    if (signBin && officialKeyPath) {
      const signedOut = execFileSync(
        signBin,
        [
          "plugin",
          "sign-endorsement",
          pluginDir,
          "--role",
          officialRole,
          "--key",
          officialKeyPath,
          "--published",
          published,
        ],
        { encoding: "utf8" },
      );
      endorsement = JSON.parse(signedOut);
    }

    const entry = {
      id: info.manifest.id,
      name: info.manifest.name,
      description: info.manifest.description,
      version: info.manifest.version,
      digest: info.digest,
      permissions: info.manifest.permissions,
      source: `${base}/${zipName}`,
      ...(mirrors.length > 0 ? { mirrors: mirrors.map((m) => `${m}/${zipName}`) } : {}),
      published,
      ...(endorsement ? { endorsement } : {}),
    };

    entries.push(entry);
    packaged.push({
      dirName,
      id: info.manifest.id,
      version: info.manifest.version,
      digest: info.digest,
      contentSha256: info.contentSha256,
      zipName,
      zipPath,
      zipBytes: zipBytes.length,
      zipSha256,
    });
  }

  entries.sort((a, b) => compareUtf8(a.id, b.id));
  checksums.sort(compareUtf8);

  const sumsPath = path.join(assetsDir, "SHA256SUMS.txt");
  fs.writeFileSync(sumsPath, `${checksums.join("\n")}\n`, "utf8");

  const indexObj = {
    schemaVersion: 3,
    sequence,
    expires,
    trustRoots: "trust-roots.json",
    plugins: entries,
    withdrawn: [],
  };

  const unsignedPath = path.join(outDir, "marketplace.unsigned.json");
  fs.writeFileSync(unsignedPath, `${JSON.stringify(indexObj, null, 2)}\n`, "utf8");

  let signedIndexPath = null;
  if (signBin && indexKeyPath) {
    signedIndexPath = path.join(outDir, "marketplace.json");
    fs.copyFileSync(unsignedPath, signedIndexPath);
    execFileSync(
      signBin,
      ["plugin", "sign-index", signedIndexPath, "--key", indexKeyPath, "--expires", expires],
      { encoding: "utf8" },
    );
  }

  const seedCacheDir = trustRootsPath ? path.join(outDir, "seed-cache") : null;
  if (seedCacheDir) {
    fs.rmSync(seedCacheDir, { recursive: true, force: true });
    const packages = path.join(seedCacheDir, "packages");
    fs.mkdirSync(packages, { recursive: true });
    fs.copyFileSync(trustRootsPath, path.join(seedCacheDir, "trust-roots.json"));
    for (const { id, zipPath } of packaged) {
      const { endorsement } = entries.find((entry) => entry.id === id);
      fs.copyFileSync(zipPath, path.join(packages, `${id}.zip`));
      fs.writeFileSync(
        path.join(packages, `${id}.endorsement.json`),
        `${JSON.stringify(endorsement, null, 2)}\n`,
        "utf8",
      );
    }
  }

  return {
    packaged,
    sumsPath,
    unsignedPath,
    signedIndexPath,
    seedCacheDir,
  };
}

export function parseCliArgs(argv) {
  const args = {
    pluginsRoot: null,
    outDir: null,
    releaseBaseUrl: DEFAULT_RELEASE_BASE_URL,
    mirrorBaseUrls: [],
    sequence: 1,
    published: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
    expires: "2027-12-31T00:00:00Z",
    signBin: null,
    officialKeyPath: null,
    officialRole: "nexteda-official",
    indexKeyPath: null,
    trustRootsPath: null,
  };

  const given = new Set();
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    given.add(flag);
    const next = () => {
      if (i + 1 >= argv.length) {
        throw new Error(`Missing value for ${flag}`);
      }
      i += 1;
      return argv[i];
    };
    switch (flag) {
      case "--plugins-root":
        args.pluginsRoot = path.resolve(next());
        break;
      case "--out":
        args.outDir = path.resolve(next());
        break;
      case "--release-base-url":
        args.releaseBaseUrl = next();
        break;
      case "--mirror-base-url":
        args.mirrorBaseUrls.push(next());
        break;
      case "--sequence":
        args.sequence = Number.parseInt(next(), 10);
        if (!Number.isInteger(args.sequence) || args.sequence < 1) {
          throw new Error("--sequence must be a positive integer");
        }
        break;
      case "--published":
        args.published = next();
        break;
      case "--expires":
        args.expires = next();
        break;
      case "--sign-bin":
        args.signBin = path.resolve(next());
        break;
      case "--official-key":
        args.officialKeyPath = path.resolve(next());
        break;
      case "--official-role":
        args.officialRole = next();
        break;
      case "--index-key":
        args.indexKeyPath = path.resolve(next());
        break;
      case "--trust-roots":
        args.trustRootsPath = path.resolve(next());
        break;
      default:
        throw new Error(`Unknown argument: ${flag}`);
    }
  }

  // A second release signed with the same sequence is one no installed copy will take.
  if (args.indexKeyPath && !(given.has("--sequence") && given.has("--expires"))) {
    throw new Error("--index-key requires --sequence and --expires");
  }
  if (!args.outDir) {
    throw new Error("Required flag: --out <output-dir>");
  }
  return args;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const opts = parseCliArgs(process.argv.slice(2));
  opts.pluginsRoot ??= buildPlugins();
  const result = packageOfficialPlugins(opts);
  for (const item of result.packaged) {
    console.log(
      `${item.id}@${item.version}\tdigest=${item.digest}\tzip=${item.zipName} (${item.zipBytes} B)`,
    );
  }
  console.log(`wrote ${result.unsignedPath}`);
  if (result.signedIndexPath) {
    console.log(`wrote ${result.signedIndexPath}`);
  }
  if (result.seedCacheDir) {
    console.log(`wrote ${result.seedCacheDir}`);
  }
}
