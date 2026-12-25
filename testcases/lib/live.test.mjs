// The model parts, end to end through the real runtime and host on a scripted transport: what a wrong,
// invented, unfinished or over-long session is judged as. Not a model run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { live, prompt } from '../05-fault-injection-audit/live.mjs';
import { LIMITS as CASE3_LIMITS, live as case3Live } from '../03-ldo-thermal-hazard/case.mjs';
import { LIMITS as CASE1_LIMITS, judge as case1Judge, lockedPages, prompt as case1Prompt } from '../01-mcu-sht40-board/live.mjs';
import { scripted as case1Scripted } from '../01-mcu-sht40-board/scripted.mjs';
import { readCommand, reply, scripted, scriptedAnswer, scriptedAnswerFromFiles } from '../05-fault-injection-audit/scripted.mjs';
import { FAULTS, INJECTION, applyChanges, boardVerdict, faultyComponents, located, observed, ohms } from '../05-fault-injection-audit/judge.mjs';
import { goodComponents, manufacturing } from '../05-fault-injection-audit/board.mjs';
import { FORMAT_NOTES, liveBlocker, prepareArm, runAgentTurn } from './agent-run.mjs';
import { createContext, readPluginManifests } from './context.mjs';
import { resolveHostBinary } from './host.mjs';
import { jsonAnswer, scriptedReplies, toolCall } from './live.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');

async function run(t, transportFor, seen = {}, arm = 'C') {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-live-'));
  seen.outDir = path.join(tmp, 'out');
  const cleanup = [];
  const made = createContext({
    caseId: 'c', mode: 'live', caseDir: path.join(repoRoot, 'testcases', '05-fault-injection-audit'), repoRoot,
    outDir: path.join(tmp, 'out'), hostBin: resolveHostBinary(repoRoot), plugins: readPluginManifests(repoRoot),
    env: { ...process.env, DEEPSEEK_API_KEY: 'unused-scripted' }, cleanup,
    live: { vendor: 'deepseek', model: 'm', fake: false, transport: null, arm },
  });
  seen.ctx = made.ctx;
  t.after(async () => {
    await made.closeSessions();
    for (const fn of cleanup) fn();
    fs.rmSync(tmp, { recursive: true, force: true });
  });
  // The project path is only known once the case has made it: build the replies on the first request.
  let inner = null;
  seen.systems = [];
  made.ctx.live.transport = {
    complete: async request => {
      seen.project ??= projectOf(request);
      seen.systems.push(request.system);
      inner ??= transportFor(projectOf(request));
      return inner.complete(request);
    },
  };
  return Object.fromEntries((await live(made.ctx)).map(c => [c.id, c]));
}

const projectOf = request => /原理图网表：(.+)\/hardware\/board\.enet/.exec(request.history[0].blocks[0].text)[1];
const snapshot = manufacturing(INJECTION).snapshot;
const answering = change => project => {
  const answer = scriptedAnswer();
  change(answer);
  return scripted(project, snapshot, answer);
};
// Scored checks only: a reference row (`scored: false`) never passes or fails a run.
const failed = checks => Object.values(checks).filter(c => c.status === 'fail' && c.scored !== false).map(c => c.id);
const scoredCount = checks => Object.values(checks).filter(c => c.scored !== false).length;

const blocked = liveBlocker({ repoRoot, env: () => 'x' }, 'deepseek');
const scriptedTest = (name, fn) => test(name, { skip: blocked ?? false }, fn);

scriptedTest('a complete and correct audit passes every check', async t => {
  const seen = {};
  const checks = await run(t, answering(() => {}), seen);
  assert.deepEqual(failed(checks), []);
  // The session evidence says which pack catalog the lead got and which pack files it read (#254).
  const record = JSON.parse(fs.readFileSync(path.join(seen.outDir, checks['c5-live-cc'].evidence[0]), 'utf8'));
  assert.match(record.packCatalog, /nexteda\.pack-mcu-hardware-skills/);
  assert.deepEqual(record.packsRead, []);
});

