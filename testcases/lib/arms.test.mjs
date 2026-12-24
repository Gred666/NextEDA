// The three-arm comparison runner (#356): options, the fixed criteria, the rule for calling a difference,
// and a scripted walk through the arms. The walk is a scripted transport, not a model run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { ARM_NOTES, CRITERIA, UsageError, compareArms, loadCriteria, main, parseArgs, readRecords, summarize, textSha256 } from '../arms.mjs';
import { liveBlocker } from './agent-run.mjs';

const repoRoot = fileURLToPath(new URL('../../', import.meta.url)).replace(/[\\/]$/, '');
const criteria = JSON.parse(fs.readFileSync(CRITERIA, 'utf8'));
const rule = criteria.difference;

test('options: arms, cases, runs, model and a record directory are required; a model run needs prices', () => {
  const ok = ['--arms', 'A,B,C', '--cases', '3,5', '--runs', '3', '--vendor', 'qwen', '--model', 'm', '--fake-transport', '--record', 'x'];
  assert.deepEqual(parseArgs(ok).arms, ['A', 'B', 'C']);
  const without = flag => ok.filter((v, i) => v !== flag && ok[i - 1] !== flag);
  for (const flag of ['--arms', '--cases', '--model', '--record']) assert.throws(() => parseArgs(without(flag)), UsageError, flag);
  assert.throws(() => parseArgs([...without('--arms'), '--arms', 'A,D']), /--arms takes/);
  assert.throws(() => parseArgs([...without('--arms'), '--arms', 'A,A']), /twice/);
  assert.throws(() => parseArgs([...without('--runs'), '--runs', '0']), /positive/);
  assert.throws(() => parseArgs(ok.filter(v => v !== '--fake-transport')), /--price-in/);
  assert.throws(() => parseArgs([...ok, '--price-in', '1']), /go together/);
  assert.equal(parseArgs(['--summarize', 'dir']).summarize, path.resolve('dir'));
});

test('the criteria match the cases: limits, scored and reference checks, and every pinned file as it is now', async () => {
  // If this fails after changing a judge, prompt or reference answer, fix the criteria again in a commit of
  // its own: earlier records no longer compare with later ones.
  const { sha256 } = loadCriteria(CRITERIA, repoRoot);
  assert.match(sha256, /^[0-9a-f]{64}$/);
  for (const [dir, spec] of Object.entries(criteria.cases)) {
    const mod = await import(pathToFileURL(path.join(repoRoot, 'testcases', dir, spec.limitsFrom)).href);
    assert.deepEqual(mod.LIMITS, spec.limits, dir);
    if (mod.CHECKS) {
      assert.deepEqual(mod.CHECKS.filter(c => c[3]?.scored !== false).map(c => c[0]), spec.scored, dir);
      assert.deepEqual(mod.CHECKS.filter(c => c[3]?.scored === false).map(c => c[0]), spec.reference, dir);
    }
  }
  for (const rel of Object.keys(criteria.pinnedFiles)) assert.ok(fs.existsSync(path.join(repoRoot, ...rel.split('/'))), rel);
});

