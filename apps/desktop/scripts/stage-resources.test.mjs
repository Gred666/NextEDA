import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  authenticodeEnv,
  computePluginContentSha256,
  NET_PROBE_SCRIPT,
  parseCliArgs,
  parseHostPluginsOutput,
  sha256File,
  stageNgspiceMinimal,
  stageResources,
  stageSeedCache,
} from "./stage-resources.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));
// Sandboxes have fake executables; the real npm/Rust collection has its own tests in third-party.test.mjs.
const NO_THIRD_PARTY = { npm: [], rust: [], target: "x86_64-pc-windows-msvc" };

function writeFile(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, "utf8");
}

function makeFakeSandbox() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-stage-test-"));
  const targetDir = path.join(base, "target");
  const pluginsDir = path.join(base, "plugins");
  const outDir = path.join(base, "out");
  const fakeNode = path.join(base, "fake-node.bin");
  fs.mkdirSync(targetDir, { recursive: true });
  fs.mkdirSync(pluginsDir, { recursive: true });

  // Fake binaries (tests run with skipHostCheck/skipSignatureCheck/skipNetProbe for pure offline speed)
  writeFile(path.join(targetDir, "nexteda-host.exe"), "fake-host-exe");
  writeFile(path.join(targetDir, "nexteda-cred.exe"), "fake-cred-exe");
  writeFile(path.join(targetDir, "nexteda-eda-jlceda.exe"), "fake-eda-exe");
  writeFile(fakeNode, "fake-node-26-binary");
  const fakeNodeSha = sha256File(fakeNode);

  // Plugin 1: bare-name process plugin with extra non-manifest files (src/main.rs must be stripped!)
  const edaDir = path.join(pluginsDir, "eda-jlceda");
  writeFile(path.join(edaDir, "templates/v1/api.json"), '{"v":1}\n');
  writeFile(path.join(edaDir, "src/main.rs"), "fn main() {}\n");
  writeFile(path.join(edaDir, "Cargo.toml"), '[package]\nname="x"\n');
  const edaFiles = ["templates/v1/api.json"];
  writeFile(
    path.join(edaDir, "nexteda-plugin.json"),
    JSON.stringify({
      schemaVersion: 1,
      id: "nexteda.eda-jlceda",
      name: "JLCEDA Adapter",
      version: "0.1.0",
      kind: "process",
      license: "Apache-2.0",
      entry: "nexteda-eda-jlceda",
      files: edaFiles,
      contentSha256: computePluginContentSha256(edaDir, edaFiles),
      permissions: { filesystem: "workcopy-only", output: "run-dir", network: "none" },
      signature: { publisher: "official", status: "unsigned-local" },
    }),
  );

  // Plugin 2: Node process plugin with NOTICE file
  const revDir = path.join(pluginsDir, "review-schematic");
  writeFile(path.join(revDir, "mcp/server.mjs"), "export const ok = true;\n");
  writeFile(path.join(revDir, "NOTICE"), "Upstream EasyEDA review engine (Apache-2.0)\n");
  const revFiles = ["NOTICE", "mcp/server.mjs"];
  writeFile(
    path.join(revDir, "nexteda-plugin.json"),
    JSON.stringify({
      schemaVersion: 1,
      id: "nexteda.review-schematic",
      name: "Schematic Review",
      version: "0.1.0",
      kind: "process",
      license: "Apache-2.0",
      entry: "mcp/server.mjs",
      files: revFiles,
      contentSha256: computePluginContentSha256(revDir, revFiles),
      permissions: {
        filesystem: "project-readonly",
        output: "run-dir",
        network: "none",
        externalBinary: ["node"],
      },
      signature: { publisher: "official", status: "unsigned-local" },
    }),
  );

  return {
    base,
    targetDir,
    pluginsDir,
    outDir,
    fakeNode,
    fakeNodeMeta: { ...NODE_META, sha256: fakeNodeSha },
    cleanup: () => fs.rmSync(base, { recursive: true, force: true }),
  };
}

test("pinned runtime metadata files have valid SHA-256 and compliance fields", () => {
  assert.match(NODE_META.sha256, /^[0-9a-f]{64}$/);
  assert.ok(NODE_META.minMajor >= 26);
  assert.match(NGSPICE_META.binaryArchive.sha256, /^[0-9a-f]{64}$/);
  assert.match(NGSPICE_META.sourceArchive.sha256, /^[0-9a-f]{64}$/);
  assert.equal(NGSPICE_META.sourceArchive.filename, "ngspice-47.tar.gz");
});

