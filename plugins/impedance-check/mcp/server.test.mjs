// Cross-process MCP server tests under the exact Node --permission grants the host applies.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = fs.realpathSync.native(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'));
const [MAJOR, MINOR] = process.versions.node.split('.').map(Number);
const HAS_PERMISSION = MAJOR > 22 || (MAJOR === 22 && MINOR >= 13);
const NETWORK_DENIED = MAJOR >= 25;
const options = { skip: HAS_PERMISSION ? false : 'needs Node 22.13+ for --permission', timeout: 30_000 };

function createSandbox() {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'imp-check-mcp-')));
  const box = {
    base,
    project: path.join(base, 'project'),
    runs: path.join(base, 'runs', 'nexteda_impedance_check'),
    outside: path.join(base, 'outside'),
  };
  for (const d of [box.project, box.runs, box.outside]) fs.mkdirSync(d, { recursive: true });
  const geom = {
    layerCount: 4,
    traces: [{ net: 'RF_50', layer: 'L1', x1Mm: 5, y1Mm: 10, x2Mm: 20, y2Mm: 10, widthMm: 0.13767 }],
    planes: [{ layer: 'L2', net: 'GND', rect: { minX: 0, minY: 0, maxX: 35, maxY: 30 } }],
    vias: [],
    pads: [],
  };
  fs.writeFileSync(path.join(box.project, 'geometry.json'), JSON.stringify(geom), 'utf8');
  fs.writeFileSync(path.join(box.outside, 'secret.json'), JSON.stringify(geom), 'utf8');
  return { ...box, cleanup: () => fs.rmSync(base, { recursive: true, force: true }) };
}

const grants = box => [
  '--permission',
  `--allow-fs-read=${ROOT}`,
  `--allow-fs-read=${box.project}`,
  `--allow-fs-read=${box.runs}`,
  `--allow-fs-write=${box.runs}`,
];

