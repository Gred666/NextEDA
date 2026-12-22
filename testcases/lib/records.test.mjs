// Vendor run records: the chain runs end to end on a scripted transport, records never carry a key,
// and the comparison refuses records that are not the same work version. Needs the agent runtime build.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseArgs } from '../run.mjs';

const RUN = fileURLToPath(new URL('../run.mjs', import.meta.url));
const COMPARE = fileURLToPath(new URL('../compare.mjs', import.meta.url));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-records-test-'));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));
const SENTINEL = 'sk-test-SENTINEL-do-not-leak-0123456789';

const record = (vendor, model, extra = []) =>
  spawnSync(process.execPath, [RUN, '3', '--vendor', vendor, '--model', model, '--fake-transport', '--price-in', '3', '--price-out', '15', '--record', path.join(tmp, 'records'), '--out', path.join(tmp, `out-${vendor}`), ...extra], {
    encoding: 'utf8',
    env: { ...process.env, ANTHROPIC_API_KEY: SENTINEL, OPENAI_API_KEY: SENTINEL, GEMINI_API_KEY: SENTINEL },
  });

test('option rules', () => {
  assert.throws(() => parseArgs(['3', '--vendor', 'anthropic']), /needs --model/);
  assert.throws(() => parseArgs(['3', '--vendor', 'mistral', '--model', 'x']), /must be anthropic/);
  assert.throws(() => parseArgs(['3', '--model', 'x']), /need --vendor/);
  assert.throws(() => parseArgs(['3', '--vendor', 'openai', '--model', 'x', '--offline']), /cannot be combined/);
  assert.throws(() => parseArgs(['3', '--vendor', 'openai', '--model', 'x', '--price-in', '-1', '--price-out', '1']), />= 0/);
  assert.throws(() => parseArgs(['3', '--vendor', 'openai', '--model', 'x', '--price-in', '3']), /go together/);
});

test('a scripted run goes through the whole chain, is labelled as not a model run, and leaks no key', () => {
  const r = record('anthropic', 'scripted-a');
  assert.equal(r.status, 0, r.stdout + r.stderr);
  const file = path.join(tmp, 'records', 'anthropic--scripted-a--scripted.json');
  const rec = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.equal(rec.run.modelRun, false);
  assert.equal(rec.run.transport, 'scripted');
  assert.equal(rec.run.keyEnv, 'ANTHROPIC_API_KEY');
  assert.deepEqual([rec.run.usage.inputTokens, rec.run.usage.outputTokens], [2400, 600]); // two model calls, 1200/300 each
  assert.equal(rec.run.costUsd, 0.0162);
  assert.ok(rec.cases[0].checks.some(c => c.mode === 'live' && /不是模型实测/.test(c.title)));
  for (const text of [r.stdout, r.stderr, fs.readFileSync(file, 'utf8'), fs.readFileSync(path.join(tmp, 'out-anthropic', 'result.json'), 'utf8')]) {
    assert.ok(!text.includes(SENTINEL), 'the key value must not appear in any output');
  }
  for (const f of fs.readdirSync(path.join(tmp, 'out-anthropic', '03-ldo-thermal-hazard'))) {
    assert.ok(!fs.readFileSync(path.join(tmp, 'out-anthropic', '03-ldo-thermal-hazard', f), 'utf8').includes(SENTINEL), f);
  }
});

test('without a key a real run is unverified and names the variable; no cost is invented', () => {
  const env = { ...process.env };
  delete env.OPENAI_API_KEY;
  const r = spawnSync(process.execPath, [RUN, '3', '--vendor', 'openai', '--model', 'some-model', '--record', path.join(tmp, 'records-nokey'), '--out', path.join(tmp, 'out-nokey')], { encoding: 'utf8', env });
  assert.equal(r.status, 0, r.stdout + r.stderr);
  assert.match(r.stdout, /未运行：缺环境变量 OPENAI_API_KEY/);
  const rec = JSON.parse(fs.readFileSync(path.join(tmp, 'out-nokey', 'result.json'), 'utf8'));
  assert.equal(rec.run.modelRun, false);
  assert.equal(rec.run.costUsd, null);
  // Nothing ran, and nothing was scripted either: the record must not read as a scripted run.
  assert.equal(rec.run.transport, 'official-sdk');
  assert.deepEqual(fs.readdirSync(path.join(tmp, 'records-nokey')), ['openai--some-model--not-run.json']);
  const c = spawnSync(process.execPath, [COMPARE, path.join(tmp, 'records-nokey')], { encoding: 'utf8' });
  assert.match(c.stdout, /openai\/some-model \(not run\) \| 否（模型没有运行）/);
  assert.doesNotMatch(c.stdout, /scripted|脚本化/);
});

test('compare lists scripted records but counts no vendor as passing, and refuses mixed work versions', () => {
  assert.equal(record('openai', 'scripted-o').status, 0);
  // Records made while this test runs may come from a dirty working tree; the comparison must refuse
  // those, so first prove that, then mark them clean to test the rest.
  const files = fs.readdirSync(path.join(tmp, 'records')).map(f => path.join(tmp, 'records', f));
  const edit = fn => files.forEach(f => { const r = JSON.parse(fs.readFileSync(f, 'utf8')); fn(r); fs.writeFileSync(f, JSON.stringify(r)); });
  edit(r => { r.work.dirty = true; });
  const dirty = spawnSync(process.execPath, [COMPARE, path.join(tmp, 'records')], { encoding: 'utf8' });
  assert.equal(dirty.status, 1);
  assert.match(dirty.stdout, /dirty working tree/);
  edit(r => { r.work.dirty = false; });
  const ok = spawnSync(process.execPath, [COMPARE, path.join(tmp, 'records')], { encoding: 'utf8' });
  assert.equal(ok.status, 0, ok.stdout + ok.stderr);
  assert.match(ok.stdout, /anthropic\/scripted-a \(scripted\)/);
  assert.match(ok.stdout, /openai\/scripted-o \(scripted\)/);
  assert.match(ok.stdout, /实测通过的厂商：无/);
  const file = path.join(tmp, 'records', 'openai--scripted-o--scripted.json');
  const rec = JSON.parse(fs.readFileSync(file, 'utf8'));
  rec.work.commit = '0'.repeat(40);
  fs.writeFileSync(file, JSON.stringify(rec));
  const bad = spawnSync(process.execPath, [COMPARE, path.join(tmp, 'records')], { encoding: 'utf8' });
  assert.equal(bad.status, 1);
  assert.match(bad.stdout, /differs from/);
});