test("whitelist staging strips non-manifest files, auto-discovers bare .exe, and generates THIRD-PARTY-NOTICES.txt", async () => {
  const box = makeFakeSandbox();
  try {
    const res = await stageResources({
      targetDir: box.targetDir,
      pluginsDir: box.pluginsDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    assert.deepEqual(res.bareExecutables, ["nexteda-eda-jlceda.exe"]);
    assert.ok(fs.existsSync(path.join(box.outDir, "nexteda-host.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "nexteda-cred.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "nexteda-eda-jlceda.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "node.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "plugins/eda-jlceda/templates/v1/api.json")));
    // Non-manifest Rust source files must NOT be staged
    assert.ok(!fs.existsSync(path.join(box.outDir, "plugins/eda-jlceda/src/main.rs")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "plugins/eda-jlceda/Cargo.toml")));

    const notices = fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(notices, /Node\.js Runtime \(v26\.15\.1/);
    assert.match(notices, /nexteda\.review-schematic/);
    assert.match(notices, /Upstream EasyEDA review engine/);
  } finally {
    box.cleanup();
  }
});

test("rejects missing bare-name process plugin executable", async () => {
  const box = makeFakeSandbox();
  try {
    fs.rmSync(path.join(box.targetDir, "nexteda-eda-jlceda.exe"));
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /missing bare-name process plugin executable.*nexteda-eda-jlceda\.exe/,
    );
  } finally {
    box.cleanup();
  }
});

test("catches 1-byte tamper via contentSha256 mismatch and rejects Node SHA-256 mismatch", async () => {
  const box = makeFakeSandbox();
  try {
    // 1-byte tamper in plugin file
    const targetFile = path.join(box.pluginsDir, "review-schematic", "mcp", "server.mjs");
    const orig = fs.readFileSync(targetFile, "utf8");
    fs.writeFileSync(targetFile, orig.replace("true", "fals"), "utf8");
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /contentSha256 mismatch before staging/,
    );
    fs.writeFileSync(targetFile, orig, "utf8");

    // Node SHA-256 mismatch
    const badMeta = { ...box.fakeNodeMeta, sha256: "0".repeat(64) };
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: badMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /node runtime SHA-256 mismatch/,
    );
  } finally {
    box.cleanup();
  }
});

test("rejects path traversal and symlinks in plugin manifests", async () => {
  const box = makeFakeSandbox();
  try {
    const manifestPath = path.join(box.pluginsDir, "review-schematic", "nexteda-plugin.json");
    const m = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    m.files = ["../eda-jlceda/nexteda-plugin.json"];
    fs.writeFileSync(manifestPath, JSON.stringify(m), "utf8");
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /path traversal/,
    );
  } finally {
    box.cleanup();
  }
});