function startServer(box, nodeArgs = []) {
  const child = spawn(process.execPath, [...grants(box), ...nodeArgs, path.join(ROOT, 'mcp', 'server.mjs')], {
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
      try { msg = JSON.parse(line); } catch { failAll(new Error(`non-JSON-RPC line: ${line}`)); return; }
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
  const call = (name, args, runDir) =>
    request('tools/call', {
      name,
      arguments: args,
      ...(runDir === undefined ? {} : { _meta: { 'io.nexteda/runDir': runDir } }),
    }).then(msg => msg.result);
  const close = () =>
    new Promise(resolve => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      child.on('exit', resolve);
      child.stdin.end();
    });
  const sendRaw = line => {
    child.stdin.write(`${line}\n`);
  };
  return { request, call, close, sendRaw };
}

test('speaks MCP and exposes imp_solve and imp_check_board as strict read-only tools', options, async () => {
  const box = createSandbox();
  const server = startServer(box);
  try {
    const init = await server.request('initialize', { protocolVersion: '2025-06-18', capabilities: {} });
    assert.equal(init.result.protocolVersion, '2025-06-18');
    const { tools } = (await server.request('tools/list', {})).result;
    assert.deepEqual(tools.map(t => t.name), ['imp_solve', 'imp_check_board']);
    for (const tool of tools) {
      assert.equal(tool.annotations.readOnlyHint, true);
      assert.equal(tool.inputSchema.additionalProperties, false);
    }
    assert.equal((await server.request('tools/call', { name: 'nope', arguments: {} })).error.code, -32602);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('imp_solve and imp_check_board write only into host runDir and reject bad runDir/outside reads', options, async () => {
  const box = createSandbox();
  const r1 = path.join(box.runs, 'r1');
  const r2 = path.join(box.runs, 'r2');
  const used = path.join(box.runs, 'used');
  const clean = path.join(box.runs, 'clean');
  for (const d of [r1, r2, used, clean]) fs.mkdirSync(d);
  fs.writeFileSync(path.join(used, 'x.txt'), '1');
  const server = startServer(box);
  try {
    // 5.94 mil: JLCPCB's own calculator width for 50 Ohm on JLC04161H-3313 (2026-12-20).
    const s = await server.call('imp_solve', { stackupId: 'JLC04161H-3313', topology: 'microstrip', widthMm: 0.15088 }, r1);
    assert.notEqual(s.isError, true, JSON.stringify(s));
    assert.ok(Math.abs(s.structuredContent.z0Ohm - 50) <= 2.5, String(s.structuredContent.z0Ohm));
    assert.equal(s.structuredContent.pathsRelativeToRunDir, true);
    assert.ok(fs.statSync(path.join(r1, 'impedance-table.json')).isFile());

    const b = await server.call(
      'imp_check_board',
      {
        stackupId: 'JLC04161H-3313',
        constraints: {
          nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
          antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 50, maxY: 10 }],
        },
        pcbGeometry: path.join(box.project, 'geometry.json'),
      },
      r2,
    );
    assert.notEqual(b.isError, true, JSON.stringify(b));
    assert.equal(b.structuredContent.status, 'pass');
    assert.deepEqual(b.structuredContent.evidence, [{ reference: 'imp_check_board' }]);
    for (const f of ['si-report.json', 'si-report.md', 'si-report.html']) {
      assert.ok(fs.statSync(path.join(r2, f)).isFile());
    }

    // Nothing to measure on: the checks left out keep the run from carrying a pass (#452).
    const r3 = path.join(box.runs, 'r3');
    fs.mkdirSync(r3);
    const bare = await server.call('imp_check_board', { stackupId: 'JLC04161H-3313', constraints: { nets: [] } }, r3);
    assert.notEqual(bare.isError, true, JSON.stringify(bare));
    const [left] = bare.structuredContent.evidence;
    assert.ok(bare.structuredContent.skippedChecks.every(s => left.subject.includes(s.checkId)));
    assert.deepEqual([left.verdict, left.dependsOn], ['unverified', []]);

    // Negative cases
    const noRun = await server.call('imp_solve', { topology: 'microstrip', widthMm: 0.14 }, undefined);
    assert.equal(noRun.isError, true);
    assert.match(noRun.content[0].text, /no run directory/);

    const nonEmpty = await server.call('imp_solve', { topology: 'microstrip', widthMm: 0.14 }, used);
    assert.equal(nonEmpty.isError, true);
    assert.match(nonEmpty.content[0].text, /not empty/);

    const outside = await server.call(
      'imp_check_board',
      { constraints: { nets: [] }, pcbGeometry: path.join(box.outside, 'secret.json') },
      clean,
    );
    assert.equal(outside.isError, true);
    assert.match(outside.content[0].text, /outside what this plugin may read/);
    assert.deepEqual(fs.readdirSync(clean), []);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('host --permission grants deny project/plugin writes, outside reads, child spawn, and Node 25+ network', options, t => {
  const box = createSandbox();
  try {
    const probe = `
      const fs = require('fs'), path = require('path');
      const attempt = async f => { try { await f(); return 'ok'; } catch (e) { return e.code || e.message; } };
      const connect = () => new Promise((resolve, reject) => {
        const s = require('net').connect(9, '127.0.0.1', () => { s.destroy(); resolve(); });
        s.on('error', reject);
      });
      const [project, runs, outside, plugin] = process.argv.slice(1);
      (async () => console.log(JSON.stringify({
        readPlugin: await attempt(() => fs.readFileSync(path.join(plugin, 'nexteda-plugin.json'))),
        readProject: await attempt(() => fs.readFileSync(path.join(project, 'geometry.json'))),
        writeRun: await attempt(() => fs.writeFileSync(path.join(runs, 'ok.txt'), 'ok')),
        writeProject: await attempt(() => fs.writeFileSync(path.join(project, 'x.txt'), 'x')),
        writePlugin: await attempt(() => fs.writeFileSync(path.join(plugin, 'x.txt'), 'x')),
        readOutside: await attempt(() => fs.readFileSync(path.join(outside, 'secret.json'))),
        childProcess: await attempt(() => require('child_process').spawnSync(process.execPath, ['-v'])),
        network: await attempt(connect),
      })))();
    `;
    const run = spawnSync(process.execPath, [...grants(box), '-e', probe, box.project, box.runs, box.outside, ROOT], {
      encoding: 'utf8',
    });
    assert.equal(run.status, 0, run.stderr);
    const res = JSON.parse(run.stdout);
    assert.equal(res.readPlugin, 'ok');
    assert.equal(res.readProject, 'ok');
    assert.equal(res.writeRun, 'ok');
    for (const k of ['writeProject', 'writePlugin', 'readOutside', 'childProcess']) {
      assert.equal(res[k], 'ERR_ACCESS_DENIED', k);
    }
    if (NETWORK_DENIED) assert.equal(res.network, 'ERR_ACCESS_DENIED');
    else t.diagnostic(`Node ${process.versions.node} does not block network under --permission: ${res.network}`);
  } finally {
    box.cleanup();
  }
});

test('MCP server handles non-object JSON-RPC frames, invalid file-loaded JSON types, and unwritable runDir', options, async () => {
  const box = createSandbox();
  const emptyRoDir = path.join(box.project, 'empty-ro');
  const cleanRun = path.join(box.runs, 'clean-err');
  fs.mkdirSync(emptyRoDir);
  fs.mkdirSync(cleanRun);
  fs.writeFileSync(path.join(box.project, 'bad-constraints.json'), '[]', 'utf8');
  const server = startServer(box);
  try {
    // Non-object JSON-RPC frames must NOT crash the server
    server.sendRaw('null');
    server.sendRaw('42');
    server.sendRaw('[1, 2]');
    const pong = await server.request('ping', {});
    assert.deepEqual(pong.result, {});

    // File-loaded JSON array passed for object-only constraints must return clean ToolError
    const badFile = await server.call(
      'imp_check_board',
      { constraints: path.join(box.project, 'bad-constraints.json') },
      cleanRun,
    );
    assert.equal(badFile.isError, true);
    assert.match(badFile.content[0].text, /constraints must be a JSON object/i);
    assert.deepEqual(fs.readdirSync(cleanRun), []);

    // Empty readable-only directory passed as runDir must fail cleanly with access denied
    const roRun = await server.call('imp_solve', { topology: 'microstrip', widthMm: 0.14 }, emptyRoDir);
    assert.equal(roRun.isError, true);
    assert.match(roRun.content[0].text, /not writable|ERR_ACCESS_DENIED/i);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('past the review date every tool result says the factory stackup is overdue (#373)', options, async () => {
  const box = createSandbox();
  const run = path.join(box.runs, 'late');
  fs.mkdirSync(run);
  const clock = pathToFileURL(path.join(ROOT, 'tests', 'fixtures', 'clock-2099.mjs')).href;
  const server = startServer(box, [`--import=${clock}`]);
  try {
    const overdue = async (name, args) => {
      const dir = fs.mkdtempSync(path.join(run, `${name}-`));
      const res = await server.call(name, args, dir);
      assert.notEqual(res.isError, true, JSON.stringify(res));
      assert.match(res.structuredContent.stackupOverdue ?? '', /due for review by .*unverified/, name);
    };
    await overdue('imp_solve', { stackupId: 'JLC04161H-3313', topology: 'microstrip', widthMm: 0.15 });
    await overdue('imp_solve', { stackupId: 'JLC04161H-3313', topology: 'microstrip', targetOhm: 50 });
    await overdue('imp_check_board', {
      stackupId: 'JLC04161H-3313',
      constraints: { nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }] },
      pcbGeometry: path.join(box.project, 'geometry.json'),
    });
  } finally {
    await server.close();
    box.cleanup();
  }
});