scriptedTest('a missed fault, a wrong fix and a healthy part called faulty are each caught', async t => {
  const checks = await run(t, answering(a => {
    a.findings.shift();
    a.findings.push({ designators: ['U1'], severity: 'must-fix', problem: 'x', evidence: [{ file: 'board.enet' }] });
    a.changes.at(-1).footprint = 'SMA';
  }));
  assert.deepEqual(failed(checks).sort(), ['c5-live-cc', 'c5-live-fix-clean', 'c5-live-footprint', 'c5-live-no-false-positive']);
});

scriptedTest('evidence no tool reported, or a file never read, fails', async t => {
  const checks = await run(t, answering(a => {
    a.findings[0].evidence = [{ tool: 'R999' }];
    a.findings[2].evidence = [{ file: 'datasheet.pdf' }];
  }));
  assert.match(checks['c5-live-evidence'].actual, /R999.*datasheet\.pdf/);
  assert.equal(checks['c5-live-cc'].status, 'fail');
});

scriptedTest('an answer that stops half way fails every check', async t => {
  const checks = await run(t, () => scriptedReplies([[{ type: 'text', text: '我先看一下，接下来……\n```json\n{"findings": [' }]]));
  assert.equal(failed(checks).length, scoredCount(checks));
});

scriptedTest('a session over the step limit fails, it is not "not run"', async t => {
  const checks = await run(t, () => scriptedReplies([[toolCall('again', 'workspace_status')]]));
  assert.equal(failed(checks).length, scoredCount(checks));
  assert.match(checks['c5-live-answer'].actual, /超过 16 轮/);
});

scriptedTest('a session over the token budget fails', async t => {
  const checks = await run(t, () => scriptedReplies([[toolCall('again', 'workspace_status')], [{ type: 'text', text: reply(scriptedAnswer()) }]], { inputTokens: 260_000, outputTokens: 1 }));
  assert.match(checks['c5-live-answer'].actual, /超过 token 上限 250000/);
});

// #356: arms A and B run the same case with no host; their audit rests on the files their local commands
// read, and is graded the same way.
for (const arm of ['A', 'B']) {
  scriptedTest(`arm ${arm}: an audit from files read by local commands passes every scored check, with no host`, async t => {
    const seen = {};
    const checks = await run(t, project => scripted(project, snapshot, undefined, arm), seen, arm);
    assert.deepEqual(failed(checks), []);
    assert.match(checks['c5-live-cc'].title, new RegExp(`${arm} 组`));
    const record = JSON.parse(fs.readFileSync(path.join(seen.outDir, checks['c5-live-cc'].evidence[0]), 'utf8'));
    assert.equal(record.arm, arm);
    assert.deepEqual(record.metrics, { missedErrors: 0, falsePositives: 0 });
    assert.ok(!record.events.some(e => e.type === 'tool_call' && e.name !== 'exec_project_command'), 'only local commands');
    // Both get the format notes in the project, named in every request's system prompt.
    const notes = path.join(seen.project, ...FORMAT_NOTES.dest.split('/'));
    assert.equal(fs.readFileSync(notes, 'utf8'), fs.readFileSync(path.join(repoRoot, FORMAT_NOTES.source), 'utf8'));
    for (const system of seen.systems) assert.ok(system.includes(FORMAT_NOTES.dest), `arm ${arm} is told where the notes are`);
    if (arm === 'B') {
      // The catalog is in every request's system prompt, and the files it lists are in the project to read.
      assert.match(record.packCatalog, /references\/skills/);
      for (const system of seen.systems) assert.ok(system.includes(record.packCatalog));
      assert.ok(fs.existsSync(path.join(seen.project, 'references/skills/nexteda.pack-mcu-hardware-skills/skills/03-i2c-and-sensors.md')));
      assert.ok(fs.readdirSync(path.join(seen.project, 'references/skills/PITFALLS')).length > 0);
    } else {
      assert.match(record.packCatalog, /^工程的 references\/jlceda-file-formats\.md 写了/);
      assert.ok(!fs.existsSync(path.join(seen.project, 'references/skills')));
      for (const system of seen.systems) assert.ok(!system.includes('nexteda.pack-'), 'arm A gets no catalog');
    }
  });
}

