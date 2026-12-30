import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { buildPlugins } from "../../../scripts/build-plugins.mjs";
import { computePluginContentSha256, sha256File } from "../../../scripts/plugin-files.mjs";
import {
  authenticodeEnv,
  HOST_PROGRAMS,
  NET_PROBE_SCRIPT,
  parseCliArgs,
  stageNgspiceMinimal,
  stageResources,
} from "./stage-resources.mjs";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const NODE_META = JSON.parse(fs.readFileSync(path.join(HERE, "node-runtime.json"), "utf8"));
const NGSPICE_META = JSON.parse(fs.readFileSync(path.join(HERE, "ngspice-runtime.json"), "utf8"));
// Sandboxes have fake executables; the real npm/Rust collection has its own tests in third-party.test.mjs.
const NO_THIRD_PARTY = { npm: [], rust: [], target: "x86_64-pc-windows-msvc" };

function writeFile(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, "utf8");
}

/** What `nexteda-pkg plugin collect` writes for one plugin. */
function bring(seed, id, files, { kind = "pack", listed = Object.keys(files) } = {}) {
  const dir = path.join(seed, "packages", id);
  for (const [name, text] of Object.entries(files)) writeFile(path.join(dir, name), text);
  const manifest = { id, version: "0.1.0", kind, license: "Apache-2.0", files: listed };
  writeFile(path.join(dir, "nexteda-plugin.json"), JSON.stringify(manifest));
  writeFile(`${dir}.endorsement.json`, JSON.stringify({ claim: { id, version: "0.1.0" } }));
}

