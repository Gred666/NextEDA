// NextEDA tests for the MCP entry (not an upstream file). The server runs in a child process under the same
// Node permission grants the host gives this plugin (crates/host/src/plugin_launch.rs): read the plugin and the
// project, read and write only the plugin's run directories.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = fs.realpathSync.native(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'));
const FIXTURE = path.join(ROOT, 'tests', 'fixtures', 'projects', 'ne555.enet');
const [MAJOR, MINOR] = process.versions.node.split('.').map(Number);
const HAS_PERMISSION = MAJOR > 22 || (MAJOR === 22 && MINOR >= 13);
const NETWORK_DENIED = MAJOR >= 25;
const options = { skip: HAS_PERMISSION ? false : 'needs Node 22.13+ for --permission', timeout: 30_000 };

/** project/ with the fixture netlist, runs/<slug>/ for run directories, outside/ that nothing grants. */
function sandbox() {
  // Long, real paths: grants are matched as strings, and 8.3 short names do not match.
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'schreview-mcp-')));
  const box = {
    base,
    project: path.join(base, 'project'),
    runs: path.join(base, 'runs', 'nexteda_review_schematic'),
    outside: path.join(base, 'outside'),
  };
  for (const dir of [box.project, box.runs, box.outside]) fs.mkdirSync(dir, { recursive: true });
  fs.copyFileSync(FIXTURE, path.join(box.project, 'design.enet'));
  fs.copyFileSync(FIXTURE, path.join(box.outside, 'secret.enet'));
  return box;
}

const grants = box => [
  '--permission',
  `--allow-fs-read=${ROOT}`,
  `--allow-fs-read=${box.project}`,
  `--allow-fs-read=${box.runs}`,
  `--allow-fs-write=${box.runs}`,
];

function listTree(dir) {
  return fs.readdirSync(dir, { recursive: true }).map(String).sort();
}

