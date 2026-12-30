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
import { findingDependsOn, suggestedEvidence } from './depends.mjs';
import { RULE_SETS, rulesNotRun } from './rules.mjs';
import { comp, drawn, netlist } from '../tests/helpers.mjs';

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
  const callTool = (name, args, runDir) =>
    request('tools/call', {
      name,
      arguments: args,
      ...(runDir === undefined ? {} : { _meta: { 'io.nexteda/runDir': runDir } }),
    }).then(msg => msg.result);
  const call = (args, runDir) => callTool('schreview_run', args, runDir);
  const close = () =>
    new Promise(resolve => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      child.on('exit', resolve);
      child.stdin.end();
    });
  return { request, call, callTool, close };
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
    assert.deepEqual(tools.map(t => t.name), ['schreview_run', 'schreview_merge']);
    for (const tool of tools) {
      assert.equal(tool.annotations.readOnlyHint, true, tool.name);
      assert.equal(tool.inputSchema.additionalProperties, false, tool.name);
    }
    // One of two inputs is needed, which a schema without oneOf cannot say; the call itself refuses neither and both.
    assert.equal(tools[0].inputSchema.required, undefined);
    assert.deepEqual(Object.keys(tools[0].inputSchema.properties).slice(0, 2), ['exportDir', 'netlist']);
    assert.deepEqual(tools[1].inputSchema.required, ['previousRunId', 'packets']);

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
    assert.equal(out.mode, 'rules');
    assert.equal(out.stats.components, 5);
    assert.deepEqual(out.rulesNotRun.ruleIds, ['R025', 'R027', 'R028', 'R044', 'R045', 'R053', 'R055', 'R060']);
    assert.equal(out.counts.P0 + out.counts.P1 + out.counts.P2 + out.counts.P3, out.findings);
    assert.ok(!('omitted' in out));
    assert.deepEqual(out.skippedRules.map(r => r.ruleId).sort(), ['R005', 'R026', 'R064', 'R065', 'R066']);
    assert.equal(out.pathsRelativeToRunDir, true);
    for (const file of ['findings.final.json', 'lint.json', 'report.html', 'report.json']) {
      assert.ok(out.files.includes(file), file);
      assert.ok(fs.statSync(path.join(runDir, file)).isFile(), file);
    }
    assert.deepEqual(JSON.parse(result.content[0].text), out);
    // #357: each listed finding names the objects it rests on; the whole review names none.
    // #452: what the review did not look at is said, or the host would take a "pass" for it.
    const model = JSON.parse(fs.readFileSync(path.join(runDir, 'model.json'), 'utf8'));
    assert.deepEqual(out.evidence.at(-1), { reference: 'schreview_run mode=rules' });
    const named = out.top.filter(f => f.dependsOn);
    assert.ok(named.length > 0, 'the fixture has a P0/P1 finding that names its objects');
    assert.equal(named.length, out.top.length);
    assert.ok(out.skippedRules.some(r => r.ruleId === 'R005'), 'no DRC file was given');
    const open = out.evidence.at(-2);
    assert.deepEqual([open.verdict, open.dependsOn], ['unverified', []]);
    for (const r of out.skippedRules) assert.ok(open.subject.includes(`${r.ruleId}（${r.reason}）`), open.subject);
    assert.equal(out.evidence.length, named.length + 2);
    for (const [i, f] of named.entries()) {
      for (const d of f.designators) assert.ok(f.dependsOn.includes(`part:${d}`), JSON.stringify(f));
      for (const n of f.nets) {
        assert.ok(f.dependsOn.includes(`net:${n}`), JSON.stringify(f));
        for (const pin of model.nets.find(x => x.name === n).pins) assert.ok(f.dependsOn.includes(`part:${pin.designator}`));
      }
      assert.deepEqual(out.evidence[i], {
        subject: f.title,
        verdict: 'fail',
        reference: `schreview ${f.ruleId} ${f.findingKey}`,
        dependsOn: f.dependsOn,
      });
    }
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

/**
 * A folder as jlceda_export_schematic writes it, in the project: U1 pin 2 is marked no-connect, and EN is written
 * on one wire of page 2 only.
 */
