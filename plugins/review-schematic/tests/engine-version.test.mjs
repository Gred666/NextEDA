// NextEDA: the engine version is a constant because upstream's SKILL.md (its only source) is not shipped.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { skillVersion, ENGINE_VERSION } from '../scripts/lib/util.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

test('skillVersion reports the patched upstream version instead of "unknown"', () => {
  assert.equal(skillVersion(), ENGINE_VERSION);
  assert.match(ENGINE_VERSION, /^\d+\.\d+\.\d+\+nexteda\.\d+$/);
});

test('a run records the engine version in manifest.json and review-context.json', () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-ver-'));
  const fixture = path.join(ROOT, 'tests', 'fixtures', 'projects', 'ne555.enet');
  const r = spawnSync(process.execPath, [path.join(ROOT, 'scripts', 'review.mjs'), 'run', '--netlist', fixture, '--mode', 'quick', '--out', out], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
  for (const file of ['manifest.json', 'review-context.json']) {
    assert.equal(JSON.parse(fs.readFileSync(path.join(out, file), 'utf8')).skillVersion, ENGINE_VERSION, file);
  }
  fs.rmSync(out, { recursive: true, force: true });
});
