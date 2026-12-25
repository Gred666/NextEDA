// The whole case on the export kept in fixtures/export: what the board does not pass, by name and count.
// Fewer is as much a failure as more: whoever fixes one of these updates the list with it.
// Requires nexteda-host binary: cargo build --locked -p nexteda-host (or NEXTEDA_HOST_BIN).
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const CASE_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUNNER = path.resolve(CASE_DIR, '..', 'run.mjs');

test('the kept export fails exactly what the README lists', async () => {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case1-run-'));
  try {
    // The datasheets are not in the repository. Leave out a developer's own, so every run judges the same.
    const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('NEXTEDA_DATASHEET')));
    env.NEXTEDA_CASE1_EXPORT = path.join(CASE_DIR, 'fixtures/export');
    const { code, log } = await new Promise((resolve, reject) => {
      execFile(process.execPath, [RUNNER, '1', '--offline', '--out', out], { env, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 }, (error, stdout, stderr) => {
        if (error && typeof error.code !== 'number') reject(error);
        else resolve({ code: error?.code ?? 0, log: `${stdout}\n${stderr}` });
      });
    });
    const read = name => JSON.parse(fs.readFileSync(path.join(out, name), 'utf8'));
    const { checks } = read('result.json').cases.find(c => c.id === '01-mcu-sht40-board');
    const ids = status => checks.filter(c => c.status === status).map(c => c.id).sort();
    assert.equal(code, 1, log);
    assert.deepEqual(ids('fail'), ['c1-mfg', 'c1-trace'], log);
    // Without the datasheets every datasheet and selection check stays unverified (#387); none of them may fail.
    assert.deepEqual(ids('unverified').filter(id => !/^c1-(datasheet|selection)-/.test(id)), ['c1-draw'], log);

    const usb = read('01-mcu-sht40-board/usb-impedance.json');
    const count = Object.fromEntries(Object.entries(Object.groupBy(usb.findings, f => `${f.ruleId} ${f.severity}`)).map(([rule, found]) => [rule, found.length]));
    assert.deepEqual(count, { 'SI-001 P2': 1, 'SI-002 P2': 2 });
    assert.deepEqual(usb.findings.filter(f => f.ruleId === 'SI-002').map(f => [f.measuredDistanceMm, f.edgeSharePct]), [[2.778, 1], [1.625, 0.6]]);
    assert.deepEqual(usb.impedanceEvaluations.map(e => e.actualOhm), [97.96]);

    const mfg = read('01-mcu-sht40-board/mfg.json');
    assert.equal(mfg.findingCount, 0);
    assert.deepEqual(mfg.skippedChecks.map(s => s.checkId), ['MFG-018:D1', 'MFG-018:D2', 'MFG-018:J1', 'MFG-018:U1']);

    const copper = Number.parseFloat(checks.find(c => c.id === 'c1-heat-copper').actual);
    assert.ok(copper >= 100, `${copper} mm² of copper takes the regulator's heat`);
  } finally {
    fs.rmSync(out, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});