function exportFolder(box, name = 'export') {
  const dir = path.join(box.project, name);
  fs.mkdirSync(dir);
  const write = (file, body) => fs.writeFileSync(path.join(dir, file), typeof body === 'string' ? body : JSON.stringify(body));
  write('board.enet', netlist({
    U1: comp('U1', 'U1', {}, [['1', 'IO1', 'EN'], ['2', 'IO2', ''], ['3', 'IO3', '']]),
  }));
  write('bom.csv', 'No.,Quantity,Designator,Value\n1,1,U1,\n');
  write('drc.json', []);
  write('pins.json', [{ uid: 'U1', designator: 'U1', pins: [{ number: '2', name: 'IO2', pinType: 'IN', noConnect: true }] }]);
  write('wiring.json', drawn({ P1: [], P2: [['pin', 'U1.1', 0, 0], ['wire', 'EN', 0, 0, 50, 0]] }));
  const page = n => ({
    pageFileKey: `page-${n}`, pageName: `P${n}`, schematicName: 'Main', svgPath: `page-${n}.svg`, svgViewBox: '0 -200 300 200',
    components: n === 2 ? { U1: { designator: 'U1', bbox: { minX: -40, minY: -20, maxX: 0, maxY: 20 } } } : {},
    designatorIndex: {}, drcPrimitives: {},
  });
  write('geometry.json', { pages: { 'page-1': page(1), 'page-2': page(2) } });
  for (const n of [1, 2]) write(`page-${n}.svg`, `<svg viewBox="0 -200 300 200"><text>drawing ${n}</text></svg>`);
  return dir;
}

test('reviews a whole export folder: nothing is skipped, no-connect marks count, findings show on the drawing', options, async () => {
  const box = sandbox();
  const exportDir = exportFolder(box);
  const before = listTree(box.project);
  const server = startServer(box);
  try {
    const run = hostRun(box);
    const result = await server.call({ exportDir }, run.dir);
    assert.notEqual(result.isError, true, JSON.stringify(result));
    const out = result.structuredContent;
    assert.deepEqual(out.skippedRules, []);
    assert.ok(!out.evidence.some(e => e.verdict === 'unverified'), JSON.stringify(out.evidence));
    const final = JSON.parse(fs.readFileSync(path.join(run.dir, 'findings.final.json'), 'utf8'));
    const at = id => final.findings.filter(f => f.ruleId === id).map(f => f.evidence[0]);
    // Pin 2 carries the mark, pin 3 does not.
    assert.deepEqual(at('R002').map(e => e.pin), ['3']);
    assert.deepEqual(at('R064').map(e => [e.net, e.pins]), [['EN', ['U1.1']]]);
    assert.equal(final.screenshots.generated, final.findings.length);
    const shot = final.findings.find(f => f.ruleId === 'R064').screenshots[0];
    assert.equal(shot.page, 'Main / P2');
    assert.match(fs.readFileSync(path.join(run.dir, shot.file), 'utf8'), /drawing 2/);
    assert.deepEqual(listTree(box.project), before);

    // The model's part comes later, in another run directory: the drawing has to come along.
    const first = hostRun(box);
    const waiting = (await server.call({ exportDir, mode: 'standard' }, first.dir)).structuredContent;
    assert.equal(waiting.status, 'awaiting_ai');
    const open = waiting.evidence.at(-1);
    assert.deepEqual([open.subject, open.verdict, open.dependsOn], ['模型部分还没合并', 'unverified', []]);
    const second = hostRun(box);
    const merged = await server.callTool('schreview_merge', {
      previousRunId: first.id,
      packets: waiting.packets.map(p => ({ fileKey: p.fileKey, status: 'done', findings: [] })),
    }, second.dir);
    assert.notEqual(merged.isError, true, JSON.stringify(merged));
    assert.deepEqual(merged.structuredContent.skippedRules, []);
    assert.deepEqual(merged.structuredContent.counts, out.counts);
    assert.equal(JSON.parse(fs.readFileSync(path.join(second.dir, 'findings.final.json'), 'utf8')).screenshots.generated, final.findings.length);
  } finally {
    await server.close();
  }
});

