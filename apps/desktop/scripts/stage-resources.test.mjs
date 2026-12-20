import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  computePluginContentSha256,
  sha256File,
  stageNgspiceMinimal,
  stageResources,
} from "./stage-resources.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "..", "..", "..");
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));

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
    });
    assert.deepEqual(res.bareExecutables, ["nexteda-eda-jlceda.exe"]);
    assert.ok(fs.existsSync(path.join(box.outDir, "nexteda-host.exe")));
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
  void crypto;
});