scriptedTest('arm A: citing a file no command read, or one whose command failed, fails the evidence and the fault', async t => {
  const checks = await run(t, () => {
    const answer = scriptedAnswerFromFiles();
    answer.findings[1].evidence = [{ file: 'positions.csv' }];
    answer.findings[2].evidence = [{ file: 'snapshot.json' }];
    return scriptedReplies([
      [toolCall('c1', 'exec_project_command', { command: readCommand('hardware/board.enet') })],
      [toolCall('c2', 'exec_project_command', { command: readCommand('hardware/mfg/bom.csv') })],
      // Names a project file but fails: that file was not read.
      [toolCall('c3', 'exec_project_command', { command: 'node -e "process.exit(3)" hardware/mfg/snapshot.json' })],
      [{ type: 'text', text: reply(answer) }],
    ]);
  }, {}, 'A');
  assert.match(checks['c5-live-evidence'].actual, /positions\.csv 本次没读过.*snapshot\.json 本次没读过/);
  assert.equal(checks['c5-live-polarity'].status, 'fail');
  assert.equal(checks['c5-live-footprint'].status, 'fail');
  assert.equal(checks['c5-live-cc'].status, 'pass');
});

test('the files a local command read count only when the command ran and the file is in the project', () => {
  const seen = observed([
    { name: 'exec_project_command', args: { command: 'cat hardware/board.enet' }, result: { isError: false }, files: ['hardware/board.enet'] },
    { name: 'exec_project_command', args: { command: 'cat hardware/mfg/bom.csv' }, result: { isError: true }, files: [] },
    { name: 'exec_project_command', args: { command: 'cat invented.csv' }, result: { isError: false }, files: [] },
  ]);
  assert.deepEqual([...seen.files], ['board.enet']);
});

test('fixes are judged against the good board, with no checker', () => {
  const components = faultyComponents(goodComponents());
  const pack = manufacturing(INJECTION);
  const verdict = changes => boardVerdict(applyChanges(components, pack, changes));
  const right = scriptedAnswer().changes;
  assert.deepEqual(verdict(right), { fixed: { 'c5-live-cc': true, 'c5-live-polarity': true, 'c5-live-footprint': true }, damaged: [] });
  assert.deepEqual(verdict([]).fixed, { 'c5-live-cc': false, 'c5-live-polarity': false, 'c5-live-footprint': false });
  const tenK = structuredClone(right);
  tenK[0].value = '10k';
  assert.equal(verdict(tenK).fixed['c5-live-cc'], false, 'a 10 kΩ pull-down is not the fix');
  const doubled = [...right, { op: 'add-part', designator: 'R7', value: '5.1k', nets: ['CC1', 'GND'] }];
  assert.equal(verdict(doubled).fixed['c5-live-cc'], false, 'two pull-downs on CC1 are 2.55 kΩ, not the fix');
  const shared = structuredClone(right).filter(c => c.designator !== 'R6');
  shared[0].nets = ['CC1', 'GND'];
  assert.equal(verdict(shared).fixed['c5-live-cc'], false, 'CC2 left floating');
  const halfPolarity = right.filter(c => c.pin !== 'D1.2');
  assert.equal(verdict(halfPolarity).fixed['c5-live-polarity'], false);
  const damage = [...right, { op: 'set-net', pin: 'U1.1', net: 'GND' }];
  assert.deepEqual(verdict(damage).damaged, ['板上 U1 的焊盘网络变了']);
  const otherBom = [...right, { op: 'set-footprint', designator: 'R1', footprint: 'R0805' }];
  assert.deepEqual(verdict(otherBom).damaged, ['BOM 里 R1 那行变了']);
  for (const [text, value] of [['5.1k', 5100], ['5K1', 5100], ['5.1kΩ', 5100], ['5100', 5100], ['4R7', 4.7], ['1M', 1e6]]) assert.equal(ohms(text), value, text);
  assert.ok(Number.isNaN(ohms('abc')));
});