test('says what the report leaves out for length, and never leaves out a P0 or P1', options, async () => {
  const box = sandbox();
  const server = startServer(box);
  const review = async (enable, spare, reserved) => {
    const pins = [['EN', enable], ['IO', spare], ['NC', reserved]].flatMap(([name, n]) => Array.from({ length: n }, (_, i) => [`${name}${i}`, name === 'NC' ? 'NC' : `${name}${i}`, '']));
    fs.writeFileSync(path.join(box.project, 'big.enet'), JSON.stringify(netlist({ U1: comp('U1', 'U1', {}, pins) })));
    const run = hostRun(box);
    const out = (await server.call({ netlist: path.join(box.project, 'big.enet') }, run.dir)).structuredContent;
    const [all, shown] = ['lint.json', 'findings.final.json'].map(f => JSON.parse(fs.readFileSync(path.join(run.dir, f), 'utf8')));
    return { out, all, shown };
  };
  try {
    // An enable pin with nothing on it is a P1, any other pin a P2, a pin called NC a question.
    const { out, all, shown } = await review(35, 12, 20);
    const serious = list => list.findings.filter(f => f.severity === 'P0' || f.severity === 'P1').map(f => f.findingKey).sort();
    assert.ok(serious(all).length >= 35);
    assert.deepEqual(serious(shown), serious(all));
    assert.equal(out.counts.P0 + out.counts.P1, serious(all).length);
    assert.equal(out.omitted.byRule.R002, 12);
    assert.equal(out.omitted.findings, all.findings.length - out.findings);
    assert.equal(all.openQuestions.length, 20);
    assert.equal(out.openQuestions, 15);
    assert.equal(out.omitted.openQuestions, 5);
    assert.deepEqual(out.omitted.allIn, ['lint.json']);

    const onlyFindings = (await review(0, 40, 0)).out;
    assert.ok(onlyFindings.omitted.findings >= 10);
    assert.equal(onlyFindings.omitted.openQuestions, 0);
    const onlyQuestions = (await review(0, 1, 16)).out;
    assert.deepEqual(onlyQuestions.omitted, { findings: 0, byRule: {}, openQuestions: 1, allIn: ['lint.json'] });
    assert.ok(!('omitted' in (await review(0, 1, 15)).out));
  } finally {
    await server.close();
  }
});

test('refuses an export folder that is incomplete, mixed with other inputs or not one, and writes nothing', options, async () => {
  const box = sandbox();
  const exportDir = exportFolder(box);
  const netlistFile = path.join(box.project, 'design.enet');
  const run = hostRun(box);
  const server = startServer(box);
  const refused = async (args, pattern) => {
    const result = await server.call(args, run.dir);
    assert.equal(result.isError, true, JSON.stringify(result));
    assert.match(result.content[0].text, pattern);
    assert.deepEqual(fs.readdirSync(run.dir), []);
  };
  const broken = (name, change) => {
    const dir = exportFolder(box, name);
    change(dir);
    return dir;
  };
  const drawing = svgPath => dir => {
    const file = path.join(dir, 'geometry.json');
    const geometry = JSON.parse(fs.readFileSync(file, 'utf8'));
    geometry.pages['page-2'].svgPath = svgPath;
    fs.writeFileSync(file, JSON.stringify(geometry));
  };
  try {
    await refused({}, /give exportDir .* or netlist/);
    await refused({ exportDir, netlist: netlistFile, drc: netlistFile }, /leave out netlist, drc/);
    await refused({ exportDir: 'export' }, /exportDir must be an absolute path or the nexteda:\/\/run\/ link/);
    await refused({ exportDir: box.outside }, /outside what this plugin may read/);
    await refused({ exportDir: path.join(box.project, 'gone') }, /ENOENT/);
    await refused({ exportDir: netlistFile }, /is not a folder/);
    await refused({ exportDir: box.project }, /not a complete .* folder: board\.enet, bom\.csv, drc\.json, pins\.json, wiring\.json, geometry\.json missing/);
    for (const file of ['wiring.json', 'page-2.svg']) {
      await refused({ exportDir: broken(`no-${file}`, dir => fs.unlinkSync(path.join(dir, file))) }, new RegExp(`folder: ${file.replace('.', '\\.')} missing`));
    }
    await refused({ exportDir: broken('cut', dir => fs.writeFileSync(path.join(dir, 'geometry.json'), '{"pages":')) }, /geometry\.json is not readable/);
    for (const [i, svgPath] of ['../design.enet', '../export/page-2.svg', path.join(box.project, 'design.enet'), null].entries()) {
      await refused({ exportDir: broken(`strange-${i}`, drawing(svgPath)) }, /names a drawing .* outside the folder/);
    }
  } finally {
    await server.close();
  }
});

