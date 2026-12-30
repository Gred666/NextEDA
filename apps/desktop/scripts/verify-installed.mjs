#!/usr/bin/env node
// Post-install smoke verification gate for packaged NextEDA Windows builds.
// Spawns `<installDir>/resources/nexteda-host.exe mcp` on a clean temporary project,
// calls `plugins_list` until startup settles, and asserts every built-in `process` plugin
// reaches `running` with zero warnings (confirming Node 26 --permission network denial).
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const KNOWN_FLAGS = new Set(["--install-dir", "--timeout-ms", "--expect-ngspice"]);

function requireArgValue(argv, index, flag) {
  const val = argv[index + 1];
  if (val === undefined || val === "" || KNOWN_FLAGS.has(val)) {
    throw new Error(`${flag} requires a value`);
  }
  return val;
}

export function parseArgs(argv) {
  const opts = { installDir: null, timeoutMs: 30_000, expectNgspice: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--install-dir") {
      opts.installDir = requireArgValue(argv, i, a);
      i++;
    } else if (a === "--timeout-ms") {
      opts.timeoutMs = Number(requireArgValue(argv, i, a));
      i++;
    } else if (a === "--expect-ngspice") opts.expectNgspice = true;
    else throw new Error(`unknown argument: ${a}`);
  }
  if (!opts.installDir) throw new Error("--install-dir <path> is required");
  if (!Number.isFinite(opts.timeoutMs) || opts.timeoutMs <= 0) {
    throw new Error("--timeout-ms must be a positive number");
  }
  return opts;
}

function assertFileAsset(targetPath, label) {
  let st;
  try {
    st = fs.statSync(targetPath);
  } catch (err) {
    if (err && err.code === "ENOENT") {
      throw new Error(`missing required installed asset (${label}): ${targetPath}`);
    }
    throw err;
  }
  if (!st.isFile() || st.size === 0) {
    throw new Error(`empty or invalid installed asset (${label}): ${targetPath}`);
  }
}

function assertDirAsset(targetPath, label) {
  let st;
  try {
    st = fs.statSync(targetPath);
  } catch (err) {
    if (err && err.code === "ENOENT") {
      throw new Error(`missing required installed asset (${label}): ${targetPath}`);
    }
    throw err;
  }
  if (!st.isDirectory()) {
    throw new Error(`invalid installed asset (${label}, expected directory): ${targetPath}`);
  }
}

function readExpectedInstalledPlugins(pluginsDir) {
  const expected = [];
  for (const entry of fs.readdirSync(pluginsDir, { withFileTypes: true })) {
    if (entry.isSymbolicLink() || !entry.isDirectory()) continue;
    const manifestPath = path.join(pluginsDir, entry.name, "nexteda-plugin.json");
    if (!fs.existsSync(manifestPath)) continue;
    const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    if (manifest.id) {
      expected.push({ id: manifest.id, kind: String(manifest.kind ?? "").toLowerCase() });
    }
  }
  return expected;
}

/** Ids the installer brings in `seed-cache/`: the host installs them after it has started. */
function readSeededIds(resourcesDir) {
  const packagesDir = path.join(resourcesDir, "seed-cache", "packages");
  if (!fs.existsSync(packagesDir)) return [];
  return fs
    .readdirSync(packagesDir)
    .filter((name) => name.endsWith(".endorsement.json"))
    .map((name) => JSON.parse(fs.readFileSync(path.join(packagesDir, name), "utf8")).claim.id);
}

