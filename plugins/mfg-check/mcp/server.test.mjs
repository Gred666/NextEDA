// Cross-process MCP server tests under the exact Node --permission grants the host applies
// (crates/host/src/plugin_launch.rs).
import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { buildZipBuffer } from '../lib/zip.mjs';

const ROOT = fs.realpathSync.native(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'));
const [MAJOR, MINOR] = process.versions.node.split('.').map(Number);
const HAS_PERMISSION = MAJOR > 22 || (MAJOR === 22 && MINOR >= 13);
const NETWORK_DENIED = MAJOR >= 25;
const options = { skip: HAS_PERMISSION ? false : 'needs Node 22.13+ for --permission', timeout: 30_000 };

function createSandbox() {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-check-mcp-')));
  const box = {
    base,
    project: path.join(base, 'project'),
    runs: path.join(base, 'runs', 'nexteda_mfg_check'),
    outside: path.join(base, 'outside'),
  };
  for (const d of [box.project, box.runs, box.outside]) fs.mkdirSync(d, { recursive: true });

  const zipBuf = buildZipBuffer([
    ['Gerber_TopLayer.GTL', '%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.500000*%\nD10*\nX10000000Y10000000D03*\nM02*\n'],
    ['Gerber_BottomLayer.GBL', '%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.500000*%\nD10*\nX10000000Y10000000D03*\nM02*\n'],
    ['Gerber_TopSolderMaskLayer.GTS', '%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.500000*%\nD10*\nX10000000Y10000000D03*\nM02*\n'],
    ['Gerber_BottomSolderMaskLayer.GBS', '%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.500000*%\nD10*\nX10000000Y10000000D03*\nM02*\n'],
    ['Gerber_BoardOutlineLayer.GKO', '%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.000000*%\nD10*\nX0Y0D02*\nX20000000Y0D01*\nX20000000Y20000000D01*\nX0Y20000000D01*\nX0Y0D01*\nM02*\n'],
    ['Drill_PTH_Through_Via.DRL', 'M48\nMETRIC,TZ,000.000\nT01C0.300\n%\nT01\nX10000Y10000\nM30\n'],
  ]);
  fs.writeFileSync(path.join(box.project, 'gerber.zip'), zipBuf);
  fs.writeFileSync(path.join(box.outside, 'secret.zip'), zipBuf);
  fs.writeFileSync(
    path.join(box.project, 'bom.csv'),
    'Designator,Quantity,Supplier Part,Footprint\nR1,1,C25804,R0603\n',
    'utf8',
  );
  fs.writeFileSync(
    path.join(box.project, 'cpl.csv'),
    'Designator,Ref X,Ref Y,Layer,Rotation\nR1,10.00mm,10.00mm,T,0\n',
    'utf8',
  );
  fs.writeFileSync(
    path.join(box.project, 'snapshot.json'),
    JSON.stringify({
      coordUnit: 'mm',
      layerCount: 2,
      boardOutline: { widthMm: 20, heightMm: 20 },
      vias: [{ xMm: 10, yMm: 10, holeMm: 0.3 }],
      parts: { R1: { supplier_part: 'C25804', footprint: 'R0603' } },
      placements: { R1: { xMm: 10, yMm: 10, layer: 1, rotation: 0, footprint: 'R0603', pads: [{ padNumber: '1', xMm: 10, yMm: 10, net: 'N1' }] } },
    }),
    'utf8',
  );
  return { ...box, cleanup: () => fs.rmSync(base, { recursive: true, force: true }) };
}

const grants = box => [
  '--permission',
  `--allow-fs-read=${ROOT}`,
  `--allow-fs-read=${box.project}`,
  `--allow-fs-read=${box.runs}`,
  `--allow-fs-write=${box.runs}`,
];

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
        failAll(new Error(`non-JSON-RPC line on stdout: ${line}`));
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
  return { request, call, close, child };
}