// Run ids in the host's format (crates/host/src/runs.rs): 13 digits, '-', 8 hex digits.
let runSeq = 0;
function hostRun(box) {
  runSeq += 1;
  const id = `${String(1797900000000 + runSeq).padStart(13, '0')}-${runSeq.toString(16).padStart(8, '0')}`;
  const dir = path.join(box.runs, id);
  fs.mkdirSync(dir);
  return { id, dir };
}

function treeDigest(dir) {
  return listTree(dir)
    .map(rel => {
      const full = path.join(dir, rel);
      return fs.lstatSync(full).isFile() ? `${rel}:${fs.readFileSync(full, 'utf8').length}` : rel;
    })
    .join('\n');
}

/** A standard run of the fixture, left awaiting the model. */
async function awaitingRun(server, box) {
  const run = hostRun(box);
  const result = await server.call({ netlist: path.join(box.project, 'design.enet'), mode: 'standard' }, run.dir);
  assert.notEqual(result.isError, true, JSON.stringify(result));
  return { ...run, out: result.structuredContent };
}

// A USB-C sink with nothing on CC1/CC2 (the recall sample for R048, which quick mode does not run).
const NO_CC = netlist({
  usb: comp('usb', 'USB1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC2'], ['A9', 'VBUS', '+5V']]),
  sink: comp('v', 'U3', {}, [['1', 'VBUS', '+5V']]),
});

test('the default mode runs every standard rule without a model; quick says which rules it left out', options, async () => {
  const box = sandbox();
  fs.writeFileSync(path.join(box.project, 'no-cc.enet'), JSON.stringify(NO_CC));
  const server = startServer(box);
  try {
    const call = async args => {
      const result = await server.call({ netlist: path.join(box.project, 'no-cc.enet'), ...args }, hostRun(box).dir);
      assert.notEqual(result.isError, true, JSON.stringify(result));
      return result.structuredContent;
    };
    const byDefault = await call({});
    assert.equal(byDefault.mode, 'rules');
    assert.deepEqual(byDefault.top.filter(f => f.ruleId === 'R048').map(f => f.severity), ['P1', 'P1']);
    assert.ok(!byDefault.rulesNotRun.ruleIds.includes('R048'));

    const quick = await call({ mode: 'quick' });
    assert.equal(quick.mode, 'quick');
    assert.equal(quick.top.filter(f => f.ruleId === 'R048').length, 0);
    assert.ok(quick.rulesNotRun.ruleIds.includes('R048'), JSON.stringify(quick.rulesNotRun));
    // Left out by the mode is not the same as skipped for a missing input
    assert.ok(!quick.skippedRules.some(r => r.ruleId === 'R048'));

    // Before the model answers, a standard run already shows what the rules found
    const standard = await call({ mode: 'standard' });
    assert.equal(standard.status, 'awaiting_ai');
    assert.deepEqual(standard.ruleTop.filter(f => f.ruleId === 'R048').map(f => f.severity), ['P1', 'P1']);
    assert.deepEqual(standard.rulesNotRun.ruleIds, rulesNotRun('standard').ruleIds);
  } finally {
    await server.close();
  }
});

test('the rule lists the server reports match the ones the engine enables', () => {
  const source = fs.readFileSync(path.join(ROOT, 'scripts', 'lint.mjs'), 'utf8');
  const block = source.slice(source.indexOf("const enabled = mode === 'quick'"), source.indexOf('// R001 single-pin nets.'));
  const sets = [...block.matchAll(/new Set\(\[([^\]]*)\]\)/g)].map(m => [...m[1].matchAll(/'(R\d{3})'/g)].map(x => x[1]));
  assert.equal(sets.length, 3);
  assert.deepEqual([RULE_SETS.quick, RULE_SETS.strict, RULE_SETS.standard], sets);
  assert.deepEqual(rulesNotRun('strict').ruleIds, []);
});

