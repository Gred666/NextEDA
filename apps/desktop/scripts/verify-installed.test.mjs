import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { HOST_PROGRAMS } from "./stage-resources.mjs";
import { parseArgs, verifyInstalled } from "./verify-installed.mjs";

function writeFile(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, "utf8");
}

function makeFakeInstall({ includeNgspice = false } = {}) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-verify-test-"));
  const installDir = path.join(base, "install");
  const resourcesDir = path.join(installDir, "resources");
  const nodeName = process.platform === "win32" ? "node.exe" : "node";

  for (const name of HOST_PROGRAMS) {
    writeFile(path.join(resourcesDir, process.platform === "win32" ? `${name}.exe` : name), `fake ${name}`);
  }
  writeFile(path.join(resourcesDir, nodeName), "fake-node-binary");
  writeFile(path.join(resourcesDir, "THIRD-PARTY-NOTICES.txt"), "Notices\n");

  for (const id of ["nexteda.eda-jlceda", "nexteda.review-schematic", "nexteda.pack-jlceda-basics"]) {
    writeFile(
      path.join(resourcesDir, "seed-cache/packages", `${id}.endorsement.json`),
      JSON.stringify({ claim: { id, version: "0.1.0" } }),
    );
  }

  if (includeNgspice) {
    writeFile(path.join(resourcesDir, "programs", "ngspice", "bin", "ngspice_con.exe"), "fake-ngspice");
    writeFile(path.join(resourcesDir, "programs", "ngspice", "docs", "COPYING"), "BSD/LGPL/GPL");
  }

  const hostScript = path.join(base, "fake-host.mjs");
  return {
    base,
    installDir,
    resourcesDir,
    hostScript,
    cleanup: () => fs.rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }),
  };
}

function writeFakeHost(scriptPath, mode) {
  const code = `
import path from "node:path";
import readline from "node:readline";

const project = process.argv[process.argv.indexOf("--project") + 1];
if (!process.argv.includes("--eager-plugins")) {
  process.stderr.write("verify-installed must pass --eager-plugins so every bundled plugin is smoke-tested\\n");
  process.exit(44);
}
const mode = ${JSON.stringify(mode)};
if (process.argv.includes("--plugins") !== (mode === "folder")) {
  process.stderr.write("only the installer's own plugins count, unless a folder was given\\n");
  process.exit(45);
}
if (process.env.NEXTEDA_DATA_DIR !== path.join(path.dirname(project), "data")) {
  process.stderr.write("the user's own data folder would be used\\n");
  process.exit(43);
}

let callCount = 0;

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === "initialize") {
    if (mode === "hang-init") return;
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "2025-06-18" } }) + "\\n");
    return;
  }
  if (msg.method === "notifications/initialized") return;
  if (msg.method === "tools/call" && msg.params?.name === "plugins_list") {
    callCount++;
    if (mode === "hang-list") return;
    if (mode === "crash-early") {
      process.stderr.write("fatal: simulated host crash\\n");
      process.exit(42);
    }
    let plugins;
    if (mode === "starting-then-running") {
      const state = callCount < 3 ? "starting" : "running";
      plugins = [
        { id: "nexteda.eda-jlceda", kind: "wasm", process: state === "starting" ? { state: "starting" } : { state: "running", pid: 101, tools: 8, warning: null } },
        { id: "nexteda.review-schematic", kind: "process", process: state === "starting" ? { state: "starting" } : { state: "running", pid: 102, tools: 1, warning: null } },
        { id: "nexteda.pack-jlceda-basics", kind: "pack", process: null },
      ];
    } else if (mode === "failed-plugin") {
      plugins = [
        { id: "nexteda.eda-jlceda", kind: "wasm", process: { state: "running", pid: 101, tools: 8, warning: null } },
        { id: "nexteda.review-schematic", kind: "process", process: { state: "failed", reason: "Node 24 cannot block network" } },
        { id: "nexteda.pack-jlceda-basics", kind: "pack", process: null },
      ];
    } else if (mode === "warning-plugin") {
      plugins = [
        { id: "nexteda.eda-jlceda", kind: "wasm", process: { state: "running", pid: 101, tools: 8, warning: null } },
        { id: "nexteda.review-schematic", kind: "process", process: { state: "running", pid: 102, tools: 1, warning: "NEXTEDA_ALLOW_NODE_NETWORK=1" } },
        { id: "nexteda.pack-jlceda-basics", kind: "pack", process: null },
      ];
    } else if (mode === "missing-plugin") {
      plugins = [
        { id: "nexteda.eda-jlceda", kind: "wasm", process: { state: "running", pid: 101, tools: 8, warning: null } },
        { id: "nexteda.pack-jlceda-basics", kind: "pack", process: null },
      ];
    } else {
      plugins = [
        { id: "nexteda.eda-jlceda", kind: "wasm", process: { state: "running", pid: 101, tools: 8, warning: null } },
        { id: "nexteda.review-schematic", kind: "process", process: { state: "running", pid: 102, tools: 1, warning: null } },
        { id: "nexteda.pack-jlceda-basics", kind: "pack", process: null },
      ];
    }
    if (mode === "seeds" && callCount >= 3) {
      plugins.push({ id: "nexteda.pack-brought-along", kind: "pack", process: null });
    }
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0",
      id: msg.id,
      result: {
        content: [{ type: "text", text: JSON.stringify({ plugins }) }],
        structuredContent: { plugins },
      },
    }) + "\\n");
  }
});
`;
  writeFile(scriptPath, code);
}

