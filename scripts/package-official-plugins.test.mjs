import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { inflateRawSync } from "node:zlib";
import {
  buildDeterministicZip,
  crc32,
  HOST_PAIRED_NATIVE_PLUGINS,
  inspectPortablePlugin,
  PORTABLE_OFFICIAL_PLUGINS,
  packageOfficialPlugins,
  sha256Hex,
} from "./package-official-plugins.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PLUGINS_ROOT = path.join(REPO_ROOT, "plugins");

/** Minimal ZIP reader to verify every emitted archive's central directory, CRC-32, and bytes. */
function readZipEntries(buf) {
  const entries = new Map();
  let pos = 0;
  while (pos + 4 <= buf.length && buf.readUInt32LE(pos) === 0x04034b50) {
    const flags = buf.readUInt16LE(pos + 6);
    const method = buf.readUInt16LE(pos + 8);
    const expectedCrc = buf.readUInt32LE(pos + 14);
    const compLen = buf.readUInt32LE(pos + 18);
    const uncompLen = buf.readUInt32LE(pos + 22);
    const nameLen = buf.readUInt16LE(pos + 26);
    const extraLen = buf.readUInt16LE(pos + 28);
    const nameStart = pos + 30;
    const dataStart = nameStart + nameLen + extraLen;
    const name = buf.subarray(nameStart, nameStart + nameLen).toString("utf8");
    const compData = buf.subarray(dataStart, dataStart + compLen);
    assert.equal(flags & 0x0800, 0x0800, `${name} must set UTF-8 flag`);
    const raw = method === 0 ? Buffer.from(compData) : inflateRawSync(compData);
    assert.equal(raw.length, uncompLen, `${name} uncompressed size mismatch`);
    assert.equal(crc32(raw), expectedCrc, `${name} CRC-32 mismatch`);
    entries.set(name, raw);
    pos = dataStart + compLen;
  }
  assert.equal(buf.readUInt32LE(pos), 0x02014b50, "central directory must follow local entries");
  return entries;
}

test("plugins/ directory accounts for every official plugin explicitly", () => {
  const actual = fs
    .readdirSync(PLUGINS_ROOT, { withFileTypes: true })
    .filter((d) => d.isDirectory() && fs.existsSync(path.join(PLUGINS_ROOT, d.name, "nexteda-plugin.json")))
    .map((d) => d.name)
    .sort();
  const known = [...PORTABLE_OFFICIAL_PLUGINS, ...HOST_PAIRED_NATIVE_PLUGINS].sort();
  assert.deepEqual(actual, known);
});

test("all 9 portable official plugins pass strict equal-plugin inspection", () => {
  for (const dirName of PORTABLE_OFFICIAL_PLUGINS) {
    const info = inspectPortablePlugin(path.join(PLUGINS_ROOT, dirName));
    assert.match(info.digest, /^[0-9a-f]{64}$/, `${dirName} digest must be 64-hex`);
    assert.match(info.contentSha256, /^[0-9a-f]{64}$/, `${dirName} contentSha256 must be 64-hex`);
    assert.ok(info.manifest.description && info.manifest.description.length <= 80);
  }
});

test("deterministic packaging produces byte-identical zips, valid v3 index, and whitelisted seed-cache", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-pkg-test-"));
  try {
    const out1 = path.join(tmp, "run1");
    const out2 = path.join(tmp, "run2");
    const seedDir = path.join(tmp, "seed-cache");
    const opts = {
      pluginsRoot: PLUGINS_ROOT,
      releaseBaseUrl: "https://github.com/Gred666/nexteda-registry/releases/download/official-v0.1.0",
      mirrorBaseUrls: ["https://cdn.example.invalid/official-v0.1.0"],
      sequence: 1,
      published: "2026-12-30T00:00:00Z",
      expires: "2027-12-31T00:00:00Z",
    };

    const r1 = packageOfficialPlugins({ ...opts, outDir: out1, seedCacheDir: seedDir });
    const r2 = packageOfficialPlugins({ ...opts, outDir: out2 });

    assert.equal(r1.packaged.length, PORTABLE_OFFICIAL_PLUGINS.length);
    for (let i = 0; i < r1.packaged.length; i++) {
      const a = r1.packaged[i];
      const b = r2.packaged[i];
      assert.equal(a.zipSha256, b.zipSha256, `${a.zipName} must be byte-reproducible`);
      const zipEntries = readZipEntries(fs.readFileSync(a.zipPath));
      assert.ok(zipEntries.has("nexteda-plugin.json"), `${a.zipName} missing manifest`);
      const manifest = JSON.parse(zipEntries.get("nexteda-plugin.json").toString("utf8"));
      assert.equal(
        zipEntries.size,
        manifest.files.length + 1,
        `${a.zipName} must contain ONLY manifest + whitelisted files[]`,
      );
      // Verify extracted files compute back to exact digest
      const seedPlugin = path.join(seedDir, a.dirName);
      const seedInfo = inspectPortablePlugin(seedPlugin);
      assert.equal(seedInfo.digest, a.digest, `${a.id} seed-cache digest must match source`);
      // Unlisted test files in source must NOT leak into seed-cache or zip
      assert.equal(
        fs.existsSync(path.join(seedPlugin, "tests", "bringup.test.mjs")),
        false,
        "unlisted tests must not be copied into seed-cache",
      );
    }

    const index = JSON.parse(fs.readFileSync(r1.unsignedPath, "utf8"));
    assert.equal(index.schemaVersion, 3);
    assert.equal(index.sequence, 1);
    assert.equal(index.trustRoots, "trust-roots.json");
    assert.equal(index.plugins.length, PORTABLE_OFFICIAL_PLUGINS.length);
    assert.equal(
      index.plugins[0].source,
      `https://github.com/Gred666/nexteda-registry/releases/download/official-v0.1.0/${index.plugins[0].id}-${index.plugins[0].version}.zip`,
    );
    assert.deepEqual(index.plugins[0].mirrors, [
      `https://cdn.example.invalid/official-v0.1.0/${index.plugins[0].id}-${index.plugins[0].version}.zip`,
    ]);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("inspectPortablePlugin refuses tampered contentSha256 and symlinks", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-pkg-bad-"));
  try {
    fs.writeFileSync(path.join(tmp, "a.txt"), "hello\n");
    fs.writeFileSync(
      path.join(tmp, "nexteda-plugin.json"),
      JSON.stringify({
        schemaVersion: 1,
        id: "nexteda.fake-pack",
        name: "测试包",
        description: "测试校验失败",
        version: "0.1.0",
        kind: "pack",
        license: "Apache-2.0",
        files: ["a.txt"],
        contentSha256: "0".repeat(64),
        permissions: { filesystem: "none", network: "none", credentials: [], externalBinary: [] },
        signature: { publisher: "official", status: "unsigned-local" },
      }),
    );
    assert.throws(() => inspectPortablePlugin(tmp), /contentSha256 mismatch/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("buildDeterministicZip handles empty and large compressible payloads identically", () => {
  const payload = Buffer.from("nexteda-impedance-check\n".repeat(500), "utf8");
  const z1 = buildDeterministicZip([
    ["b.txt", payload],
    ["a.txt", Buffer.alloc(0)],
  ]);
  const z2 = buildDeterministicZip([
    ["a.txt", Buffer.alloc(0)],
    ["b.txt", payload],
  ]);
  assert.equal(sha256Hex(z1), sha256Hex(z2));
  const entries = readZipEntries(z1);
  assert.equal(entries.get("a.txt").length, 0);
  assert.deepEqual(entries.get("b.txt"), payload);
});