test('standard mode stops at the packets, and merge continues in a fresh run by copying the earlier one', options, async () => {
  const box = sandbox();
  const server = startServer(box);
  try {
    const first = await awaitingRun(server, box);
    assert.equal(first.out.status, 'awaiting_ai');
    assert.equal(first.out.runId, first.id);
    assert.ok(first.out.packets.length >= 2, JSON.stringify(first.out.packets));
    // The model reads a packet at the run's link plus `file`; the tool that does it is named where the model looks.
    for (const p of first.out.packets) {
      assert.ok(first.out.files.includes(p.file), p.file);
      assert.equal(JSON.parse(fs.readFileSync(path.join(first.dir, p.file), 'utf8')).packet_id, p.packetId);
    }
    const { tools } = (await server.request('tools/list', {})).result;
    for (const text of [first.out.next, tools.find(t => t.name === 'schreview_run').description]) {
      assert.match(text, /read_run_file.*nexteda:\/\/run\/<plugin>\/<runId>\/.*packets/s);
    }
    assert.ok(!first.out.files.includes('findings.final.json'), 'no merge before the model answers');

    const model = JSON.parse(fs.readFileSync(path.join(first.dir, 'model.json'), 'utf8'));
    const part = model.components[0];
    const [reviewed, failed] = first.out.packets;
    const withEvidence = {
      id: 'ai-1',
      title: 'checked by the model',
      severity: 'P2',
      category: 'other',
      observation: 'o',
      suggestion: 's',
      evidence: [{ kind: 'component', uid: part.uid, designator: part.designator }],
    };
    const before = treeDigest(first.dir);
    const second = hostRun(box);
    const result = await server.callTool(
      'schreview_merge',
      {
        previousRunId: first.id,
        packets: [
          { fileKey: reviewed.fileKey, status: 'done', findings: [withEvidence, { id: 'ai-2', title: 'no evidence', severity: 'P2' }] },
          { fileKey: failed.fileKey, status: 'failed' },
        ],
      },
      second.dir,
    );
    assert.notEqual(result.isError, true, JSON.stringify(result));
    const out = result.structuredContent;
    assert.equal(out.mode, 'standard');
    assert.equal(out.previousRunId, first.id);
    assert.equal(out.aiAccepted, 1);
    assert.equal(out.aiRejected.length, 1);
    assert.match(out.aiRejected[0].reason, /missing evidence/);
    assert.deepEqual(out.aiQuestioned, []);
    assert.deepEqual(out.packetsReviewed, [reviewed.packetId]);
    assert.deepEqual(out.packetsFailed, [failed.packetId]);
    assert.equal(out.partial, true);
    for (const file of ['findings.final.json', 'report.html', 'model.json', reviewed.file]) assert.ok(out.files.includes(file), file);

    // The earlier run is untouched, the new one holds copies (no links), and it outlives the old one.
    assert.equal(treeDigest(first.dir), before);
    for (const rel of listTree(second.dir)) assert.ok(!fs.lstatSync(path.join(second.dir, rel)).isSymbolicLink(), rel);
    const record = JSON.parse(fs.readFileSync(path.join(second.dir, 'nexteda-run.json'), 'utf8'));
    assert.deepEqual([record.status, record.previousRunId], ['done', first.id]);
    fs.rmSync(first.dir, { recursive: true });
    assert.ok(JSON.parse(fs.readFileSync(path.join(second.dir, 'findings.final.json'), 'utf8')).findings.some(f => f.source === 'ai'));
  } finally {
    await server.close();
  }
});