test("parseArgs validates required options and rejects missing option values", () => {
  assert.throws(() => parseArgs([]), /--install-dir/);
  assert.throws(() => parseArgs(["--install-dir"]), /requires a value/);
  assert.throws(() => parseArgs(["--install-dir", "--expect-ngspice"]), /requires a value/);
  assert.throws(() => parseArgs(["--install-dir", "C:/app", "--timeout-ms"]), /requires a value/);
  assert.throws(() => parseArgs(["--install-dir", "C:/app", "--timeout-ms", "0"]), /positive number/);
  assert.throws(() => parseArgs(["--install-dir", "C:/app", "--bogus"]), /unknown argument/);
  const parsed = parseArgs(["--install-dir", "C:/app", "--timeout-ms", "5000", "--expect-ngspice"]);
  assert.deepEqual(parsed, { installDir: "C:/app", timeoutMs: 5000, expectNgspice: true });
});

test("verifyInstalled waits for starting -> running convergence and verifies ngspice assets", async () => {
  const box = makeFakeInstall({ includeNgspice: true });
  try {
    writeFakeHost(box.hostScript, "starting-then-running");
    const res = await verifyInstalled({
      installDir: box.installDir,
      timeoutMs: 10_000,
      expectNgspice: true,
      hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
    });
    assert.equal(res.totalPlugins, 3);
    assert.ok(res.timings.initializeMs >= 0 && res.timings.pluginsStartedMs >= res.timings.initializeMs);
    assert.equal(res.runningProcessPlugins.length, 2);
    assert.deepEqual(res.runningProcessPlugins.map((p) => p.id).sort(), [
      "nexteda.eda-jlceda",
      "nexteda.review-schematic",
    ]);
  } finally {
    box.cleanup();
  }
});

test("verifyInstalled rejects failed plugin, warning plugin, and missing staged plugin", async () => {
  const box = makeFakeInstall();
  try {
    writeFakeHost(box.hostScript, "failed-plugin");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 5_000,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /nexteda\.review-schematic: state=failed reason=Node 24 cannot block network/,
    );

    writeFakeHost(box.hostScript, "warning-plugin");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 5_000,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /unexpected warning="NEXTEDA_ALLOW_NODE_NETWORK=1"/,
    );

    writeFakeHost(box.hostScript, "missing-plugin");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 1_500,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /did not appear: nexteda\.review-schematic/,
    );
  } finally {
    box.cleanup();
  }
});