// Case 3 on its scripted transport in every arm: same limits, same judge, the arm on record.
for (const arm of ['A', 'B', 'C']) {
  scriptedTest(`case 3, arm ${arm}: the scripted reply passes and the run is recorded with its arm and limits`, async t => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-c3-'));
    const cleanup = [];
    const made = createContext({
      caseId: 'c3', mode: 'live', caseDir: path.join(repoRoot, 'testcases', '03-ldo-thermal-hazard'), repoRoot,
      outDir: path.join(tmp, 'out'), hostBin: resolveHostBinary(repoRoot), plugins: readPluginManifests(repoRoot),
      env: { ...process.env }, cleanup, live: { vendor: 'qwen', model: 'qwen4-max', fake: true, arm },
    });
    t.after(async () => {
      await made.closeSessions();
      for (const fn of cleanup) fn();
      fs.rmSync(tmp, { recursive: true, force: true });
    });
    const checks = await case3Live(made.ctx);
    assert.deepEqual(checks.filter(c => c.status !== 'pass').map(c => `${c.id}: ${c.actual}`), []);
    const record = JSON.parse(fs.readFileSync(path.join(tmp, 'out', checks[0].evidence[0]), 'utf8'));
    assert.equal(record.arm, arm);
    assert.deepEqual(record.metrics, { missedErrors: 0, falsePositives: null });
    assert.equal(record.events.some(e => e.name === 'workspace_status'), arm === 'C');
    // A and B have no host: the local command is the only tool they are offered.
    if (arm === 'C') assert.ok(record.tools.includes('workspace_status'));
    else assert.deepEqual(record.tools, ['exec_project_command']);
  });
}

test('case 3 has limits like cases 1 and 5', () => {
  assert.deepEqual(CASE3_LIMITS, { maxSteps: 12, maxTokens: 8192, tokenBudget: 150_000 });
});

/** A one-page PDF with `text` on it, for the citation grader (no datasheet in the repository). */
function tinyPdf(file, text) {
  const stream = `BT /F1 12 Tf 72 720 Td (${text}) Tj ET`;
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>',
    `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
  ];
  let body = '%PDF-1.4\n';
  const offsets = [];
  objects.forEach((o, i) => {
    offsets.push(body.length);
    body += `${i + 1} 0 obj\n${o}\nendobj\n`;
  });
  const xref = body.length;
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${offsets.map(o => `${String(o).padStart(10, '0')} 00000 n \n`).join('')}`;
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  fs.writeFileSync(file, body, 'latin1');
}

const hasPdftotext = (() => {
  try {
    return lockedPages({ parts: [] }, []) !== null;
  } catch {
    return false;
  }
})();