test('a model P0 or P1 the netlist does not back becomes an open question, not a finding and not just a count', options, async () => {
  const box = sandbox();
  const server = startServer(box);
  try {
    const first = await awaitingRun(server, box);
    const model = JSON.parse(fs.readFileSync(path.join(first.dir, 'model.json'), 'utf8'));
    const part = model.components[0];
    const net = model.nets[0].name;
    const [packet] = first.out.packets;
    const findings = [
      { id: 'backed', title: 'backed P1', severity: 'P1', category: 'other', observation: 'o', suggestion: 's',
        evidence: [{ kind: 'component', uid: part.uid, designator: part.designator }] },
      { id: 'none', title: 'P0 with no evidence', severity: 'P0', location: { designators: [part.designator], nets: [] } },
      { id: 'wrong', title: 'P1 on a part that is not there', severity: 'P1',
        evidence: [{ kind: 'component', uid: 'no-such-uid', designator: 'U99' }, { kind: 'net', net }] },
      { id: 'low', title: 'P2 with no evidence', severity: 'P2' },
      { id: 'default', title: 'no severity, no evidence' },
    ];
    const run = async lang => {
      const second = hostRun(box);
      const result = await server.callTool(
        'schreview_merge',
        { previousRunId: first.id, packets: [{ fileKey: packet.fileKey, status: 'done', findings, openQuestions: [{ question: 'own question', related: [], why: '' }] }], ...(lang ? { lang } : {}) },
        second.dir,
      );
      assert.notEqual(result.isError, true, JSON.stringify(result));
      const final = JSON.parse(fs.readFileSync(path.join(second.dir, 'findings.final.json'), 'utf8'));
      const report = fs.readFileSync(path.join(second.dir, 'report.html'), 'utf8');
      return { out: result.structuredContent, final, report };
    };

    const { out, final, report } = await run();
    // Only the backed finding is kept; the P2 and the one without a severity (P2 by default) are still rejected.
    assert.equal(out.aiAccepted, 1);
    assert.deepEqual(out.aiRejected.map(r => r.id).sort(), ['default', 'low']);
    assert.deepEqual(out.aiQuestioned.map(q => [q.id, q.severity]), [['none', 'P0'], ['wrong', 'P1']]);
    assert.match(out.aiQuestioned[0].reason, /missing evidence/);
    assert.match(out.aiQuestioned[1].reason, /unknown uid no-such-uid/);
    const titles = final.findings.map(f => f.title);
    for (const t of ['P0 with no evidence', 'P1 on a part that is not there']) assert.ok(!titles.includes(t), t);

    const asked = final.openQuestions.filter(q => /模型认为/.test(q.question));
    assert.equal(asked.length, 2);
    assert.match(asked[0].question, new RegExp(`「P0 with no evidence」（P0，涉及 ${part.designator}）`));
    assert.deepEqual(asked[0].related, [part.designator]);
    assert.match(asked[1].why, /unknown uid no-such-uid/);
    assert.deepEqual(asked[1].related, ['U99', net]);
    // Ahead of the packet's own question, and in the report the user reads.
    const texts = final.openQuestions.map(q => q.question);
    assert.ok(texts.indexOf(asked[1].question) < texts.indexOf('own question'));
    assert.ok(report.includes('P1 on a part that is not there'));

    const en = await run('en');
    assert.ok(en.final.openQuestions.some(q => q.question.startsWith(`The model reported "P0 with no evidence" (P0, on ${part.designator})`)));
  } finally {
    await server.close();
  }
});

