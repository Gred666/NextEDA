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

function parseArgs(argv) {
  const opts = { installDir: null, timeoutMs: 30_000, expectNgspice: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--install-dir") opts.installDir = argv[++i];
    else if (a === "--timeout-ms") opts.timeoutMs = Number(argv[++i]);
    else if (a === "--expect-ngspice") opts.expectNgspice = true;
    else throw new Error(`unknown argument: ${a}`);
  }
  if (!opts.installDir) throw new Error("--install-dir <path> is required");
  if (!Number.isFinite(opts.timeoutMs) || opts.timeoutMs <= 0) {
    throw new Error("--timeout-ms must be a positive number");
  }
  return opts;
}

function assertExists(targetPath, label) {
  if (!fs.existsSync(targetPath)) {
    throw new Error(`missing required installed asset (${label}): ${targetPath}`);
  }
}

function startHostMcp(hostExe, projectDir, pluginsDir) {
  const child = spawn(hostExe, ["mcp", "--project", projectDir, "--plugins", pluginsDir], {
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });

  const waiting = new Map();
  let stdoutBuf = "";
  let stderrLog = "";
  let nextId = 1;
  let exited = null;

  child.stderr.setEncoding("utf8").on("data", (chunk) => {
    stderrLog += chunk;
  });
  child.on("exit", (code, signal) => {
    exited = new Error(`nexteda-host exited early (code=${code}, signal=${signal}): ${stderrLog.trim()}`);
    for (const { reject } of waiting.values()) reject(exited);
    waiting.clear();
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
        waiting.get(msg.id).resolve(msg);
        waiting.delete(msg.id);
      }
    }
  });

  const request = (method, params) =>
    new Promise((resolve, reject) => {
      if (exited) return reject(exited);
      const id = nextId++;
      waiting.set(id, { resolve, reject });
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });

  const notify = (method, params) => {
    if (!exited) {
      child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method, params })}\n`);
    }
  };

  const close = () =>
    new Promise((resolve) => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      const timer = setTimeout(() => {
        try {
          child.kill("SIGKILL");
        } catch {
          // ignore
        }
        resolve();
      }, 5000);
      child.once("exit", () => {
        clearTimeout(timer);
        resolve();
      });
      child.stdin.end();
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
  const nodeExe = path.join(resourcesDir, process.platform === "win32" ? "node.exe" : "node");
  const pluginsDir = path.join(resourcesDir, "plugins");
  const noticesFile = path.join(resourcesDir, "THIRD-PARTY-NOTICES.txt");

  assertExists(hostExe, "nexteda-host");
  assertExists(nodeExe, "bundled Node 26 runtime");
  assertExists(pluginsDir, "staged plugins directory");
  assertExists(noticesFile, "THIRD-PARTY-NOTICES.txt");

  if (opts.expectNgspice) {
    assertExists(path.join(resourcesDir, "ngspice", "bin", "ngspice_con.exe"), "ngspice_con.exe");
    assertExists(path.join(resourcesDir, "ngspice", "docs", "COPYING"), "ngspice COPYING");
  }

  const tmpProject = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-install-smoke-")));
  const client = startHostMcp(hostExe, tmpProject, pluginsDir);
  try {
    const init = await client.request("initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "nexteda-verify-installed", version: "0.1.0" },
    });
    if (init.error) throw new Error(`initialize failed: ${JSON.stringify(init.error)}`);
    client.notify("notifications/initialized", {});

    const deadline = Date.now() + opts.timeoutMs;
    let plugins = [];
    while (true) {
      const resp = await client.request("tools/call", { name: "plugins_list", arguments: {} });
      plugins = extractPluginsList(resp);
      const processPlugins = plugins.filter((p) => String(p.kind).toLowerCase() === "process");
      const anyStarting = processPlugins.some((p) => !p.process || p.process.state === "starting");
      if (!anyStarting) break;
      if (Date.now() >= deadline) {
        throw new Error(
          `timed out waiting for process plugins to finish starting: ${JSON.stringify(processPlugins)}`,
        );
      }
      await sleep(250);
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
      runningProcessPlugins: processPlugins.map((p) => ({
        id: p.id,
        pid: p.process.pid,
        tools: p.process.tools,
      })),
    };
  } finally {
    await client.close();
    fs.rmSync(tmpProject, { recursive: true, force: true });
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
