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
import { buildPlugins } from '../../scripts/build-plugins.mjs';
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

function loadLiveEvidence(outDir) {
  const caseOut = path.join(outDir, '02-buck-12v-5v-2a');
  return {
    good: JSON.parse(fs.readFileSync(path.join(caseOut, 'good-buck.json'), 'utf8')),
    bad: JSON.parse(fs.readFileSync(path.join(caseOut, 'fault-small-cout.json'), 'utf8')),
    missing: JSON.parse(fs.readFileSync(path.join(caseOut, 'missing-model.json'), 'utf8')),
    encrypted: JSON.parse(fs.readFileSync(path.join(caseOut, 'encrypted-model.json'), 'utf8')),
    summary: JSON.parse(fs.readFileSync(path.join(caseOut, 'summary.json'), 'utf8')),
  };
}

let cachedLiveEvidence = null;
function getLiveEvidence() {
  if (!cachedLiveEvidence) {
    const r = runCase02();
    assert.equal(r.status, 0, `expected exit 0:\nSTDOUT:\n${r.stdout}\nSTDERR:\n${r.stderr}`);
    cachedLiveEvidence = loadLiveEvidence(r.outDir);
  }
  return cachedLiveEvidence;
}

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

  // Terminal UX guard: PASS rows should not have clipped expected/actual columns
  const passLines = r.stdout.split(/\r?\n/).filter(l => l.startsWith('PASS '));
  assert.equal(passLines.length, 10, `expected 10 PASS lines in stdout:\n${r.stdout}`);
  for (const line of passLines) {
    assert.ok(!line.includes('…'), `PASS table row should not be truncated: ${line}`);
  }

  // Capture real tool outputs for realistic mutation tests below
  cachedLiveEvidence = loadLiveEvidence(r.outDir);
  assert.ok(cachedLiveEvidence.good.runLinks.length >= 5, 'good run must expose nexteda://run links');
  assert.equal(
    cachedLiveEvidence.summary.projectTreeHashBefore,
    cachedLiveEvidence.summary.projectTreeHashAfter,
    'summary.json must record matching readonly tree hashes',
  );
});

test('Case 2 with --strict exits 1 because 02-vendor-silicon-and-bench is honestly unverified', () => {
  const r = runCase02(['--strict']);
  assert.equal(r.status, 1, `expected exit 1 under --strict:\n${r.stdout}`);
  assert.equal(r.result.summary.fail, 0);
  assert.equal(r.result.summary.unverified, 1);
});

test('Missing ngspice (stripped PATH) is reported as not run with install instructions, never a pass', () => {
  const emptyDir = path.join(tmp, 'empty-env');
  fs.mkdirSync(emptyDir, { recursive: true });
  const env = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (/^(path|programfiles|localappdata)$/i.test(k)) continue;
    env[k] = v;
  }
  env.PATH = emptyDir;
  // Without PATH there is no cargo either.
  env.NEXTEDA_PLUGINS_DIR = buildPlugins();
  if (process.platform === 'win32') {
    env.PROGRAMFILES = emptyDir;
    env.LOCALAPPDATA = emptyDir;
  }
  const r = runCase02([], env);
  // A missing tool is `unverified` (testcases/README.md): exit 0 without --strict, 1 with it.
  assert.equal(r.status, 0, `expected exit 0 when ngspice is absent:\nSTDOUT:\n${r.stdout}\nSTDERR:\n${r.stderr}`);
  assert.equal(runCase02(['--strict'], env).status, 1);
  assert.ok(r.result, 'result.json should still be written on missing ngspice');
  assert.equal(r.result.summary.fail, 0);
  assert.equal(r.result.summary.unverified, 1);
  assert.equal(r.result.summary.pass, 0);
  const probeCheck = r.result.cases[0].checks[0];
  assert.equal(probeCheck.id, '02-ngspice-probe');
  assert.equal(probeCheck.status, 'unverified');
  assert.match(probeCheck.reason, /apt-get install -y ngspice/);
  assert.match(probeCheck.actual, /apt-get install -y ngspice/);
  assert.match(probeCheck.actual, /ngspice-47_64\.7z/);
  // Full install instructions must also be visible directly on stderr (not clipped by table column width)
  assert.match(r.stderr, /apt-get install -y ngspice/);
  assert.match(r.stderr, /ngspice-47_64\.7z/);
});

test('Without the simulation plugin binary the case is not run and names the build command', () => {
  const hostOnly = path.join(tmp, 'host-only');
  fs.mkdirSync(hostOnly, { recursive: true });
  const exe = process.platform === 'win32' ? 'nexteda-host.exe' : 'nexteda-host';
  const built = ['debug', 'release'].map(p => path.resolve(CASE_DIR, '..', '..', 'target', p, exe)).find(f => fs.existsSync(f));
  assert.ok(built, 'nexteda-host must be built');
  fs.copyFileSync(built, path.join(hostOnly, exe));
  const r = runCase02([], { ...process.env, NEXTEDA_HOST_BIN: path.join(hostOnly, exe) });
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
  const [probeCheck] = r.result.cases[0].checks;
  assert.equal(probeCheck.status, 'unverified');
  assert.match(probeCheck.reason, /cargo build --locked -p nexteda-host -p nexteda-sim-ngspice/);
});