function startHostMcp(command, argsPrefix, projectDir, pluginsDir, dataDir) {
  const child = spawn(
    command,
    [...argsPrefix, "mcp", "--project", projectDir, "--plugins", pluginsDir, "--eager-plugins"],
    {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
      // 不指定就是用户真实的数据目录：会写进去，用户自己装的、停用的插件也会影响结果
      env: { ...process.env, NEXTEDA_DATA_DIR: dataDir },
    },
  );

  const waiting = new Map();
  let stdoutBuf = "";
  let stderrLog = "";
  let nextId = 1;
  let closedError = null;
  let closed = false;

  const failPending = (err) => {
    closedError = err;
    for (const entry of waiting.values()) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    waiting.clear();
  };

  child.stdin.on("error", () => {
    // Ignore EPIPE when host exits while writing; surfaced via close/error handler.
  });
  child.stderr.setEncoding("utf8").on("data", (chunk) => {
    stderrLog += chunk;
  });
  child.on("error", (err) => {
    closed = true;
    failPending(new Error(`failed to spawn nexteda-host: ${err.message}`));
  });
  child.on("close", (code, signal) => {
    closed = true;
    failPending(new Error(`nexteda-host exited early (code=${code}, signal=${signal}): ${stderrLog.trim()}`));
  });
  child.stdout.setEncoding("utf8").on("data", (chunk) => {
    stdoutBuf += chunk;
    for (let i = stdoutBuf.indexOf("\n"); i >= 0; i = stdoutBuf.indexOf("\n")) {
      const line = stdoutBuf.slice(0, i).trim();
      stdoutBuf = stdoutBuf.slice(i + 1);
      if (!line) continue;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        continue;
      }
      if (msg.id !== undefined && waiting.has(msg.id)) {
        const entry = waiting.get(msg.id);
        clearTimeout(entry.timer);
        waiting.delete(msg.id);
        entry.resolve(msg);
      }
    }
  });

  const request = (method, params, timeoutMs) =>
    new Promise((resolve, reject) => {
      if (closedError) return reject(closedError);
      const id = nextId++;
      const timer = setTimeout(
        () => {
          if (!waiting.has(id)) return;
          waiting.delete(id);
          reject(new Error(`timed out waiting for MCP response to "${method}" after ${timeoutMs}ms`));
        },
        Math.max(1, timeoutMs),
      );
      waiting.set(id, { resolve, reject, timer });
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });

  const notify = (method, params) => {
    if (!closedError) {
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`);
    }
  };

  const close = () =>
    new Promise((resolve) => {
      if (closed || child.exitCode !== null || child.signalCode !== null) return resolve();
      let settled = false;
      const done = () => {
        if (settled) return;
        settled = true;
        clearTimeout(graceTimer);
        clearTimeout(forceTimer);
        resolve();
      };
      const forceTimer = setTimeout(done, 7000);
      const graceTimer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {
          done();
        }
      }, 2000);
      child.once("close", done);
      try {
        child.stdin.end();
      } catch {
        try {
          child.kill("SIGKILL");
        } catch {
          done();
        }
      }
    });

  return { request, notify, close, getStderr: () => stderrLog };
}

function extractPluginsList(callResp) {
  if (callResp.error) {
    throw new Error(`plugins_list JSON-RPC error: ${JSON.stringify(callResp.error)}`);
  }
  const result = callResp.result;
  if (!result || result.isError) {
    throw new Error(`plugins_list returned error: ${JSON.stringify(result)}`);
  }
  if (result.structuredContent && Array.isArray(result.structuredContent.plugins)) {
    return result.structuredContent.plugins;
  }
  const text = result.content?.[0]?.text;
  if (typeof text === "string") {
    const parsed = JSON.parse(text);
    if (Array.isArray(parsed)) return parsed;
    if (Array.isArray(parsed.plugins)) return parsed.plugins;
  }
  throw new Error(`unexpected plugins_list payload: ${JSON.stringify(result)}`);
}

async function sleep(ms) {
  await new Promise((r) => setTimeout(r, ms));
}

export async function verifyInstalled(opts) {
  const installDir = path.resolve(opts.installDir);
  const resourcesDir = path.join(installDir, "resources");
  const hostExe = path.join(resourcesDir, process.platform === "win32" ? "nexteda-host.exe" : "nexteda-host");
  const credExe = path.join(resourcesDir, process.platform === "win32" ? "nexteda-cred.exe" : "nexteda-cred");
  const pkgExe = path.join(resourcesDir, process.platform === "win32" ? "nexteda-pkg.exe" : "nexteda-pkg");
  const wasmExe = path.join(resourcesDir, process.platform === "win32" ? "nexteda-wasm.exe" : "nexteda-wasm");
  const nodeExe = path.join(resourcesDir, process.platform === "win32" ? "node.exe" : "node");
  const pluginsDir = path.join(resourcesDir, "plugins");
  const noticesFile = path.join(resourcesDir, "THIRD-PARTY-NOTICES.txt");

  assertFileAsset(hostExe, "nexteda-host");
  assertFileAsset(credExe, "nexteda-cred");
  assertFileAsset(pkgExe, "nexteda-pkg");
  assertFileAsset(wasmExe, "nexteda-wasm");
  assertFileAsset(nodeExe, "bundled Node 26 runtime");
  assertDirAsset(pluginsDir, "staged plugins directory");
  assertFileAsset(noticesFile, "THIRD-PARTY-NOTICES.txt");

  if (opts.expectNgspice) {
    assertFileAsset(path.join(resourcesDir, "ngspice", "bin", "ngspice_con.exe"), "ngspice_con.exe");
    assertFileAsset(path.join(resourcesDir, "ngspice", "docs", "COPYING"), "ngspice COPYING");
  }

  const expectedInstalled = readExpectedInstalledPlugins(pluginsDir);
  const seededIds = readSeededIds(resourcesDir);
  const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-install-smoke-")));
  const tmpProject = path.join(tmp, "project");
  fs.mkdirSync(tmpProject);
  const spawnCmd = opts.hostCommand?.command ?? hostExe;
  const spawnArgsPrefix = opts.hostCommand?.argsPrefix ?? [];
  // From spawning the host: to its `initialize` answer, and to the last plugin having started.
  const spawned = performance.now();
  const sinceSpawn = () => Math.round(performance.now() - spawned);
  const client = startHostMcp(spawnCmd, spawnArgsPrefix, tmpProject, pluginsDir, path.join(tmp, "data"));
  const deadline = Date.now() + opts.timeoutMs;
  const remainingMs = () => Math.max(1, deadline - Date.now());
  const POLL_MS = 250;

  try {
    const init = await client.request(
      "initialize",
      {
        protocolVersion: "2025-06-18",
        capabilities: {},
        clientInfo: { name: "nexteda-verify-installed", version: "0.1.0" },
      },
      remainingMs(),
    );
    if (init.error) throw new Error(`initialize failed: ${JSON.stringify(init.error)}`);
    const initializeMs = sinceSpawn();
    client.notify("notifications/initialized", {});

    let plugins = [];
    while (true) {
      const resp = await client.request("tools/call", { name: "plugins_list", arguments: {} }, remainingMs());
      plugins = extractPluginsList(resp);
      const processPlugins = plugins.filter((p) => String(p.kind).toLowerCase() === "process");
      const anyStarting = processPlugins.some((p) => !p.process || p.process.state === "starting");
      const missing = seededIds.filter((id) => !plugins.some((p) => p.id === id));
      if (!anyStarting && missing.length === 0) break;
      // Time for one more look has to be left, or a late answer would hide what is missing.
      if (deadline - Date.now() < 2 * POLL_MS) {
        if (missing.length > 0) {
          throw new Error(`the host did not install from seed-cache: ${missing.join(", ")}`);
        }
        throw new Error(
          `timed out waiting for process plugins to finish starting: ${JSON.stringify(processPlugins)}`,
        );
      }
      await sleep(POLL_MS);
    }
    const pluginsStartedMs = sinceSpawn();

    const reportedById = new Map(plugins.map((p) => [p.id, p]));
    for (const exp of expectedInstalled) {
      if (!reportedById.has(exp.id)) {
        throw new Error(`missing expected installed plugin in plugins_list: ${exp.id}`);
      }
    }

    const processPlugins = plugins.filter((p) => String(p.kind).toLowerCase() === "process");
    if (processPlugins.length === 0) {
      throw new Error("expected at least one built-in process plugin in installed resources/plugins");
    }

    const failures = [];
    for (const p of processPlugins) {
      const st = p.process;
      if (st?.state !== "running") {
        failures.push(
          `${p.id}: state=${st?.state ?? "missing"} reason=${st?.reason ?? st?.error ?? "unknown"}`,
        );
      } else if (st.warning != null && String(st.warning).length > 0) {
        failures.push(`${p.id}: unexpected warning="${st.warning}"`);
      }
    }
    if (failures.length > 0) {
      throw new Error(`installed plugin smoke check failed:\n  - ${failures.join("\n  - ")}`);
    }

    return {
      totalPlugins: plugins.length,
      timings: { initializeMs, pluginsStartedMs },
      runningProcessPlugins: processPlugins.map((p) => ({
        id: p.id,
        pid: p.process.pid,
        tools: p.process.tools,
      })),
    };
  } finally {
    await client.close();
    fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}

const isMain =
  process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));
if (isMain) {
  verifyInstalled(parseArgs(process.argv.slice(2)))
    .then((summary) => {
      console.log(JSON.stringify({ ok: true, ...summary }, null, 2));
    })
    .catch((err) => {
      console.error(`verify-installed FAILED: ${err.message || err}`);
      process.exit(1);
    });
}