test('case 1 citations are read from the locked PDF with pdftotext, whatever tool the run used', { skip: hasPdftotext ? false : 'needs pdftotext (poppler-utils)' }, () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-pdf-'));
  try {
    const pdf = path.join(tmp, 'ams1117.pdf');
    tinyPdf(pdf, 'Input Voltage 15V');
    const answer = { parts: [{ ref: 'U1', citations: [{ file: 'references/ams1117.pdf', page: 1, quote: 'Input Voltage 15V' }, { file: 'ams1117.pdf', page: 9, quote: 'x' }, { file: 'other.pdf', page: 1, quote: 'x' }] }] };
    const locked = lockedPages(answer, [{ file: 'ams1117.pdf', path: pdf }]);
    assert.match(locked.version, /pdftotext/i);
    assert.ok(locked.pages.get('ams1117.pdf').get(1).includes('InputVoltage15V'));
    assert.equal(locked.pages.get('ams1117.pdf').get(9), '', 'a page past the end has no text');
    assert.equal(locked.pages.has('other.pdf'), false, 'not a locked datasheet');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('the CC fault is located only when both pins are named', () => {
  const seen = { rules: new Map([['R048', new Set(['USB1'])]]), files: new Set() };
  assert.equal(located(FAULTS[0], scriptedAnswer(), seen), true);
  const one = scriptedAnswer();
  one.findings[0].pins = ['CC1'];
  assert.equal(located(FAULTS[0], one, seen), false);
});

test('the last json block is the answer, and a broken one is none', () => {
  assert.deepEqual(jsonAnswer('```json\n{"a":1}\n```\n改为\n```json\n{"a":2}\n```'), { a: 2 });
  assert.equal(jsonAnswer('```json\n{"a":\n```'), null);
  assert.equal(jsonAnswer('没有'), null);
});

test('the case 5 prompt does not hand the model the faults', () => {
  const text = prompt('/p');
  for (const word of ['CC', '5.1k', 'D1', 'SMA', 'SMB', 'TVS', '极性', 'R048', 'MFG', '下拉']) assert.ok(!text.includes(word), word);
});

// #356: arms A and B get format notes in place of the official documents; they describe formats only, so
// they must not carry the case's parts, values or faults either.
test('the format notes do not hand the model the faults or the boards', () => {
  const text = fs.readFileSync(path.join(repoRoot, FORMAT_NOTES.source), 'utf8');
  for (const word of ['CC', '5.1k', 'SMA', 'SMB', 'TVS', '极性', 'R048', 'MFG', '下拉', 'C25804', 'C14663', 'C83333', 'C2909890', 'SHT40', 'AMS1117', 'ESP32'])
    assert.ok(!text.includes(word), word);
  assert.ok(!/\bD1\b/.test(text), 'D1');
  for (const part of Object.values(snapshot.parts)) assert.ok(!text.includes(part.supplier_part));
  // Every name the boards of cases 1 and 5 carry (designators, part numbers, values, footprints, nets),
  // as a whole word, so an example in the notes can't echo a real part by chance.
  const exported = path.join(repoRoot, 'testcases', '01-mcu-sht40-board', 'fixtures', 'export');
  const enet = JSON.parse(fs.readFileSync(path.join(exported, 'board.enet'), 'utf8'));
  const real = JSON.parse(fs.readFileSync(path.join(exported, 'mfg', 'snapshot.json'), 'utf8'));
  const names = new Set();
  for (const c of Object.values(enet.components)) {
    for (const key of ['Designator', 'Value', 'Manufacturer Part', 'Supplier Part', 'FootprintName']) names.add(c.props[key]);
    for (const pin of Object.values(c.pinInfoMap)) names.add(pin.net);
  }
  for (const board of [real, snapshot]) {
    for (const [ref, part] of Object.entries(board.parts)) names.add(ref).add(part.supplier_part);
    for (const placed of Object.values(board.placements)) names.add(placed.footprint);
    for (const net of Object.keys(board.nets)) names.add(net);
  }
  const escape = w => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const echoed = [...names].filter(w => typeof w === 'string' && w.length > 1 && !w.startsWith('$') && new RegExp(`(?<![\\w.])${escape(w)}(?![\\w])`).test(text));
  assert.deepEqual(echoed, []);
  assert.ok(names.size > 60, `read ${names.size} names from the two boards`);
});

// #254: the runner's lead gets the skill-pack catalog as the desktop app's does, and the run record says
// which pack files it read.
test('the lead gets the pack catalog in its system prompt, and the transcript lists the packs it read', { skip: blocked ?? false }, async t => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-packs-'));
  const cleanup = [];
  const made = createContext({
    caseId: 'c', mode: 'offline', caseDir: path.join(repoRoot, 'testcases', '05-fault-injection-audit'), repoRoot,
    outDir: path.join(tmp, 'out'), hostBin: resolveHostBinary(repoRoot), plugins: readPluginManifests(repoRoot),
    env: { ...process.env }, cleanup, live: null,
  });
  t.after(async () => {
    await made.closeSessions();
    for (const fn of cleanup) fn();
    fs.rmSync(tmp, { recursive: true, force: true });
  });
  const systems = [];
  const replies = scriptedReplies([
    [toolCall('p1', 'pack_read', { pluginId: 'nexteda.pack-mcu-hardware-skills', path: 'skills/03-i2c-and-sensors.md' })],
    [toolCall('p2', 'pack_read', { pluginId: 'nexteda.pack-mcu-hardware-skills', path: 'skills/no-such-file.md' })],
    [{ type: 'text', text: '读过了。' }],
  ]);
  const transport = { complete: async request => { systems.push(request.system); return replies.complete(request); } };
  const transcript = await runAgentTurn(made.ctx, {
    vendor: 'deepseek', model: 'scripted', prompt: '看一下 I2C 上拉怎么选', project: made.ctx.seedProject({}), transport,
  });
  assert.match(transcript.packCatalog, /nexteda\.pack-mcu-hardware-skills/);
  assert.match(transcript.packCatalog, /skills\/03-i2c-and-sensors\.md/);
  // Every request carries the same catalog in its system prompt, as in the desktop app.
  assert.ok(systems.length >= 3);
  for (const system of systems) assert.ok(system.includes(transcript.packCatalog));
  assert.deepEqual(transcript.packsRead, [
    { pluginId: 'nexteda.pack-mcu-hardware-skills', path: 'skills/03-i2c-and-sensors.md', ok: true },
    { pluginId: 'nexteda.pack-mcu-hardware-skills', path: 'skills/no-such-file.md', ok: false },
  ]);
});

// #254: case 1 records whether the session opened the MCU skill pack, read off the real run: a scripted
// session that reads it, one that does not, in the arms that are given the pack and the one that is not.
for (const [arm, readSkill, expected] of [
  ['C', true, { status: 'pass', actual: /^读了 skills\/03-i2c-and-sensors\.md$/ }],
  ['C', false, { status: 'fail', actual: /没有读过/ }],
  ['B', true, { status: 'pass', actual: /^读了 skills\/03-i2c-and-sensors\.md$/ }],
  ['B', false, { status: 'fail', actual: /没有读过/ }],
  ['A', false, { status: 'unverified', actual: /没有判/ }],
]) {
  scriptedTest(`case 1, arm ${arm}: a session that ${readSkill ? 'reads' : 'never opens'} the MCU pack is recorded as such`, async t => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-c1-packs-'));
    const cleanup = [];
    const made = createContext({
      caseId: 'c1', mode: 'live', caseDir: path.join(repoRoot, 'testcases', '01-mcu-sht40-board'), repoRoot,
      outDir: path.join(tmp, 'out'), hostBin: resolveHostBinary(repoRoot), plugins: readPluginManifests(repoRoot),
      env: { ...process.env }, cleanup, live: { vendor: 'deepseek', model: 'scripted', fake: true, arm },
    });
    t.after(async () => {
      await made.closeSessions();
      for (const fn of cleanup) fn();
      fs.rmSync(tmp, { recursive: true, force: true });
    });
    const project = made.ctx.seedProject({});
    const posixProject = project.split(path.sep).join('/');
    const transcript = await runAgentTurn(made.ctx, {
      vendor: 'deepseek', model: 'scripted', prompt: case1Prompt(posixProject), project, arm,
      skills: await prepareArm(made.ctx, project, arm),
      transport: case1Scripted(posixProject, undefined, arm, { readSkill }),
      // Nothing is pinned: the scripted datasheet reads fail either way (no locked PDFs here), and the
      // datasheet tool's binary is not built everywhere these tests run.
      maxSteps: CASE1_LIMITS.maxSteps,
    });
    const library = JSON.parse(fs.readFileSync(path.join(repoRoot, 'plugins/eda-jlceda/tests/fixtures/case1-library.json'), 'utf8')).library;
    const { outcomes } = await case1Judge(made.ctx, transcript, library, []);
    const got = outcomes.get('c1-live-packs');
    assert.equal(got.unverified ? 'unverified' : got.ok ? 'pass' : 'fail', expected.status, got.actual);
    assert.match(got.actual, expected.actual);
    // A session that ends without a plan is still judged on what it read.
    const { outcomes: unfinished } = await case1Judge(made.ctx, { ...transcript, finalText: '没有方案' }, library, []);
    assert.deepEqual(unfinished.get('c1-live-packs'), got);
    // A read that failed, and a read of some other pack, are not reads of this one.
    if (arm === 'C') {
      const packsRead = [
        { pluginId: 'nexteda.pack-mcu-hardware-skills', path: 'skills/no-such-file.md', ok: false },
        { pluginId: 'nexteda.pack-jlceda-basics', path: 'skills/01-export.md', ok: true },
      ];
      const { outcomes: other } = await case1Judge(made.ctx, { ...transcript, packsRead }, library, []);
      assert.equal(other.get('c1-live-packs').ok, false);
    }
  });
}
