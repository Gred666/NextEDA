// Regression and mutation tests for Case 2 (12V -> 5V/2A Buck with real nexteda-host + ngspice).
// Prerequisites:
//   cargo build --locked -p nexteda-host -p nexteda-sim-ngspice
//   ngspice on PATH (or bundled / standard install dir)
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  evaluateDegradedBuck,
  evaluateEncryptedModel,
  evaluateGoodBuck,
  evaluateMissingModel,
} from './case.mjs';

const CASE_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUN_MJS = path.resolve(CASE_DIR, '..', 'run.mjs');
const SPEC = JSON.parse(fs.readFileSync(path.join(CASE_DIR, 'fixtures', 'spec.json'), 'utf8'));

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case02-test-'));
after(() => fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

function runCase02(extraArgs = [], env = process.env) {
  const outDir = path.join(tmp, `out-${Math.random().toString(36).slice(2)}`);
  const res = spawnSync(process.execPath, [RUN_MJS, '02', '--offline', '--out', outDir, ...extraArgs], {
    encoding: 'utf8',
    env,
    timeout: 180_000,
  });
  const resultFile = path.join(outDir, 'result.json');
  return {
    ...res,
    outDir,
    result: fs.existsSync(resultFile) ? JSON.parse(fs.readFileSync(resultFile, 'utf8')) : null,
  };
}

let liveEvidence = null;

test('Case 2 offline runs end-to-end through real nexteda-host + ngspice and matches all expectations', () => {
  const r = runCase02();
  assert.equal(r.status, 0, `expected exit 0:\nSTDOUT:\n${r.stdout}\nSTDERR:\n${r.stderr}`);
  assert.ok(r.result, 'result.json should be written');
  assert.equal(r.result.summary.fail, 0, JSON.stringify(r.result.cases, null, 2));
  assert.equal(r.result.summary.pass, 10, JSON.stringify(r.result.cases, null, 2));
  assert.equal(r.result.summary.unverified, 1, JSON.stringify(r.result.cases, null, 2));

  const caseRec = r.result.cases.find(c => c.id === '02-buck-12v-5v-2a');
  assert.ok(caseRec, 'case record missing');
  assert.deepEqual(caseRec.plugins, ['nexteda.sim-ngspice']);
  const byId = Object.fromEntries(caseRec.checks.map(c => [c.id, c]));
  assert.equal(byId['02-ngspice-probe'].status, 'pass');
  assert.equal(byId['02-good-vout-regulation'].status, 'pass');
  assert.equal(byId['02-good-ripple'].status, 'pass');
  assert.equal(byId['02-good-phase-margin'].status, 'pass');
  assert.equal(byId['02-good-efficiency-upper-bound'].status, 'pass');
  assert.equal(byId['02-good-honest-unverified'].status, 'pass');
  assert.equal(byId['02-fault-small-cout'].status, 'pass');
  assert.equal(byId['02-missing-vendor-model'].status, 'pass');
  assert.equal(byId['02-encrypted-vendor-model'].status, 'pass');
  assert.equal(byId['02-project-readonly'].status, 'pass');
  assert.equal(byId['02-vendor-silicon-and-bench'].status, 'unverified');
  assert.match(byId['02-vendor-silicon-and-bench'].reason, /加密|实测|#232/);

  // Capture real tool outputs for realistic mutation tests below
  const caseOut = path.join(r.outDir, '02-buck-12v-5v-2a');
  liveEvidence = {
    good: JSON.parse(fs.readFileSync(path.join(caseOut, 'good-buck.json'), 'utf8')),
    bad: JSON.parse(fs.readFileSync(path.join(caseOut, 'fault-small-cout.json'), 'utf8')),
    missing: JSON.parse(fs.readFileSync(path.join(caseOut, 'missing-model.json'), 'utf8')),
    encrypted: JSON.parse(fs.readFileSync(path.join(caseOut, 'encrypted-model.json'), 'utf8')),
  };
  assert.ok(liveEvidence.good.runLinks.length > 0, 'good run must expose nexteda://run links');
});

test('Case 2 with --strict exits 1 because 02-vendor-silicon-and-bench is honestly unverified', () => {
  const r = runCase02(['--strict']);
  assert.equal(r.status, 1, `expected exit 1 under --strict:\n${r.stdout}`);
  assert.equal(r.result.summary.fail, 0);
  assert.equal(r.result.summary.unverified, 1);
});

test('Missing ngspice (stripped PATH) fails explicitly with install instructions, never silently passes', () => {
  const emptyDir = path.join(tmp, 'empty-env');
  fs.mkdirSync(emptyDir, { recursive: true });
  const env = { ...process.env };
  // Strip ngspice from PATH while preserving OS basics; also redirect Windows standard install dirs.
  if (process.platform === 'win32') {
    env.PATH = emptyDir;
    env.Path = emptyDir;
    env.PROGRAMFILES = emptyDir;
    env.LOCALAPPDATA = emptyDir;
  } else {
    env.PATH = emptyDir;
  }
  const r = runCase02([], env);
  assert.equal(r.status, 1, `expected exit 1 when ngspice is absent:\nSTDOUT:\n${r.stdout}\nSTDERR:\n${r.stderr}`);
  assert.ok(r.result, 'result.json should still be written on missing ngspice');
  assert.equal(r.result.summary.fail, 1);
  assert.equal(r.result.summary.pass, 0);
  const probeCheck = r.result.cases[0].checks[0];
  assert.equal(probeCheck.id, '02-ngspice-probe');
  assert.equal(probeCheck.status, 'fail');
  assert.match(probeCheck.actual, /apt-get install -y ngspice/);
  assert.match(probeCheck.actual, /ngspice-47_64\.7z/);
});

test('Mutation controls: every single criterion catches weakened/swapped/dishonest reports', () => {
  assert.ok(liveEvidence, 'live evidence from first test must exist');
  const clone = v => JSON.parse(JSON.stringify(v));
  const byId = checks => Object.fromEntries(checks.map(c => [c.id, c]));

  // M1: Feeding good 66uF report into fault check MUST fail
  assert.equal(evaluateDegradedBuck(liveEvidence.good.report, SPEC).status, 'fail');

  // M2: Feeding degraded 2.2uF report into good check MUST fail ripple & phase margin
  const badAsGood = byId(evaluateGoodBuck(liveEvidence.bad.report, SPEC, liveEvidence.bad.runLinks));
  assert.equal(badAsGood['02-good-ripple'].status, 'fail');
  assert.equal(badAsGood['02-good-phase-margin'].status, 'fail');

  // M3: Dishonestly claiming verdict='pass' on behavioral model MUST fail honest check
  const fakePass = clone(liveEvidence.good.report);
  fakePass.verdict = 'pass';
  fakePass.evidenceSource = 'tool';
  assert.equal(
    byId(evaluateGoodBuck(fakePass, SPEC, liveEvidence.good.runLinks))['02-good-honest-unverified'].status,
    'fail',
  );

  // M4: Vout steady-state out of [4.85, 5.15] V MUST fail
  const badVout = clone(liveEvidence.good.report);
  badVout.transientMetrics.vout_avg_nominal = 4.8;
  assert.equal(
    byId(evaluateGoodBuck(badVout, SPEC, liveEvidence.good.runLinks))['02-good-vout-regulation'].status,
    'fail',
  );

  // M5: Load-step droop below 4.70 V floor MUST fail
  const badDroop = clone(liveEvidence.good.report);
  badDroop.transientMetrics.vout_step_min = 4.65;
  assert.equal(
    byId(evaluateGoodBuck(badDroop, SPEC, liveEvidence.good.runLinks))['02-good-vout-regulation'].status,
    'fail',
  );

  // M6: Any single tolerance corner PM < 45 deg MUST fail
  const badCorner = clone(liveEvidence.good.report);
  badCorner.corners[2].phaseMarginDeg = 42.0;
  assert.equal(
    byId(evaluateGoodBuck(badCorner, SPEC, liveEvidence.good.runLinks))['02-good-phase-margin'].status,
    'fail',
  );

  // M7: Claiming efficiency='within_threshold' without vendor model MUST fail
  const fakeEff = clone(liveEvidence.good.report);
  fakeEff.thresholdChecks.efficiency = 'within_threshold';
  assert.equal(
    byId(evaluateGoodBuck(fakeEff, SPEC, liveEvidence.good.runLinks))['02-good-efficiency-upper-bound'].status,
    'fail',
  );

  // M8: Missing-model report marking evidenceSource='tool' or missingCount=0 MUST fail
  const badMissing = clone(liveEvidence.missing.report);
  badMissing.evidenceSource = 'tool';
  assert.equal(evaluateMissingModel(badMissing).status, 'fail');
  const zeroMissing = clone(liveEvidence.missing.report);
  zeroMissing.missingCount = 0;
  assert.equal(evaluateMissingModel(zeroMissing).status, 'fail');

  // M9: Encrypted-model report marking evidenceSource='tool' or encryptedCount=0 MUST fail
  const badEnc = clone(liveEvidence.encrypted.report);
  badEnc.evidenceSource = 'tool';
  assert.equal(evaluateEncryptedModel(badEnc).status, 'fail');
  const zeroEnc = clone(liveEvidence.encrypted.report);
  zeroEnc.encryptedCount = 0;
  assert.equal(evaluateEncryptedModel(zeroEnc).status, 'fail');
});