test('speaks MCP and exposes five strict read-only tools', options, async () => {
  const box = createSandbox();
  const server = startServer(box);
  try {
    const init = await server.request('initialize', { protocolVersion: '2025-06-18', capabilities: {} });
    assert.equal(init.result.protocolVersion, '2025-06-18');
    assert.deepEqual(init.result.capabilities, { tools: { listChanged: false } });
    assert.deepEqual((await server.request('ping', {})).result, {});

    const { tools } = (await server.request('tools/list', {})).result;
    assert.deepEqual(tools.map(t => t.name), ['mfg_inspect_pack', 'mfg_cross_check', 'mfg_pad_copper', 'mfg_draw_board', 'mfg_dfm_check']);
    for (const tool of tools) {
      assert.equal(tool.annotations.readOnlyHint, true);
      assert.equal(tool.inputSchema.additionalProperties, false);
    }
    assert.equal((await server.request('tools/call', { name: 'unknown_tool', arguments: {} })).error.code, -32602);
    assert.equal((await server.request('resources/list', {})).error.code, -32601);

    // Non-object JSON-RPC frame (null) must return -32600 without crashing the server
    const rawResp = await new Promise((resolve, reject) => {
      const child = server.child;
      let buf = '';
      const onData = chunk => {
        buf += chunk;
        const nl = buf.indexOf('\n');
        if (nl >= 0) {
          child.stdout.off('data', onData);
          resolve(JSON.parse(buf.slice(0, nl)));
        }
      };
      child.stdout.on('data', onData);
      child.once('exit', code => reject(new Error(`server crashed on null frame (${code})`)));
      child.stdin.write('null\n');
    });
    assert.equal(rawResp.error.code, -32600);
    assert.deepEqual((await server.request('ping', {})).result, {});
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('the tools write only into runDir and leave project untouched', options, async () => {
  const box = createSandbox();
  const run1 = path.join(box.runs, 'run-1');
  const run2 = path.join(box.runs, 'run-2');
  fs.mkdirSync(run1);
  fs.mkdirSync(run2);
  const projectBefore = fs.readdirSync(box.project).sort();
  const server = startServer(box);
  try {
    const ins = await server.call(
      'mfg_inspect_pack',
      { gerberZip: path.join(box.project, 'gerber.zip'), bomCsv: path.join(box.project, 'bom.csv') },
      run1,
    );
    assert.notEqual(ins.isError, true, JSON.stringify(ins));
    assert.equal(ins.structuredContent.copperLayerCount, 2);
    assert.equal(ins.structuredContent.outlineClosed, true);
    assert.equal(ins.structuredContent.pathsRelativeToRunDir, true);
    assert.ok(fs.statSync(path.join(run1, 'inspect.json')).isFile());

    const chk = await server.call(
      'mfg_cross_check',
      {
        gerberZip: path.join(box.project, 'gerber.zip'),
        boardSnapshot: path.join(box.project, 'snapshot.json'),
        bomCsv: path.join(box.project, 'bom.csv'),
        cplCsv: path.join(box.project, 'cpl.csv'),
      },
      run2,
    );
    assert.notEqual(chk.isError, true, JSON.stringify(chk));
    assert.equal(chk.structuredContent.status, 'pass');
    assert.equal(chk.structuredContent.pathsRelativeToRunDir, true);
    // A clean cross-check is suggested as evidence with no dependsOn: judged by whole files (#357).
    // A clean cross-check is suggested with no dependsOn (whole files), naming the exports it read
    // by path and hash so that binding them makes a new export expire it (#357).
    const read = ['gerber.zip', 'bom.csv', 'cpl.csv'].map(n => path.join(box.project, n));
    const hash = file => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex').slice(0, 12);
    assert.deepEqual(chk.structuredContent.evidence, [
      {
        reference: `mfg_cross_check (${read.map(f => `${path.basename(f)}:${hash(f)}`).join(', ')})`,
        files: read,
      },
    ]);
    for (const f of ['diff.json', 'report.md', 'report.html']) {
      assert.ok(chk.structuredContent.files.includes(f));
      assert.ok(fs.statSync(path.join(run2, f)).isFile());
    }
    const run3 = path.join(box.runs, 'run-3');
    fs.mkdirSync(run3);
    const around = await server.call('mfg_pad_copper', { gerberZip: path.join(box.project, 'gerber.zip'), boardSnapshot: path.join(box.project, 'snapshot.json'), pad: 'R1.1' }, run3);
    assert.notEqual(around.isError, true, JSON.stringify(around));
    assert.deepEqual([around.structuredContent.net, around.structuredContent.withinMm, around.structuredContent.joinedMm2], ['N1', 15, 0.2]);
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(run3, 'pad-copper.json'), 'utf8')).otherLayers, around.structuredContent.otherLayers);
    for (const [args, message] of [[{ pad: 'R9.1' }, /no pad R9\.1/], [{ pad: '' }, /pad must be/], [{ pad: 'R1.1', withinMm: 0 }, /withinMm/]]) {
      const run = path.join(box.runs, `run-${message.source.length}`);
      fs.mkdirSync(run, { recursive: true });
      const bad = await server.call('mfg_pad_copper', { gerberZip: path.join(box.project, 'gerber.zip'), boardSnapshot: path.join(box.project, 'snapshot.json'), ...args }, run);
      assert.equal(bad.isError, true);
      assert.match(bad.content[0].text, message);
    }
    const drawnIn = path.join(box.runs, 'run-drawn');
    fs.mkdirSync(drawnIn);
    const pack = { gerberZip: path.join(box.project, 'gerber.zip') };
    const drawn = await server.call('mfg_draw_board', { ...pack, boardSnapshot: path.join(box.project, 'snapshot.json'), maskColor: 'blue' }, drawnIn);
    assert.notEqual(drawn.isError, true, JSON.stringify(drawn));
    assert.deepEqual(drawn.structuredContent, {
      views: { pcb: 'pcb.svg', top: 'board-top.svg', bottom: 'board-bottom.svg' },
      sizeMm: { width: 20, height: 20 },
      copperLayers: 2,
      partCount: 1,
      partsFrom: 'snapshot',
      maskColor: 'blue',
      maskColorFrom: 'argument',
      finish: 'gold',
      finishFrom: 'default',
      warnings: [],
      files: ['pcb.svg', 'board-top.svg', 'board-bottom.svg', 'board.json'],
      pathsRelativeToRunDir: true,
    });
    assert.deepEqual(drawn._meta, {
      'io.nexteda/board': { pcb: 'pcb.svg', top: 'board-top.svg', bottom: 'board-bottom.svg', maskColorChosen: true },
    });
    const drawnDefaultIn = path.join(box.runs, 'run-drawn-default');
    fs.mkdirSync(drawnDefaultIn);
    const drawnDefault = await server.call('mfg_draw_board', pack, drawnDefaultIn);
    assert.notEqual(drawnDefault.isError, true, JSON.stringify(drawnDefault));
    assert.deepEqual(drawnDefault._meta, {
      'io.nexteda/board': { pcb: 'pcb.svg', top: 'board-top.svg', bottom: 'board-bottom.svg', maskColorChosen: false },
    });
    assert.deepEqual(fs.readdirSync(drawnIn).sort(), [...drawn.structuredContent.files].sort());
    const board = JSON.parse(fs.readFileSync(path.join(drawnIn, 'board.json'), 'utf8'));
    assert.deepEqual(board.sources, [{ file: 'gerber.zip', sha256: crypto.createHash('sha256').update(fs.readFileSync(pack.gerberZip)).digest('hex') }]);
    const other = path.join(box.runs, 'run-refused');
    fs.mkdirSync(other);
    for (const [args, message] of [
      [{ ...pack, maskColor: 'pink' }, /maskColor must be one of green, /],
      [{ ...pack, finish: 'toString' }, /finish must be one of gold, silver/],
      [{ ...pack, boardSnapshot: { boardOutline: { widthMm: 5, heightMm: 5 } } }, /^the board snapshot and the Gerber files are of different versions/],
      [{}, /either gerberZip or gerberDir is required/],
    ]) {
      const bad = await server.call('mfg_draw_board', args, other);
      assert.equal(bad.isError, true);
      assert.match(bad.content[0].text, message);
    }
    assert.deepEqual(fs.readdirSync(other), []);
    assert.deepEqual(fs.readdirSync(box.project).sort(), projectBefore);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('refuses missing/relative/non-empty/symlink runDirs, outside reads, and unknown arguments', options, async () => {
  const box = createSandbox();
  const zip = path.join(box.project, 'gerber.zip');
  const used = path.join(box.runs, 'used');
  fs.mkdirSync(used);
  fs.writeFileSync(path.join(used, 'old.txt'), 'x');
  const clean = path.join(box.runs, 'clean');
  fs.mkdirSync(clean);

  // Attempt directory junction/symlink for runDir test (works without admin on Windows using 'junction')
  const symTarget = path.join(box.runs, 'sym-target');
  fs.mkdirSync(symTarget);
  const symRun = path.join(box.runs, 'sym-run');
  let hasSymlink = false;
  try {
    fs.symlinkSync(symTarget, symRun, process.platform === 'win32' ? 'junction' : 'dir');
    hasSymlink = true;
  } catch {
    hasSymlink = false;
  }

  const server = startServer(box);
  const refused = async (name, args, runDir, pat) => {
    const res = await server.call(name, args, runDir);
    assert.equal(res.isError, true, JSON.stringify(res));
    assert.match(res.content[0].text, pat);
  };
  try {
    await refused('mfg_inspect_pack', { gerberZip: zip }, undefined, /no run directory/);
    await refused('mfg_inspect_pack', { gerberZip: zip }, 'runs/rel', /not an absolute path/);
    await refused('mfg_inspect_pack', { gerberZip: zip }, used, /not empty/);
    if (hasSymlink) {
      await refused('mfg_inspect_pack', { gerberZip: zip }, symRun, /not a regular directory/);
    }
    await refused('mfg_inspect_pack', { gerberZip: path.join(box.outside, 'secret.zip') }, clean, /outside what this plugin may read/);
    await refused('mfg_inspect_pack', { gerberZip: zip, outDir: clean }, clean, /unknown arguments: outDir/);

    // Non-object JSON snapshot file must be rejected cleanly
    const arraySnap = path.join(box.project, 'array-snap.json');
    fs.writeFileSync(arraySnap, '[1,2,3]', 'utf8');
    await refused('mfg_cross_check', { gerberZip: zip, boardSnapshot: arraySnap }, clean, /JSON object/i);
    assert.deepEqual(fs.readdirSync(clean), []);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('host --permission grants block project/plugin writes, outside reads, child spawn, and Node 25+ network', options, t => {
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
        readProject: await attempt(() => fs.readFileSync(path.join(project, 'gerber.zip'))),
        writeRun: await attempt(() => fs.writeFileSync(path.join(runs, 'ok.txt'), 'ok')),
        writeProject: await attempt(() => fs.writeFileSync(path.join(project, 'x.txt'), 'x')),
        writePlugin: await attempt(() => fs.writeFileSync(path.join(plugin, 'x.txt'), 'x')),
        readOutside: await attempt(() => fs.readFileSync(path.join(outside, 'secret.zip'))),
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

test('a run that finds or leaves out more than it lists says so in evidence (#452)', options, async () => {
  const box = createSandbox();
  const run = path.join(box.runs, 'run');
  fs.mkdirSync(run);
  const server = startServer(box);
  try {
    const size = { widthMm: 0.5, heightMm: 0.5, rotation: 0 };
    const pins = Array.from({ length: 22 }, (_, i) => String(i + 1));
    const out = await server.call('mfg_cross_check', {
      gerberZip: path.join(box.project, 'gerber.zip'),
      boardSnapshot: {
        coordUnit: 'mm',
        parts: { U1: { pins: pins.map(n => ({ pinNumber: n, pinName: 'VDD' })) } },
        placements: {
          U1: { pads: pins.map((n, i) => ({ padNumber: n, xMm: 10 + i, yMm: 10, net: '3V3', ...size })) },
          C1: { pads: [{ padNumber: '1', xMm: 10, yMm: 60, net: '3V3', ...size }, { padNumber: '2', xMm: 11, yMm: 60, net: 'GND', ...size }] },
        },
      },
      decouplingLimits: pins.map(n => ({ pin: `U1.${n}`, maxMm: 3, source: 'layout guide p. 7' })),
    }, run);
    assert.notEqual(out.isError, true, JSON.stringify(out));
    const { counts, topFindings, evidence, skippedChecks } = out.structuredContent;
    const severe = counts.P0 + counts.P1;
    assert.ok(severe >= 22 && topFindings.length === 20, JSON.stringify(counts));
    assert.equal(evidence.filter(e => e.verdict === 'fail').length, 21);
    assert.match(evidence[20].subject, new RegExp(`另有 ${severe - 20} 条`));
    assert.ok(skippedChecks.length > 0);
    const left = evidence.find(e => e.verdict === 'unverified');
    assert.ok(left.subject.includes(skippedChecks[0].checkId));
    assert.deepEqual(left.dependsOn, []);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('decouplingLimits reach the rule, and one without a source is refused before anything is written', options, async () => {
  const box = createSandbox();
  const [bad, good, unsourced] = ['bad', 'good', 'unsourced'].map(name => path.join(box.runs, name));
  for (const dir of [bad, good, unsourced]) fs.mkdirSync(dir);
  const server = startServer(box);
  try {
    const size = { widthMm: 0.5, heightMm: 0.5, rotation: 0 };
    const args = limits => ({
      gerberZip: path.join(box.project, 'gerber.zip'),
      boardSnapshot: {
        coordUnit: 'mm',
        parts: { U1: { pins: [{ pinNumber: '1', pinName: 'VDD' }] } },
        placements: {
          U1: { pads: [{ padNumber: '1', xMm: 10, yMm: 10, net: '3V3', ...size }] },
          C1: { pads: [{ padNumber: '1', xMm: 14, yMm: 10, net: '3V3', ...size }, { padNumber: '2', xMm: 15, yMm: 10, net: 'GND', ...size }] },
        },
      },
      decouplingLimits: limits,
    });
    const refused = await server.call('mfg_cross_check', args([{ pin: 'U1.1', maxMm: 3 }]), bad);
    assert.equal(refused.isError, true);
    assert.match(refused.content[0].text, /^decouplingLimits\[0\]: source must say/);
    assert.deepEqual(fs.readdirSync(bad), []);
    const out = await server.call('mfg_cross_check', args([{ pin: 'U1.1', maxMm: 3, source: 'layout guide p. 7' }]), good);
    assert.notEqual(out.isError, true, JSON.stringify(out));
    const { decoupling, topFindings } = out.structuredContent;
    assert.deepEqual([decoupling.pinsMeasured, decoupling.pinsOver, decoupling.omitted, decoupling.pins[0].distanceMm, decoupling.pins[0].centreMm], [1, 1, 0, 3.5, 4]);
    assert.ok(topFindings.some(f => f.ruleId === 'MFG-029' && f.severity === 'P1' && f.observation.includes('layout guide p. 7')));
    // With no sourced limit the same pin, 9 mm away, is only warned about.
    const far = args(undefined);
    far.boardSnapshot.placements.C1.pads[0].xMm = 19;
    const warned = await server.call('mfg_cross_check', far, unsourced);
    const [warning] = JSON.parse(fs.readFileSync(path.join(unsourced, 'diff.json'), 'utf8')).findings.filter(f => f.ruleId === 'MFG-029');
    assert.deepEqual([warning.severity, warning.evidenceSource], ['P2', 'unverified']);
  } finally {
    await server.close();
    box.cleanup();
  }
});

test('mfg_dfm_check runs under --permission, writes dfm.json/dfm-report.md, honors limitsPath, and blocks outside limitsPath', options, async () => {
  const box = createSandbox();
  const run1 = path.join(box.runs, 'dfm-1');
  const run2 = path.join(box.runs, 'dfm-2');
  const run3 = path.join(box.runs, 'dfm-3');
  for (const d of [run1, run2, run3]) fs.mkdirSync(d);

  // Copy bundled limits into project and outside, upgrading version in project override
  const bundled = JSON.parse(fs.readFileSync(path.join(ROOT, 'lib', 'jlcpcb-dfm-limits.json'), 'utf8'));
  const customLimits = structuredClone(bundled);
  customLimits.packVersion = '0.9.9-test';
  const customPath = path.join(box.project, 'custom-limits.json');
  const outsideLimits = path.join(box.outside, 'secret-limits.json');
  fs.writeFileSync(customPath, `${JSON.stringify(customLimits, null, 2)}\n`, 'utf8');
  fs.writeFileSync(outsideLimits, `${JSON.stringify(customLimits, null, 2)}\n`, 'utf8');

  const server = startServer(box);
  try {
    const zip = path.join(box.project, 'gerber.zip');
    const res1 = await server.call('mfg_dfm_check', { gerberZip: zip }, run1);
    assert.notEqual(res1.isError, true, JSON.stringify(res1));
    assert.equal(res1.structuredContent.packId, 'nexteda.pack-stackup-jlcpcb');
    assert.equal(res1.structuredContent.packVersion, bundled.packVersion);
    assert.equal(res1.structuredContent.limitsSource, 'bundled');
    assert.equal(res1.structuredContent.pathsRelativeToRunDir, true);
    assert.deepEqual(res1.structuredContent.files, ['dfm.json', 'dfm-report.md']);
    assert.ok(res1.structuredContent.disclaimer.includes('本地预检，不能代替板厂审单'));
    assert.ok(fs.statSync(path.join(run1, 'dfm.json')).isFile());
    assert.ok(fs.statSync(path.join(run1, 'dfm-report.md')).isFile());

    // Custom limitsPath inside project changes packVersion, limitsSha256, and is bound in evidence.files
    const res2 = await server.call('mfg_dfm_check', { gerberZip: zip, limitsPath: customPath }, run2);
    assert.notEqual(res2.isError, true, JSON.stringify(res2));
    assert.equal(res2.structuredContent.packVersion, '0.9.9-test');
    assert.equal(res2.structuredContent.limitsSource, 'file');
    assert.notEqual(res2.structuredContent.limitsSha256, res1.structuredContent.limitsSha256);
    assert.ok(res2.structuredContent.evidence.at(-1).files.includes(customPath));

    // Outside limitsPath must be refused by --permission without writing to runDir
    const res3 = await server.call('mfg_dfm_check', { gerberZip: zip, limitsPath: outsideLimits }, run3);
    assert.equal(res3.isError, true);
    assert.match(res3.content[0].text, /outside what this plugin may read/);
    assert.deepEqual(fs.readdirSync(run3), []);
  } finally {
    await server.close();
    box.cleanup();
  }
});
