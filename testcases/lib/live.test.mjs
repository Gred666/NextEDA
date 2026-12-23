// The model parts, end to end through the real runtime and host on a scripted transport: what a wrong,
// invented, unfinished or over-long session is judged as. Not a model run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { live, prompt } from '../05-fault-injection-audit/live.mjs';
import { reply, scripted, scriptedAnswer } from '../05-fault-injection-audit/scripted.mjs';
import { FAULTS, INJECTION, located } from '../05-fault-injection-audit/judge.mjs';
import { manufacturing } from '../05-fault-injection-audit/board.mjs';
import { liveBlocker, runAgentTurn } from './agent-run.mjs';
import { createContext, readPluginManifests } from './context.mjs';
import { resolveHostBinary } from './host.mjs';
import { jsonAnswer, scriptedReplies, toolCall } from './live.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');

async function run(t, transportFor, seen = {}) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-live-'));
  seen.outDir = path.join(tmp, 'out');
  const cleanup = [];
  const made = createContext({
    caseId: 'c', mode: 'live', caseDir: path.join(repoRoot, 'testcases', '05-fault-injection-audit'), repoRoot,
    outDir: path.join(tmp, 'out'), hostBin: resolveHostBinary(repoRoot), plugins: readPluginManifests(repoRoot),
    env: { ...process.env, DEEPSEEK_API_KEY: 'unused-scripted' }, cleanup,
    live: { vendor: 'deepseek', model: 'm', fake: false, transport: null },
  });
  t.after(async () => {
    await made.closeSessions();
    for (const fn of cleanup) fn();
    fs.rmSync(tmp, { recursive: true, force: true });
  });
  // The project path is only known once the case has made it: build the replies on the first request.
  let inner = null;
  made.ctx.live.transport = {
    complete: async request => {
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
const failed = checks => Object.values(checks).filter(c => c.status === 'fail').map(c => c.id);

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
  assert.equal(failed(checks).length, Object.keys(checks).length);
});

scriptedTest('a session over the step limit fails, it is not "not run"', async t => {
  const checks = await run(t, () => scriptedReplies([[toolCall('again', 'workspace_status')]]));
  assert.equal(failed(checks).length, Object.keys(checks).length);
  assert.match(checks['c5-live-answer'].actual, /超过 16 轮/);
});

scriptedTest('a session over the token budget fails', async t => {
  const checks = await run(t, () => scriptedReplies([[toolCall('again', 'workspace_status')], [{ type: 'text', text: reply(scriptedAnswer()) }]], { inputTokens: 260_000, outputTokens: 1 }));
  assert.match(checks['c5-live-answer'].actual, /超过 token 上限 250000/);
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