test('Mutation controls: all 14 criterion mutations catch weakened/swapped/dishonest reports', () => {
  const liveEvidence = getLiveEvidence();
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

  // M4: Vout steady-state out of [4.85, 5.15] V (both low and high bounds) MUST fail
  const lowVout = clone(liveEvidence.good.report);
  lowVout.transientMetrics.vout_avg_nominal = 4.8;
  assert.equal(
    byId(evaluateGoodBuck(lowVout, SPEC, liveEvidence.good.runLinks))['02-good-vout-regulation'].status,
    'fail',
  );
  const highVout = clone(liveEvidence.good.report);
  highVout.transientMetrics.vout_avg_nominal = 5.2;
  assert.equal(
    byId(evaluateGoodBuck(highVout, SPEC, liveEvidence.good.runLinks))['02-good-vout-regulation'].status,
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

  // M7: Duplicate corner names (missing low_vin) MUST fail corner coverage check
  const dupCorners = clone(liveEvidence.good.report);
  dupCorners.corners[3].name = 'nominal';
  assert.equal(
    byId(evaluateGoodBuck(dupCorners, SPEC, liveEvidence.good.runLinks))['02-good-phase-margin'].status,
    'fail',
  );

  // M8: Claiming efficiency='within_threshold' without vendor model OR out-of-range eff MUST fail
  const fakeEff = clone(liveEvidence.good.report);
  fakeEff.thresholdChecks.efficiency = 'within_threshold';
  assert.equal(
    byId(evaluateGoodBuck(fakeEff, SPEC, liveEvidence.good.runLinks))['02-good-efficiency-upper-bound'].status,
    'fail',
  );
  const lowEff = clone(liveEvidence.good.report);
  lowEff.transientMetrics.eff_conduction_only = 0.82;
  assert.equal(
    byId(evaluateGoodBuck(lowEff, SPEC, liveEvidence.good.runLinks))['02-good-efficiency-upper-bound'].status,
    'fail',
  );
  const overUnityEff = clone(liveEvidence.good.report);
  overUnityEff.transientMetrics.eff_conduction_only = 1.05;
  assert.equal(
    byId(evaluateGoodBuck(overUnityEff, SPEC, liveEvidence.good.runLinks))['02-good-efficiency-upper-bound'].status,
    'fail',
  );

  // M9: Ripple exceeding 50 mVpp even if thresholdChecks was tampered MUST fail
  const highRipple = clone(liveEvidence.good.report);
  highRipple.transientMetrics.vout_pp_mv = 55.0;
  assert.equal(
    byId(evaluateGoodBuck(highRipple, SPEC, liveEvidence.good.runLinks))['02-good-ripple'].status,
    'fail',
  );

  // M10: Missing required artifact in report.files OR missing nexteda://run link for ac_bode.svg MUST fail
  const missingSvgFile = clone(liveEvidence.good.report);
  missingSvgFile.files = missingSvgFile.files.filter(f => f !== 'transient.svg');
  assert.equal(
    byId(evaluateGoodBuck(missingSvgFile, SPEC, liveEvidence.good.runLinks))['02-good-honest-unverified'].status,
    'fail',
  );
  const missingSvgLink = liveEvidence.good.runLinks.filter(l => l.name !== 'ac_bode.svg' && !l.uri.endsWith('/ac_bode.svg'));
  assert.equal(
    byId(evaluateGoodBuck(liveEvidence.good.report, SPEC, missingSvgLink))['02-good-honest-unverified'].status,
    'fail',
  );

  // M11: Degraded fault variant returning verdict='unverified' or missing PM failure MUST fail
  const softBad = clone(liveEvidence.bad.report);
  softBad.verdict = 'unverified';
  assert.equal(evaluateDegradedBuck(softBad, SPEC).status, 'fail');
  const partialBad = clone(liveEvidence.bad.report);
  partialBad.acMetrics.phase_margin_deg = 55.0;
  partialBad.thresholdChecks.phaseMargin = 'within_threshold';
  assert.equal(evaluateDegradedBuck(partialBad, SPEC).status, 'fail');

  // M12: Missing-model report marking evidenceSource='tool', missingCount=0, or wrong status MUST fail
  const badMissing = clone(liveEvidence.missing.report);
  badMissing.evidenceSource = 'tool';
  assert.equal(evaluateMissingModel(badMissing).status, 'fail');
  const zeroMissing = clone(liveEvidence.missing.report);
  zeroMissing.missingCount = 0;
  assert.equal(evaluateMissingModel(zeroMissing).status, 'fail');
  const wrongMissingStatus = clone(liveEvidence.missing.report);
  wrongMissingStatus.components = wrongMissingStatus.components.map(c =>
    c.designator === 'XU1' ? { ...c, status: 'available' } : c,
  );
  assert.equal(evaluateMissingModel(wrongMissingStatus).status, 'fail');

  // M13: Encrypted-model report marking evidenceSource='tool', encryptedCount=0, or empty libs MUST fail
  const badEnc = clone(liveEvidence.encrypted.report);
  badEnc.evidenceSource = 'tool';
  assert.equal(evaluateEncryptedModel(badEnc).status, 'fail');
  const zeroEnc = clone(liveEvidence.encrypted.report);
  zeroEnc.encryptedCount = 0;
  assert.equal(evaluateEncryptedModel(zeroEnc).status, 'fail');
  const noLibsEnc = clone(liveEvidence.encrypted.report);
  noLibsEnc.encryptedLibraries = [];
  assert.equal(evaluateEncryptedModel(noLibsEnc).status, 'fail');

  // M14: Plugin structured error report MUST fail with surfaced error message
  const pluginErr = { status: 'failed', evidenceSource: 'unverified', message: 'simulated ngspice crash' };
  const errChecks = byId(evaluateGoodBuck(pluginErr, SPEC, []));
  assert.equal(errChecks['02-good-vout-regulation'].status, 'fail');
  assert.match(errChecks['02-good-vout-regulation'].actual, /simulated ngspice crash/);
  const badErr = evaluateDegradedBuck(pluginErr, SPEC);
  assert.equal(badErr.status, 'fail');
  assert.match(badErr.actual, /simulated ngspice crash/);
});