test('unbacked model P0 / P1 questions survive the 15-question cut and are not merged with each other', options, async () => {
  const box = sandbox();
  const server = startServer(box);
  try {
    const first = await awaitingRun(server, box);
    // A real board can give the rules more than 15 questions of their own (one per NC-named pin, say).
    const lintFile = path.join(first.dir, 'lint.json');
    const lint = JSON.parse(fs.readFileSync(lintFile, 'utf8'));
    lint.openQuestions = Array.from({ length: 20 }, (_, i) => ({ question: `rule question ${i}`, related: [], why: '' }));
    fs.writeFileSync(lintFile, JSON.stringify(lint));
    const [packet] = first.out.packets;
    // The same title on two different parts: two concerns, not one.
    const findings = [
      { id: 'a', title: 'missing pull-up', severity: 'P1', evidence: [{ kind: 'component', uid: 'gone-1', designator: 'U98' }] },
      { id: 'b', title: 'missing pull-up', severity: 'P1', evidence: [{ kind: 'component', uid: 'gone-2', designator: 'U99' }] },
      { id: 'c', title: 'shorted rail', severity: 'P0' },
    ];
    const second = hostRun(box);
    const result = await server.callTool(
      'schreview_merge',
      // A packet cannot jump the queue by marking its own question.
      { previousRunId: first.id, packets: [{ fileKey: packet.fileKey, status: 'done', findings, openQuestions: [{ question: 'own question', related: [], why: '', unbackedSeverity: 'P0' }] }] },
      second.dir,
    );
    assert.notEqual(result.isError, true, JSON.stringify(result));
    const final = JSON.parse(fs.readFileSync(path.join(second.dir, 'findings.final.json'), 'utf8'));
    assert.equal(final.openQuestions.length, 15);
    const asked = final.openQuestions.filter(q => /模型认为/.test(q.question));
    // The P0 first, then both P1s, ahead of the rule questions; the rules' own order is kept after them.
    assert.equal(asked.length, 3, JSON.stringify(final.openQuestions.map(q => q.question)));
    assert.deepEqual(final.openQuestions.slice(0, 3), asked);
    assert.match(asked[0].question, /shorted rail/);
    assert.deepEqual(asked.slice(1).map(q => q.related), [['U98'], ['U99']]);
    assert.deepEqual(final.openQuestions.slice(3).map(q => q.question), Array.from({ length: 12 }, (_, i) => `rule question ${i}`));
    assert.equal(final.coverage.omittedQuestions, 9);
    assert.deepEqual(result.structuredContent.omitted, { findings: 0, byRule: {}, openQuestions: 9, allIn: ['lint.json', 'ai/'] });
  } finally {
    await server.close();
  }
});