test('a run refuses to start once a pinned file changed, and names it', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-criteria-'));
  try {
    fs.mkdirSync(path.join(tmp, 'testcases'));
    fs.writeFileSync(path.join(tmp, 'testcases', 'judge.mjs'), 'export const a = 1;\r\n');
    const file = path.join(tmp, 'criteria.json');
    fs.writeFileSync(file, JSON.stringify({ pinnedFiles: { 'testcases/judge.mjs': textSha256(path.join(tmp, 'testcases', 'judge.mjs')) } }));
    assert.doesNotThrow(() => loadCriteria(file, tmp));
    // Line ends alone do not count (a Windows checkout).
    fs.writeFileSync(path.join(tmp, 'testcases', 'judge.mjs'), 'export const a = 1;\n');
    assert.doesNotThrow(() => loadCriteria(file, tmp));
    fs.writeFileSync(path.join(tmp, 'testcases', 'judge.mjs'), 'export const a = 2;\n');
    assert.throws(() => loadCriteria(file, tmp), /grading changed.*testcases\/judge\.mjs/);
    fs.rmSync(path.join(tmp, 'testcases', 'judge.mjs'));
    assert.throws(() => loadCriteria(file, tmp), /testcases\/judge\.mjs/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('a difference needs one arm passing every run and the other at most one; a gap of one is too few runs', () => {
  const t = (passed, runs) => ({ passed, runs });
  assert.equal(compareArms(t(3, 3), t(1, 3), rule), '有差别');
  assert.equal(compareArms(t(0, 3), t(3, 3), rule), '有差别');
  assert.match(compareArms(t(3, 3), t(2, 3), rule), /^样本太少.*加跑到 5 次/);
  assert.equal(compareArms(t(2, 3), t(0, 3), rule), '有差距但不够明确，不能下结论');
  assert.equal(compareArms(t(2, 3), t(2, 3), rule), '没有差别');
  assert.match(compareArms(t(2, 2), t(0, 2), rule), /^次数不够/);
  assert.match(compareArms(t(0, 0), t(3, 3), rule), /没运行/);
  assert.equal(compareArms(t(5, 5), t(1, 5), rule), '有差别');
});

test('records of different criteria, models or commits are never summarized together', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-records-'));
  try {
    const record = (name, extra) => fs.writeFileSync(path.join(tmp, `${name}.json`), JSON.stringify({ comparison: '#356', criteriaSha256: 'a', vendor: 'qwen', model: 'm', transport: 'scripted', work: { commit: 'c' }, ...extra }));
    record('one', {});
    record('two', {});
    assert.equal(readRecords(tmp).length, 2);
    for (const [key, extra] of [['criteriaSha256', { criteriaSha256: 'b' }], ['model', { model: 'n' }], ['transport', { transport: 'official-sdk' }], ['commits', { work: { commit: 'd' } }]]) {
      record('three', extra);
      assert.throws(() => readRecords(tmp), new RegExp(key));
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

const blocked = liveBlocker({ repoRoot, env: () => 'x' }, 'qwen');

test('one command runs the arms on a scripted transport and leaves a record per run, labelled as no model run', { skip: blocked ?? false }, async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-arms-'));
  const log = console.log;
  console.log = () => {};
  try {
    const code = await main(['--arms', 'A,B,C', '--cases', '3,5', '--runs', '1', '--vendor', 'qwen', '--model', 'qwen4-max', '--fake-transport', '--record', tmp]);
    assert.equal(code, 0);
  } finally {
    console.log = log;
  }
  try {
    const records = readRecords(tmp);
    assert.equal(records.length, 6);
    for (const r of records) {
      assert.equal(r.transport, 'scripted');
      assert.equal(r.modelRun, false);
      assert.equal(r.status, 'finished', `${r.case} ${r.arm}`);
      assert.deepEqual(r.checks.filter(c => c.scored && c.status !== 'pass').map(c => c.id), [], `${r.case} ${r.arm}`);
      assert.deepEqual(r.limits, criteria.cases[r.case].limits);
      assert.ok(fs.existsSync(path.join(tmp, r.transcript)), 'the raw session is kept');
      assert.equal(JSON.parse(fs.readFileSync(path.join(tmp, r.transcript), 'utf8')).arm, r.arm);
    }
    const text = fs.readFileSync(path.join(tmp, 'summary.md'), 'utf8');
    assert.match(text, /脚本化假传输，不是模型实测/);
    for (const line of ARM_NOTES) assert.ok(text.includes(line), line);
    assert.match(text, /A 组代表「同一运行时去掉 NextEDA 部件」，不代表 Claude Code 之类成品客户端的水平/);
    assert.match(text, /不能写草稿文件/);
    assert.match(text, /c5-live-fix-clean \| ✓ 1\/1 \| ✓ 1\/1 \| ✓ 1\/1 \| 次数不够/);
    assert.equal(summarize(tmp, criteria), text);
    assert.ok(!fs.readdirSync(tmp).some(n => n.startsWith('.work-')), 'scratch directories are removed');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