/** The server as a child process; every stdout line must be a JSON-RPC message. */
function startServer(box) {
  const child = spawn(process.execPath, [...grants(box), path.join(ROOT, 'mcp', 'server.mjs')], {
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const waiting = new Map();
  let buffer = '';
  let nextId = 1;
  let broken = null;
  const failAll = err => {
    broken = err;
    for (const { reject } of waiting.values()) reject(err);
    waiting.clear();
  };
  child.stderr.resume();
  child.on('exit', code => failAll(new Error(`server exited (${code})`)));
  child.stdout.setEncoding('utf8').on('data', chunk => {
    buffer += chunk;
    for (let i = buffer.indexOf('\n'); i >= 0; i = buffer.indexOf('\n')) {
      const line = buffer.slice(0, i);
      buffer = buffer.slice(i + 1);
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        failAll(new Error(`stdout carried a line that is not JSON-RPC: ${line}`));
        return;
      }
      waiting.get(msg.id)?.resolve(msg);
      waiting.delete(msg.id);
    }
  });
  const request = (method, params) =>
    new Promise((resolve, reject) => {
      if (broken) return reject(broken);
      const id = nextId++;
      waiting.set(id, { resolve, reject });
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  const call = (args, runDir) =>
    request('tools/call', {
      name: 'schreview_run',
      arguments: args,
      ...(runDir === undefined ? {} : { _meta: { 'io.nexteda/runDir': runDir } }),
    }).then(msg => msg.result);
  const close = () =>
    new Promise(resolve => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      child.on('exit', resolve);
      child.stdin.end();
    });
  return { request, call, close };
}

test('speaks MCP and lists one strict, read-only tool', options, async () => {
  const server = startServer(sandbox());
  try {
    const init = await server.request('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'test', version: '0' },
    });
    assert.equal(init.result.protocolVersion, '2025-06-18');
    assert.deepEqual(init.result.capabilities, { tools: { listChanged: false } });
    const later = await server.request('initialize', { protocolVersion: '2099-01-01', capabilities: {} });
    assert.equal(later.result.protocolVersion, '2025-11-25');

    const { tools } = (await server.request('tools/list', {})).result;
    assert.deepEqual(tools.map(t => t.name), ['schreview_run']);
    assert.equal(tools[0].annotations.readOnlyHint, true);
    assert.equal(tools[0].inputSchema.additionalProperties, false);
    assert.deepEqual(tools[0].inputSchema.required, ['netlist']);

    assert.equal((await server.request('tools/call', { name: 'nope', arguments: {} })).error.code, -32602);
    assert.equal((await server.request('resources/list', {})).error.code, -32601);
  } finally {
    await server.close();
  }
});

test('reviews a project netlist and writes only into the host run directory', options, async () => {
  const box = sandbox();
  const runDir = path.join(box.runs, 'run-1');
  fs.mkdirSync(runDir);
  const projectBefore = listTree(box.project);
  const server = startServer(box);
  try {
    const result = await server.call({ netlist: path.join(box.project, 'design.enet') }, runDir);
    assert.notEqual(result.isError, true, JSON.stringify(result));
    const out = result.structuredContent;
    assert.equal(out.mode, 'quick');
    assert.equal(out.stats.components, 5);
    assert.equal(out.counts.P0 + out.counts.P1 + out.counts.P2 + out.counts.P3, out.findings);
    assert.deepEqual(out.skippedRules.map(r => r.ruleId).sort(), ['R005', 'R026']);
    assert.equal(out.pathsRelativeToRunDir, true);
    for (const file of ['findings.final.json', 'lint.json', 'report.html', 'report.json']) {
      assert.ok(out.files.includes(file), file);
      assert.ok(fs.statSync(path.join(runDir, file)).isFile(), file);
    }
    assert.deepEqual(JSON.parse(result.content[0].text), out);
    assert.deepEqual(listTree(box.project), projectBefore);
    assert.deepEqual(fs.readdirSync(box.runs), ['run-1']);
  } finally {
    await server.close();
  }
});

test('refuses missing, relative or used run directories and inputs it may not read', options, async () => {
  const box = sandbox();
  const netlist = path.join(box.project, 'design.enet');
  const fresh = name => {
    const dir = path.join(box.runs, name);
    fs.mkdirSync(dir);
    return dir;
  };
  const used = fresh('used');
  fs.writeFileSync(path.join(used, 'old.txt'), 'x');
  const server = startServer(box);
  const refused = async (args, runDir, pattern) => {
    const result = await server.call(args, runDir);
    assert.equal(result.isError, true, JSON.stringify(result));
    assert.match(result.content[0].text, pattern);
  };
  try {
    await refused({ netlist }, undefined, /no run directory/);
    await refused({ netlist }, 'runs/x', /not an absolute path/);
    await refused({ netlist }, used, /not empty/);
    const denied = fresh('denied');
    await refused({ netlist: path.join(box.outside, 'secret.enet') }, denied, /outside what this plugin may read/);
    await refused({ netlist: 'design.enet' }, denied, /absolute path/);
    await refused({ netlist, bom: path.join(box.outside, 'secret.enet') }, denied, /outside what this plugin may read/);
    await refused({ netlist, extra: 1 }, denied, /unknown arguments: extra/);
    assert.deepEqual(fs.readdirSync(denied), []);
  } finally {
    await server.close();
  }
});

test('the host grants deny writes outside the run directory, child processes and, on Node 25+, the network', options, t => {
  const box = sandbox();
  const script = `
    const fs = require('fs'), path = require('path');
    const attempt = async f => { try { await f(); return 'ok'; } catch (e) { return e.code || e.message; } };
    const connect = () => new Promise((resolve, reject) => {
      const socket = require('net').connect(9, '127.0.0.1', () => { socket.destroy(); resolve(); });
      socket.on('error', reject);
    });
    const [project, runs, outside, plugin] = process.argv.slice(1);
    (async () => console.log(JSON.stringify({
      readPlugin: await attempt(() => fs.readFileSync(path.join(plugin, 'nexteda-plugin.json'))),
      readProject: await attempt(() => fs.readFileSync(path.join(project, 'design.enet'))),
      writeRun: await attempt(() => fs.writeFileSync(path.join(runs, 'ok.txt'), 'x')),
      writeProject: await attempt(() => fs.writeFileSync(path.join(project, 'x.txt'), 'x')),
      writePlugin: await attempt(() => fs.writeFileSync(path.join(plugin, 'x.txt'), 'x')),
      readOutside: await attempt(() => fs.readFileSync(path.join(outside, 'secret.enet'))),
      childProcess: await attempt(() => require('child_process').spawnSync(process.execPath, ['-v'])),
      network: await attempt(connect),
    })))();
  `;
  const run = spawnSync(process.execPath, [...grants(box), '-e', script, box.project, box.runs, box.outside, ROOT], {
    encoding: 'utf8',
  });
  assert.equal(run.status, 0, run.stderr);
  const seen = JSON.parse(run.stdout);
  assert.equal(seen.readPlugin, 'ok');
  assert.equal(seen.readProject, 'ok');
  assert.equal(seen.writeRun, 'ok');
  for (const key of ['writeProject', 'writePlugin', 'readOutside', 'childProcess']) {
    assert.equal(seen[key], 'ERR_ACCESS_DENIED', key);
  }
  if (NETWORK_DENIED) assert.equal(seen.network, 'ERR_ACCESS_DENIED');
  else t.diagnostic(`Node ${process.versions.node} does not block the network under --permission: ${seen.network}`);
  assert.ok(!fs.existsSync(path.join(ROOT, 'x.txt')));
});