function makeFakeSandbox() {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-stage-test-"));
  const targetDir = path.join(base, "target");
  const seed = path.join(base, "seed");
  const outDir = path.join(base, "out");
  const fakeNode = path.join(base, "fake-node.bin");

  // Fake binaries (tests run with skipHostCheck/skipSignatureCheck/skipNetProbe for pure offline speed)
  for (const name of HOST_PROGRAMS) writeFile(path.join(targetDir, `${name}.exe`), `fake-${name}`);
  writeFile(fakeNode, "fake-node-26-binary");
  writeFile(path.join(seed, "trust-roots.json"), "{}");
  bring(
    seed,
    "nexteda.eda-jlceda",
    { "tool.wasm": "\0asm", "templates/v1/api.json": "{}" },
    { kind: "wasm" },
  );
  bring(
    seed,
    "nexteda.review-schematic",
    {
      "mcp/server.mjs": "export const ok = true;\n",
      LICENSE: "Apache License 2.0\n",
      NOTICE: "Upstream EasyEDA review engine (Apache-2.0)\n",
    },
    { kind: "process" },
  );
  const stage = (more = {}) =>
    stageResources({
      targetDir,
      seedCache: seed,
      outDir,
      exeSuffix: ".exe",
      nodeBinary: fakeNode,
      nodeMeta: { ...NODE_META, sha256: sha256File(fakeNode) },
      skipSignatureCheck: true,
      skipNetProbe: true,
      skipHostCheck: true,
      thirdParty: NO_THIRD_PARTY,
      ...more,
    });
  return {
    base,
    targetDir,
    seed,
    outDir,
    stage,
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

test("only the signed plugins come along, or none when that is said, and the notices speak for them", async () => {
  const box = makeFakeSandbox();
  try {
    const res = await box.stage();
    for (const name of HOST_PROGRAMS) assert.ok(fs.existsSync(path.join(box.outDir, `${name}.exe`)), name);
    assert.ok(fs.existsSync(path.join(box.outDir, "node.exe")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "plugins")));
    assert.deepEqual(
      res.stagedPlugins.map((p) => p.id),
      ["nexteda.eda-jlceda", "nexteda.review-schematic"],
    );
    const packages = path.join(box.outDir, "seed-cache/packages");
    assert.ok(fs.existsSync(path.join(packages, "nexteda.eda-jlceda/templates/v1/api.json")));
    assert.ok(fs.existsSync(path.join(packages, "nexteda.eda-jlceda.endorsement.json")));
    assert.ok(fs.existsSync(path.join(box.outDir, "seed-cache/trust-roots.json")));
    const read = () => fs.readFileSync(path.join(box.outDir, "THIRD-PARTY-NOTICES.txt"), "utf8");
    assert.match(read(), /Node\.js Runtime \(v26\.15\.1/);
    assert.match(read(), /Upstream EasyEDA review engine/);
    assert.match(read(), /License File: resources\/seed-cache\/packages\/nexteda\.review-schematic\/LICENSE/);

    await assert.rejects(() => box.stage({ seedCache: undefined }), /--seed-cache <dir>.*--without-plugins/);
    await assert.rejects(() => box.stage({ withoutPlugins: true }), /say which plugins come along/);
    const none = await box.stage({ seedCache: undefined, withoutPlugins: true });
    assert.deepEqual(none.stagedPlugins, []);
    assert.ok(!fs.existsSync(path.join(box.outDir, "seed-cache")));
    assert.match(read(), /None come with this installer/);
  } finally {
    box.cleanup();
  }
});

test("a seed cache with something missing or odd in it is refused", async () => {
  const box = makeFakeSandbox();
  const at = (name) => path.join(box.seed, name);
  try {
    for (const [name, why] of [
      ["trust-roots.json", /trust-roots\.json/],
      ["packages/nexteda.eda-jlceda.endorsement.json", /has no package or no endorsement/],
      ["packages/nexteda.eda-jlceda", /has no package or no endorsement/],
    ]) {
      fs.renameSync(at(name), at("away"));
      await assert.rejects(box.stage, why);
      fs.renameSync(at("away"), at(name));
    }
    bring(box.seed, "nexteda.other", { "a.md": "x" });
    const manifest = at("packages/nexteda.other/nexteda-plugin.json");
    writeFile(manifest, fs.readFileSync(manifest, "utf8").replace("nexteda.other", "nexteda.else"));
    await assert.rejects(box.stage, /holds nexteda\.else/);
    fs.rmSync(at("packages"), { recursive: true });
    fs.mkdirSync(at("packages"));
    await assert.rejects(box.stage, /holds no packages/);
  } finally {
    box.cleanup();
  }
});

test("a release brings every plugin of this repository, in the version it was made with", async () => {
  const box = makeFakeSandbox();
  const sources = path.join(box.base, "sources");
  const source = (id, version) =>
    writeFile(path.join(sources, id, "nexteda-plugin.json"), JSON.stringify({ id, version }));
  try {
    source("nexteda.eda-jlceda", "0.1.0");
    await box.stage({ sameAs: sources });
    source("nexteda.review-schematic", "0.2.0");
    source("nexteda.new", "0.1.0");
    await assert.rejects(
      () => box.stage({ sameAs: sources }),
      /publish these.*: nexteda\.new 0\.1\.0, nexteda\.review-schematic 0\.2\.0/,
    );
  } finally {
    box.cleanup();
  }
});

test("staging fails when the staged program refuses the seed cache", {
  skip: process.platform === "win32",
}, async () => {
  const box = makeFakeSandbox();
  const script = (name, body) => {
    writeFile(path.join(box.targetDir, `${name}.exe`), `#!/bin/sh\n${body}\n`);
    fs.chmodSync(path.join(box.targetDir, `${name}.exe`), 0o755);
  };
  const stage = () => box.stage({ skipHostCheck: false });
  try {
    for (const name of HOST_PROGRAMS) script(name, "exit 0");
    script("nexteda-pkg", '[ "$1" = plugin ] && { echo "no root key" >&2; exit 1; }; exit 0');
    await assert.rejects(stage, /does not take this seed cache \(1\): no root key/);
    script("nexteda-pkg", 'echo \'{"installed":[{"id":"nexteda.eda-jlceda"}]}\'');
    await assert.rejects(stage, /did not install nexteda\.review-schematic/);
    const both = '{"installed":[{"id":"nexteda.eda-jlceda"},{"id":"nexteda.review-schematic"}]}';
    script("nexteda-pkg", `echo '${both}'`);
    assert.equal((await stage()).stagedPlugins.length, 2);
  } finally {
    box.cleanup();
  }
});

test("rejects another Node than the pinned one", async () => {
  const box = makeFakeSandbox();
  try {
    const nodeMeta = { ...NODE_META, sha256: "0".repeat(64) };
    await assert.rejects(() => box.stage({ nodeMeta }), /node runtime SHA-256 mismatch/);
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

    const res = await box.stage({ withNgspice: true, ngspiceDir: ngSrc });
    assert.equal(res.ngspiceFileCount, 7);
    assert.ok(fs.existsSync(path.join(box.outDir, "programs/ngspice/bin/ngspice_con.exe")));
    assert.ok(fs.existsSync(path.join(box.outDir, "programs/ngspice/docs/COPYING")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "programs/ngspice/bin/ngspice.exe")));
    assert.ok(!fs.existsSync(path.join(box.outDir, "programs/ngspice/docs/ngspice-47-manual.pdf")));
    assert.ok(
      !fs.existsSync(path.join(box.outDir, "programs/ngspice/share/ngspice/scripts/extra-manual.pdf")),
    );
    assert.ok(!fs.existsSync(path.join(box.outDir, "programs/ngspice/examples/test.cir")));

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

test("this repository's plugins, as built, all verify cleanly with computePluginContentSha256", {
  skip: spawnSync("cargo", ["--version"]).status !== 0 && "cargo is not installed",
}, () => {
  const pluginsRoot = buildPlugins();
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
    for (const unsafeOut of [box.base, box.targetDir, box.seed, path.parse(box.base).root]) {
      await assert.rejects(
        () => box.stage({ repoRoot: box.base, outDir: unsafeOut }),
        /refusing to wipe unsafe outDir/,
      );
    }
    // Verify nothing in box.targetDir or box.seed was wiped!
    assert.ok(fs.existsSync(path.join(box.targetDir, "nexteda-host.exe")));
    assert.ok(fs.existsSync(path.join(box.seed, "trust-roots.json")));
  } finally {
    box.cleanup();
  }
});

test("rejects real directory junctions/symlinks in plugin trees and ngspice source trees", async () => {
  const box = makeFakeSandbox();
  try {
    const outsideDir = path.join(box.base, "outside");
    writeFile(path.join(outsideDir, "secret.txt"), "do-not-stage\n");

    // 1. Symlink/junction inside a plugin
    createDirLink(path.join(box.seed, "packages/nexteda.review-schematic/linked"), outsideDir);
    await assert.rejects(box.stage, /non-regular file or symlink/);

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

test("rejects empty binaries, and normalizes lowercase docs/copying", async () => {
  const box = makeFakeSandbox();
  try {
    // 1. Empty (0-byte) host binary rejected
    fs.writeFileSync(path.join(box.targetDir, "nexteda-host.exe"), "");
    await assert.rejects(() => box.stage(), /refusing to stage empty binary/);
    fs.writeFileSync(path.join(box.targetDir, "nexteda-host.exe"), "fake-host-exe");

    // 2. Lowercase docs/copying in ngspice normalized to docs/COPYING
    const ngSrc = path.join(box.base, "ngspice-case");
    writeFile(path.join(ngSrc, "Spice64/bin/ngspice_con.exe"), "con");
    writeFile(path.join(ngSrc, "Spice64/docs/copying"), "BSD/LGPL/GPL");
    const staged = stageNgspiceMinimal(ngSrc, path.join(box.base, "ng-case-out"));
    assert.ok(staged.includes("docs/COPYING"));
  } finally {
    box.cleanup();
  }
});

test("streaming sha256File matches reference digest across multi-chunk (>256 KiB) files", async () => {
  const box = makeFakeSandbox();
  try {
    const bigFile = path.join(box.base, "big.bin");
    const data = crypto.randomBytes(600 * 1024 + 137);
    fs.writeFileSync(bigFile, data);
    const expected = crypto.createHash("sha256").update(data).digest("hex");
    assert.equal(sha256File(bigFile), expected);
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