test("minimal ngspice-47 staging keeps batch runtime + COPYING, excludes CC-BY-SA manual & examples, and updates notices", async () => {
  const box = makeFakeSandbox();
  try {
    const ngSrc = path.join(box.base, "ngspice-extracted");
    writeFile(path.join(ngSrc, "Spice64/bin/ngspice_con.exe"), "con");
    writeFile(path.join(ngSrc, "Spice64/bin/ngspice.exe"), "gui-excluded");
    writeFile(path.join(ngSrc, "Spice64/bin/libgcc_s_seh-1.dll"), "dll1");
    writeFile(path.join(ngSrc, "Spice64/bin/libgomp-1.dll"), "dll2");
    writeFile(path.join(ngSrc, "Spice64/bin/libwinpthread-1.dll"), "dll3");
    writeFile(path.join(ngSrc, "Spice64/lib/ngspice/analog.cm"), "cm");
    writeFile(path.join(ngSrc, "Spice64/share/ngspice/scripts/spinit"), "spinit");
    writeFile(path.join(ngSrc, "Spice64/share/ngspice/scripts/extra-manual.pdf"), "cc-by-sa-pdf-in-scripts");
    writeFile(path.join(ngSrc, "Spice64/docs/COPYING"), "BSD + LGPL + GPL");
    writeFile(path.join(ngSrc, "Spice64/docs/ngspice-47-manual.pdf"), "cc-by-sa-excluded");
    writeFile(path.join(ngSrc, "Spice64/examples/test.cir"), "example-excluded");

    const res = await stageResources({
      targetDir: box.targetDir,
      pluginsDir: box.pluginsDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      withNgspice: true,
      ngspiceDir: ngSrc,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    assert.equal(res.ngspiceFileCount, 7);
    assert.ok(fs.existsSync(path.join(box.outDir, "ngspice/bin/ngspice_con.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "ngspice/docs/COPYING")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "ngspice/bin/ngspice.exe")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "ngspice/docs/ngspice-47-manual.pdf")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "ngspice/share/ngspice/scripts/extra-manual.pdf")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "ngspice/examples/test.cir")));

    const notices = fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(notices, /ngspice-47\.tar\.gz/);
    assert.match(notices, /GPLv2 §3\(a\)/);

    // Missing COPYING must fail staging
    fs.rmSync(path.join(ngSrc, "Spice64/docs/COPYING"));
    assert.throws(
      () => stageNgspiceMinimal(ngSrc, path.join(box.base, "ng-bad")),
      /missing required license file/,
    );
  } finally {
    box.cleanup();
  }
});

test("real repository plugins/ manifests all verify cleanly with computePluginContentSha256", () => {
  const pluginsRoot = path.join(REPO_ROOT, "plugins");
  const dirs = fs
    .readdirSync(pluginsRoot, { withFileTypes: true })
    .filter((d) => d.isDirectory())
    .map((d) => d.name);
  assert.ok(dirs.length >= 3);
  for (const d of dirs) {
    const pDir = path.join(pluginsRoot, d);
    const mPath = path.join(pDir, "nexteda-plugin.json");
    if (!fs.existsSync(mPath)) continue;
    const m = JSON.parse(fs.readFileSync(mPath, "utf8"));
    const actual = computePluginContentSha256(pDir, m.files);
    assert.equal(actual, m.contentSha256, `manifest hash mismatch for ${m.id}`);
  }
});

function createDirLink(linkPath, targetDir) {
  if (process.platform === "win32") {
    execFileSync("cmd.exe", ["/C", "mklink", "/J", linkPath, targetDir], { stdio: "ignore" });
  } else {
    fs.symlinkSync(targetDir, linkPath, "dir");
  }
}

test("parseCliArgs rejects missing option values and unknown flags", () => {
  assert.throws(() => parseCliArgs(["--target-dir", "--out", "dist"]), /requires a value/);
  assert.throws(() => parseCliArgs(["--target-dir", "t", "--out", "o", "--node-cache"]), /requires a value/);
  assert.throws(
    () => parseCliArgs(["--target-dir", "t", "--out", "o", "--ngspice-dir", "--with-ngspice"]),
    /requires a value/,
  );
  assert.throws(() => parseCliArgs(["--target-dir", "t", "--out", "o", "--nope"]), /unknown argument/);
  const parsed = parseCliArgs(["--target-dir", "t", "--out", "o", "--with-ngspice", "--ngspice-dir", "ng"]);
  assert.equal(parsed.targetDir, "t");
  assert.equal(parsed.outDir, "o");
  assert.equal(parsed.withNgspice, true);
  assert.equal(parsed.ngspiceDir, "ng");
});

test("rejects unsafe outDir (root or overlapping source/target dirs)", async () => {
  const box = makeFakeSandbox();
  try {
    for (const unsafeOut of [box.base, box.targetDir, box.pluginsDir, path.parse(box.base).root]) {
      await assert.rejects(
        () =>
          stageResources({
            repoRoot: box.base,
            targetDir: box.targetDir,
            pluginsDir: box.pluginsDir,
            outDir: unsafeOut,
            exeSuffix: ".exe",
            nodeBinary: box.fakeNode,
            nodeMeta: box.fakeNodeMeta,
            skipSignatureCheck: true,
            skipNetProbe: true,
            skipHostCheck: true,
            thirdParty: NO_THIRD_PARTY,
          }),
        /refusing to wipe unsafe outDir/,
      );
    }
    // Verify nothing in box.targetDir or box.pluginsDir was wiped!
    assert.ok(fs.existsSync(path.join(box.targetDir, "nexteda-host.exe")));
    assert.ok(fs.existsSync(path.join(box.pluginsDir, "eda-jlceda", "nexteda-plugin.json")));
  } finally {
    box.cleanup();
  }
});

test("rejects real directory junctions/symlinks in plugin trees and ngspice source trees", async () => {
  const box = makeFakeSandbox();
  try {
    const outsideDir = path.join(box.base, "outside");
    writeFile(path.join(outsideDir, "secret.txt"), "do-not-stage\n");

    // 1. Symlink/junction inside a plugin file tree
    const pluginLink = path.join(box.pluginsDir, "review-schematic", "linked");
    createDirLink(pluginLink, outsideDir);
    const manifestPath = path.join(box.pluginsDir, "review-schematic", "nexteda-plugin.json");
    const m = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    m.files = ["linked/secret.txt"];
    fs.writeFileSync(manifestPath, JSON.stringify(m), "utf8");
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /symbolic link rejected in plugin tree/,
    );

    // 2. Symlink/junction inside ngspice source tree
    const ngSrc = path.join(box.base, "ngspice-link-test");
    writeFile(path.join(ngSrc, "Spice64/bin/ngspice_con.exe"), "con");
    writeFile(path.join(ngSrc, "Spice64/docs/COPYING"), "copying");
    createDirLink(path.join(ngSrc, "Spice64/share"), outsideDir);
    assert.throws(
      () => stageNgspiceMinimal(ngSrc, path.join(box.base, "ng-out")),
      /symlink rejected in ngspice source tree/,
    );
  } finally {
    box.cleanup();
  }
});

test("rejects duplicate plugin IDs, tool slug collisions, empty binaries, and normalizes lowercase docs/copying", async () => {
  const box = makeFakeSandbox();
  try {
    // 1. Slug collision: nexteda.eda.jlceda collides with nexteda.eda-jlceda (both -> nexteda_eda_jlceda)
    const dupDir = path.join(box.pluginsDir, "eda-dup");
    writeFile(path.join(dupDir, "readme.txt"), "hi\n");
    writeFile(
      path.join(dupDir, "nexteda-plugin.json"),
      JSON.stringify({
        schemaVersion: 1,
        id: "nexteda.eda.jlceda",
        name: "Colliding Plugin",
        version: "0.1.0",
        kind: "pack",
        license: "Apache-2.0",
        files: ["readme.txt"],
        contentSha256: computePluginContentSha256(dupDir, ["readme.txt"]),
        permissions: { filesystem: "none", output: "none", network: "none" },
        signature: { publisher: "official", status: "unsigned-local" },
      }),
    );
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /tool namespace slug collision/,
    );
    fs.rmSync(dupDir, { recursive: true, force: true });

    // 2. Empty (0-byte) host binary rejected
    fs.writeFileSync(path.join(box.targetDir, "nexteda-host.exe"), "");
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /refusing to stage empty binary/,
    );
    fs.writeFileSync(path.join(box.targetDir, "nexteda-host.exe"), "fake-host-exe");

    // 3. Lowercase docs/copying in ngspice normalized to docs/COPYING
    const ngSrc = path.join(box.base, "ngspice-case");
    writeFile(path.join(ngSrc, "Spice64/bin/ngspice_con.exe"), "con");
    writeFile(path.join(ngSrc, "Spice64/docs/copying"), "BSD/LGPL/GPL");
    const staged = stageNgspiceMinimal(ngSrc, path.join(box.base, "ng-case-out"));
    assert.ok(staged.includes("docs/COPYING"));
  } finally {
    box.cleanup();
  }
});

test("parseHostPluginsOutput matches exact tab-separated IDs without substring false positives", () => {
  const out = [
    "nexteda.eda-jlceda\tProcess\t0.1.0\tunsigned-local",
    "nexteda.foo-bar\tPack\t0.1.0\tunsigned-local",
  ].join("\r\n");
  const ids = parseHostPluginsOutput(out);
  assert.equal(ids.size, 2);
  assert.ok(ids.has("nexteda.eda-jlceda"));
  assert.ok(ids.has("nexteda.foo-bar"));
  assert.ok(!ids.has("nexteda.foo"));
});

test("streaming sha256File matches reference digest across multi-chunk (>256 KiB) files and records LICENSE path in notices", async () => {
  const box = makeFakeSandbox();
  try {
    const bigFile = path.join(box.base, "big.bin");
    const data = crypto.randomBytes(600 * 1024 + 137);
    fs.writeFileSync(bigFile, data);
    const expected = crypto.createHash("sha256").update(data).digest("hex");
    assert.equal(sha256File(bigFile), expected);

    // Add LICENSE file to review-schematic plugin and confirm THIRD-PARTY-NOTICES.txt references it
    const revDir = path.join(box.pluginsDir, "review-schematic");
    writeFile(path.join(revDir, "LICENSE"), "Apache License 2.0\n");
    const revFiles = ["LICENSE", "NOTICE", "mcp/server.mjs"];
    const mPath = path.join(revDir, "nexteda-plugin.json");
    const m = JSON.parse(fs.readFileSync(mPath, "utf8"));
    m.files = revFiles;
    m.contentSha256 = computePluginContentSha256(revDir, revFiles);
    fs.writeFileSync(mPath, JSON.stringify(m), "utf8");

    await stageResources({
      targetDir: box.targetDir,
      pluginsDir: box.pluginsDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    const notices = fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(notices, /License File: resources\/plugins\/review-schematic\/LICENSE/);
  } finally {
    box.cleanup();
  }
});

test("authenticode child drops an inherited PSModulePath in any case and keeps the rest", () => {
  const env = authenticodeEnv(
    { PATH: "p", PSModulePath: "C:\\pwsh7", psmodulepath: "x", NEXTEDA_SIG_TARGET: "old" },
    "C:\\n.exe",
  );
  assert.deepEqual(env, { NEXTEDA_SIG_TARGET: "C:\\n.exe", PATH: "p" });
});

test("network probe reports the connect outcome, not a synchronous success", () => {
  const run = spawnSync(process.execPath, ["-e", NET_PROBE_SCRIPT], { encoding: "utf8", timeout: 30_000 });
  assert.equal(run.status, 0, run.stderr);
  assert.notEqual(run.stdout.trim(), "ERR_ACCESS_DENIED");
  assert.match(run.stdout.trim(), /^(ALLOWED|ECONNREFUSED)$/);
  const [major] = process.versions.node.split(".").map(Number);
  if (major >= 25) {
    const denied = spawnSync(process.execPath, ["--permission", "-e", NET_PROBE_SCRIPT], {
      encoding: "utf8",
      timeout: 30_000,
    });
    assert.equal(denied.stdout.trim(), "ERR_ACCESS_DENIED", denied.stderr);
  }
});

test("lean mode stages zero built-in plugins and supports optional offline seed-cache", async () => {
  const box = makeFakeSandbox();
  try {
    // 1. Pure lean unbundled build (zero plugins/, zero seed-cache/)
    const leanRes = await stageResources({
      targetDir: box.targetDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      lean: true,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    assert.equal(leanRes.lean, true);
    assert.deepEqual(leanRes.stagedPlugins, []);
    assert.equal(leanRes.seedCacheCount, 0);
    assert.ok(!fs.existsSync(path.join(box.outDir, "plugins")));
    assert.ok(fs.existsSync(path.join(box.outDir, "nexteda-host.exe")));
    const leanNotices = fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(leanNotices, /lean unbundled installer/);

    // 2. Lean build + offline read-only seed-cache/
    const seedSrc = path.join(box.base, "seed-src");
    const zipPath = path.join(seedSrc, "archives", "pack-basics-1.0.0.zip");
    writeFile(zipPath, "PK-fake-zip-content");
    writeFile(path.join(seedSrc, "extra-ignored.txt"), "not-copied");
    writeFile(path.join(seedSrc, "trust-roots.json"), '{"schemaVersion":1,"version":1,"keys":[]}');
    const zipSha = sha256File(zipPath);
    writeFile(
      path.join(seedSrc, "marketplace.json"),
      JSON.stringify({
        schemaVersion: 3,
        sequence: 1,
        plugins: [
          {
            id: "nexteda.pack-basics",
            version: "1.0.0",
            source: "archives/pack-basics-1.0.0.zip",
            archiveSha256: zipSha,
          },
        ],
      }),
    );

    const seedRes = await stageResources({
      targetDir: box.targetDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      lean: true,
      withSeedCache: true,
      seedCacheDir: seedSrc,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    assert.equal(seedRes.seedCacheCount, 1);
    assert.ok(fs.existsSync(path.join(box.outDir, "seed-cache/marketplace.json")));
    assert.ok(fs.existsSync(path.join(box.outDir, "seed-cache/trust-roots.json")));
    assert.ok(fs.existsSync(path.join(box.outDir, "seed-cache/archives/pack-basics-1.0.0.zip")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "seed-cache/extra-ignored.txt")));
    const seedNotices = fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(seedNotices, /Offline Seed-Cache Packages/);
    assert.match(seedNotices, new RegExp(zipSha));

    // 3. Seed-cache tamper rejection
    writeFile(zipPath, "PK-tampered-1-byte!");
    assert.throws(() => stageSeedCache(seedSrc, path.join(box.base, "seed-bad")), /archiveSha256 mismatch/);

    // 4. parseCliArgs supports --lean, --with-seed-cache, --seed-cache-dir
    const cli = parseCliArgs([
      "--target-dir",
      "t",
      "--out",
      "o",
      "--lean",
      "--with-seed-cache",
      "--seed-cache-dir",
      "seed",
    ]);
    assert.equal(cli.lean, true);
    assert.equal(cli.withSeedCache, true);
    assert.equal(cli.seedCacheDir, "seed");
    assert.throws(
      () => parseCliArgs(["--target-dir", "t", "--out", "o", "--seed-cache-dir", "--lean"]),
      /requires a value/,
    );
  } finally {
    box.cleanup();
  }
});

test("supports polyglot Python and WASI WASM plugins and rejects malformed wasm permissions", async () => {
  const box = makeFakeSandbox();
  try {
    // Add a valid Python process plugin
    const pyDir = path.join(box.pluginsDir, "py-bom");
    writeFile(path.join(pyDir, "server.py"), "print('ok')\n");
    writeFile(
      path.join(pyDir, "nexteda-plugin.json"),
      JSON.stringify({
        schemaVersion: 1,
        id: "acme.py-bom",
        name: "Python BOM",
        version: "1.0.0",
        kind: "process",
        license: "MIT",
        entry: "server.py",
        files: ["server.py"],
        contentSha256: computePluginContentSha256(pyDir, ["server.py"]),
        permissions: {
          filesystem: "project-readonly",
          output: "none",
          network: "none",
          externalBinary: ["python"],
        },
        signature: { publisher: "acme", status: "unsigned" },
      }),
    );

    // Add a valid pure-compute WASI WASM plugin
    const wasmDir = path.join(box.pluginsDir, "wasm-calc");
    fs.mkdirSync(wasmDir, { recursive: true });
    fs.writeFileSync(path.join(wasmDir, "calc.wasm"), Buffer.from([0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0]));
    writeFile(
      path.join(wasmDir, "nexteda-plugin.json"),
      JSON.stringify({
        schemaVersion: 1,
        id: "acme.wasm-calc",
        name: "WASM Calc",
        version: "1.0.0",
        kind: "wasm",
        license: "MIT",
        entry: "calc.wasm",
        files: ["calc.wasm"],
        contentSha256: computePluginContentSha256(wasmDir, ["calc.wasm"]),
        permissions: { filesystem: "none", output: "none", network: "none" },
        signature: { publisher: "acme", status: "unsigned" },
      }),
    );

    const res = await stageResources({
      targetDir: box.targetDir,
      pluginsDir: box.pluginsDir,
      outDir: box.outDir,
      exeSuffix: ".exe",
      nodeBinary: box.fakeNode,
      nodeMeta: box.fakeNodeMeta,
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
    });
    const ids = res.stagedPlugins.map((p) => p.id);
    assert.ok(ids.includes("acme.py-bom"));
    assert.ok(ids.includes("acme.wasm-calc"));

    // WASM requesting filesystem != "none" must be refused
    const badWasm = JSON.parse(fs.readFileSync(path.join(wasmDir, "nexteda-plugin.json"), "utf8"));
    badWasm.permissions.filesystem = "project-readonly";
    writeFile(path.join(wasmDir, "nexteda-plugin.json"), JSON.stringify(badWasm));
    await assert.rejects(
      () =>
        stageResources({
          targetDir: box.targetDir,
          pluginsDir: box.pluginsDir,
          outDir: box.outDir,
          exeSuffix: ".exe",
          nodeBinary: box.fakeNode,
          nodeMeta: box.fakeNodeMeta,
          skipSignatureCheck: true,
          skipNetProbe: true,
          skipHostCheck: true,
          thirdParty: NO_THIRD_PARTY,
        }),
      /pure-compute permissions/,
    );
  } finally {
    box.cleanup();
  }
});