test("verifyInstalled enforces timeout when host hangs on initialize or plugins_list and reports early exit stderr", async () => {
  const box = makeFakeInstall();
  try {
    writeFakeHost(box.hostScript, "hang-init");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 400,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /timed out/i,
    );

    writeFakeHost(box.hostScript, "hang-list");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 400,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /timed out/i,
    );

    writeFakeHost(box.hostScript, "crash-early");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 5_000,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /exited early.*simulated host crash/,
    );
  } finally {
    box.cleanup();
  }
});

test("verifyInstalled waits for what the installer brings in seed-cache, and says when it does not come", async () => {
  const box = makeFakeInstall();
  try {
    writeFile(
      path.join(box.resourcesDir, "seed-cache/packages/nexteda.pack-brought-along.endorsement.json"),
      JSON.stringify({ claim: { id: "nexteda.pack-brought-along", version: "0.1.0" } }),
    );
    const verify = (timeoutMs) =>
      verifyInstalled({
        installDir: box.installDir,
        timeoutMs,
        expectNgspice: false,
        hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
      });
    writeFakeHost(box.hostScript, "seeds");
    assert.equal((await verify(20_000)).totalPlugins, 4);
    writeFakeHost(box.hostScript, "ok");
    await assert.rejects(() => verify(1_500), /did not appear: nexteda\.pack-brought-along/);
  } finally {
    box.cleanup();
  }
});

test("an installer without plugins is tried with those in a folder, never with none", async () => {
  const box = makeFakeInstall();
  try {
    fs.rmSync(path.join(box.resourcesDir, "seed-cache"), { recursive: true });
    const verify = (pluginsDir) =>
      verifyInstalled({
        installDir: box.installDir,
        timeoutMs: 5_000,
        pluginsDir,
        hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
      });
    await assert.rejects(() => verify(), /brings no plugins/);
    const folder = path.join(box.base, "plugins");
    writeFile(path.join(folder, "x/nexteda-plugin.json"), JSON.stringify({ id: "nexteda.eda-jlceda" }));
    writeFakeHost(box.hostScript, "folder");
    assert.equal((await verify(folder)).totalPlugins, 3);
  } finally {
    box.cleanup();
  }
});

test("verifyInstalled rejects missing or empty required installed assets", async () => {
  const box = makeFakeInstall({ includeNgspice: false });
  try {
    writeFakeHost(box.hostScript, "ok");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 5_000,
          expectNgspice: true,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /missing required installed asset \(ngspice_con\.exe\)/,
    );

    // Without one of them something plugins count on is missing, though the host starts.
    for (const helper of HOST_PROGRAMS) {
      const exe = path.join(box.resourcesDir, process.platform === "win32" ? `${helper}.exe` : helper);
      fs.renameSync(exe, `${exe}.away`);
      await assert.rejects(
        () =>
          verifyInstalled({
            installDir: box.installDir,
            timeoutMs: 5_000,
            expectNgspice: false,
            hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
          }),
        new RegExp(`missing required installed asset \\(${helper}\\)`),
      );
      fs.renameSync(`${exe}.away`, exe);
    }

    // Empty host binary must be rejected
    const hostName = process.platform === "win32" ? "nexteda-host.exe" : "nexteda-host";
    fs.writeFileSync(path.join(box.resourcesDir, hostName), "");
    await assert.rejects(
      () =>
        verifyInstalled({
          installDir: box.installDir,
          timeoutMs: 5_000,
          expectNgspice: false,
          hostCommand: { command: process.execPath, argsPrefix: [box.hostScript] },
        }),
      /empty or invalid installed asset \(nexteda-host\)/,
    );
  } finally {
    box.cleanup();
  }
});
