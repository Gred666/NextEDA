// NextEDA: guards the removal of the Bridge / CLI / live collectors (patch 0001).
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const REVIEW = path.join(ROOT, 'scripts', 'review.mjs');
const FIXTURE = path.join(ROOT, 'tests', 'fixtures', 'projects', 'ne555.enet');

function* walk(dir) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(full);
    else yield full;
  }
}

test('engine files contain no Bridge, CLI-session or live-collection code', () => {
  const banned = /bridge|run-api-gateway|lceda-pro|easyeda-pro|collect-live|cli-transport|invoke/i;
  const hits = [];
  for (const dir of ['scripts', 'assets', 'references']) {
    for (const file of walk(path.join(ROOT, dir))) {
      const m = fs.readFileSync(file, 'utf8').match(banned);
      if (m) hits.push(`${path.relative(ROOT, file)}: ${m[0]}`);
    }
  }
  assert.deepEqual(hits, []);
  assert.ok(!fs.existsSync(path.join(ROOT, 'scripts', 'bridge.mjs')));
  assert.ok(!fs.existsSync(path.join(ROOT, 'scripts', 'collect-live.mjs')));
  assert.ok(!fs.existsSync(path.join(ROOT, 'scripts', 'lib', 'cli-transport.mjs')));
});

test('review.mjs refuses --source cli and --source live', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-src-'));
  for (const source of ['cli', 'live']) {
    const r = spawnSync(process.execPath, [REVIEW, 'run', '--source', source, '--netlist', FIXTURE, '--out', out], { encoding: 'utf8' });
    assert.equal(r.status, 1, source);
    assert.match(r.stderr, /只审查离线 \.enet/);
  }
  assert.deepEqual(fs.readdirSync(out), [], 'a refused source must not write anything');
  fs.rmSync(out, { recursive: true, force: true });
});

test('review.mjs reviews an offline .enet and records the file transport', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-run-'));
  const r = spawnSync(process.execPath, [REVIEW, 'run', '--netlist', FIXTURE, '--mode', 'quick', '--out', out], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
  const manifest = JSON.parse(fs.readFileSync(path.join(out, 'manifest.json'), 'utf8'));
  assert.equal(manifest.transport, 'file');
  assert.equal(manifest.source, 'file');
  assert.ok(fs.existsSync(path.join(out, 'report.html')));
  fs.rmSync(out, { recursive: true, force: true });
});