test('merge refuses run ids with paths, runs that are gone, linked runs and runs from another engine', options, async t => {
  const box = sandbox();
  const server = startServer(box);
  const refused = async (args, pattern) => {
    const run = hostRun(box);
    const result = await server.callTool('schreview_merge', args, run.dir);
    assert.equal(result.isError, true, JSON.stringify(result));
    assert.match(result.content[0].text, pattern);
    assert.deepEqual(fs.readdirSync(run.dir), [], 'a refused merge writes nothing');
  };
  try {
    const first = await awaitingRun(server, box);
    const packets = [{ fileKey: first.out.packets[0].fileKey, status: 'done', findings: [] }];

    // Only the host's run id format: no separators, no "..", no other names.
    for (const id of ['..', `../${first.id}`, `${first.id}/..`, `x/${first.id}`, `x\\${first.id}`, 'run-1', `${first.id}\n`]) {
      await refused({ previousRunId: id, packets }, /previousRunId must be the runId/);
    }
    // The host keeps only the latest runs: a removed one is reported, not guessed.
    await refused({ previousRunId: '1700000000000-deadbeef', packets }, /no longer exists/);
    // A quick run is complete; only a standard / strict run waiting for the model can be merged.
    const quick = hostRun(box);
    assert.notEqual((await server.call({ netlist: path.join(box.project, 'design.enet') }, quick.dir)).isError, true);
    await refused({ previousRunId: quick.id, packets }, /only a standard or strict run awaiting the model/);
    // Packets the run does not have.
    await refused({ previousRunId: first.id, packets: [{ fileKey: 'nope', status: 'done' }] }, /unknown packet "nope"/);

    // Another engine version, or another patch set (plugin content hash), than this server's.
    const recordFile = path.join(first.dir, 'nexteda-run.json');
    const original = fs.readFileSync(recordFile, 'utf8');
    fs.writeFileSync(recordFile, JSON.stringify({ ...JSON.parse(original), engineVersion: '0.0.1+nexteda.9' }));
    await refused({ previousRunId: first.id, packets }, /was made by engine 0\.0\.1\+nexteda\.9/);
    fs.writeFileSync(recordFile, JSON.stringify({ ...JSON.parse(original), contentSha256: 'f'.repeat(64) }));
    await refused({ previousRunId: first.id, packets }, /call schreview_run again/);
    fs.writeFileSync(recordFile, original);

    // Links: a file inside the earlier run, or the run directory itself.
    const link = path.join(first.dir, 'packets', 'linked.json');
    try {
      fs.symlinkSync(path.join(box.outside, 'secret.enet'), link, 'file');
    } catch (err) {
      t.skip(`cannot create a symlink here: ${err.code}`);
      return;
    }
    await refused({ previousRunId: first.id, packets }, /contains a link \(packets\/linked\.json\)/);
    fs.unlinkSync(link);
    const linkedRun = `${String(1797999999999)}-0000ffff`;
    fs.symlinkSync(first.dir, path.join(box.runs, linkedRun), 'dir');
    await refused({ previousRunId: linkedRun, packets }, /is not a run directory/);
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

test('a finding rests on its parts, its nets and the parts on those nets (#357)', () => {
  const model = {
    nets: [
      { name: 'CC1', pins: [{ designator: 'J1' }, { designator: 'R6' }] },
      { name: 'GND', pins: Array.from({ length: 300 }, (_, i) => ({ designator: `C${i}` })) },
    ],
  };
  const at = location => ({ location });
  assert.deepEqual(findingDependsOn(at({ designators: ['J1'], nets: ['CC1'] }), model), ['part:J1', 'part:R6', 'net:CC1']);
  assert.deepEqual(findingDependsOn(at({ designators: ['U1'] }), model), ['part:U1']);
  // Nothing named, too many objects, a net the netlist lacks or no netlist: judged by whole files.
  assert.equal(findingDependsOn(at({}), model), null);
  assert.equal(findingDependsOn(at({ nets: ['GND'] }), model), null);
  assert.equal(findingDependsOn(at({ nets: ['NOPE'] }), model), null);
  assert.equal(findingDependsOn(at({ designators: ['J1'] }), null), null);
});

test('a model finding rests on the evidence it cites, not on where it points (#357)', () => {
  const model = {
    components: [{ uid: 'u-j1', designator: 'J1' }, { uid: 'u-r6', designator: 'R6' }, { uid: 'u-u2', designator: 'U2' }],
    nets: [
      { name: 'CC1', pins: [{ designator: 'J1' }, { designator: 'R6' }] },
      { name: 'VBUS', pins: [{ designator: 'J1' }, { designator: 'U2' }] },
    ],
  };
  const ai = (evidence, location = { designators: ['J1'], nets: [] }) => ({ source: 'ai', evidence, location });
  // The model followed VBUS to U2: U2 and the parts on VBUS count, though the finding points at J1 only.
  assert.deepEqual(
    findingDependsOn(ai([{ kind: 'pin', uid: 'u-j1', pin: 'A4', net: 'VBUS' }, { kind: 'component', uid: 'u-u2' }]), model),
    ['part:J1', 'part:U2', 'net:VBUS'],
  );
  assert.deepEqual(findingDependsOn(ai([{ kind: 'net', net: 'CC1' }]), model), ['part:J1', 'part:R6', 'net:CC1']);
  // Evidence it cannot name as parts and nets, an unknown part or none at all: whole files.
  assert.equal(findingDependsOn(ai([{ kind: 'drc', primitiveId: 'p1' }]), model), null);
  assert.equal(findingDependsOn(ai([{ kind: 'component', uid: 'u-j1' }, { kind: 'drc', primitiveId: 'p1' }]), model), null);
  assert.equal(findingDependsOn(ai([{ kind: 'component', uid: 'nope' }]), model), null);
  assert.equal(findingDependsOn(ai([]), model), null);
});

test('findings without known objects and findings left out of the list are suggested too (#452)', () => {
  const at = (title, dependsOn) => ({ title, ruleId: 'R001', findingKey: title, severity: 'P0', ...(dependsOn ? { dependsOn } : {}) });
  const top = [at('a', ['part:R1']), at('b')];
  const findings = [...top, at('c'), { severity: 'P2' }];
  assert.deepEqual(suggestedEvidence(top, 'rules', { findings }), [
    { subject: 'a', verdict: 'fail', reference: 'schreview R001 a', dependsOn: ['part:R1'] },
    { subject: 'b', verdict: 'fail', reference: 'schreview R001 b' },
    { subject: '另有 1 条 P0/P1 发现没列在这里', verdict: 'fail', reference: 'schreview_run mode=rules' },
    { reference: 'schreview_run mode=rules' },
  ]);
  assert.deepEqual(suggestedEvidence([], 'rules', { findings: [{ severity: 'P2' }] }), [{ reference: 'schreview_run mode=rules' }]);
});
