// Case 6 offline acceptance, strict-gate & mutation tests (#301).
// Requires nexteda-host binary: cargo build --locked -p nexteda-host (or NEXTEDA_HOST_BIN).
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const CASE_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUNNER = path.resolve(CASE_DIR, '..', 'run.mjs');
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case06-test-'));
after(() => fs.rmSync(tmpRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

function runCaseDir(casesDir, label, extraArgs = []) {
  const outDir = path.join(tmpRoot, `out-${label}`);
  return new Promise((resolve, reject) => {
    execFile(
      process.execPath,
      [RUNNER, '06', '--offline', ...extraArgs, '--cases-dir', casesDir, '--out', outDir],
      { encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 },
      (err, stdout, stderr) => {
        if (err && typeof err.code !== 'number') return reject(err);
        const status = err ? err.code : 0;
        const resultFile = path.join(outDir, 'result.json');
        const result = fs.existsSync(resultFile) ? JSON.parse(fs.readFileSync(resultFile, 'utf8')) : null;
        resolve({ status, stdout, stderr, outDir, result });
      },
    );
  });
}

function makeMutatedCaseDir(name, mutateFn) {
  const root = path.join(tmpRoot, `cases-${name}`);
  const dest = path.join(root, '06-esp32s3-usb-4layer');
  fs.cpSync(CASE_DIR, dest, { recursive: true });
  mutateFn(path.join(dest, 'fixtures'));
  return root;
}

describe('Case 6 offline acceptance and mutation checks', { concurrency: 4 }, () => {
  test('Baseline offline run passes 6/6 deterministic checks, writes impedance table, and marks SI-005 unverified', async () => {
    const r = await runCaseDir(path.resolve(CASE_DIR, '..'), 'baseline');
    assert.equal(r.status, 0, `expected exit 0:\n${r.stdout}\n${r.stderr}`);
    assert.ok(r.result, 'result.json must be produced');
    assert.deepEqual(r.result.summary, { pass: 6, fail: 0, unverified: 1 });

    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    assert.ok(c, 'Case 6 entry must exist in result.json');
    assert.deepEqual(
      c.checks.map(ch => [ch.id, ch.status]),
      [
        ['06-stackup-pack-and-solve', 'pass'],
        ['06-good-board-zero-false-positives', 'pass'],
        ['06-fault-plane-split', 'pass'],
        ['06-fault-stitching-via', 'pass'],
        ['06-fault-antenna-keepout', 'pass'],
        ['06-fault-impedance-out-of-spec', 'pass'],
        ['06-fab-coupon-tdr-backfill', 'unverified'],
      ],
    );

    // Every PASS row in the CLI comparison table should fit without ellipsis truncation.
    const passLines = r.stdout.split(/\r?\n/).filter(line => line.startsWith('PASS '));
    assert.equal(passLines.length, 6, `expected 6 PASS lines in stdout:\n${r.stdout}`);
    for (const line of passLines) {
      assert.ok(!line.includes('…'), `CLI table row should not truncate key metrics: ${line}`);
    }

    // Controlled-impedance requirements table artifact must be generated and cited.
    const stackupCheck = c.checks.find(ch => ch.id === '06-stackup-pack-and-solve');
    const tableRel = '06-esp32s3-usb-4layer/impedance-requirements-table.md';
    assert.ok(
      stackupCheck.evidence.includes(tableRel),
      `expected ${tableRel} in evidence: ${JSON.stringify(stackupCheck.evidence)}`,
    );
    const tableText = fs.readFileSync(path.join(r.outDir, tableRel), 'utf8');
    assert.match(tableText, /JLC04161H-3313/);
    assert.match(tableText, /2026-12-20/);
    assert.match(tableText, /90 Ω/);
    assert.match(tableText, /50 Ω/);
    assert.match(tableText, /provisional/i);
    assert.match(tableText, /unverified/i);

    const tdr = c.checks.find(ch => ch.id === '06-fab-coupon-tdr-backfill');
    assert.equal(tdr.source, 'unverified');
    assert.match(tdr.reason, /TDR/i);

    // Verify all cited evidence files exist under outDir.
    for (const ch of c.checks) {
      assert.ok(ch.evidence.length > 0, `${ch.id} should cite evidence`);
      for (const rel of ch.evidence) {
        assert.ok(fs.existsSync(path.join(r.outDir, rel)), `missing evidence ${rel}`);
      }
    }
    assert.ok(
      r.result.plugins.some(p => p.id === 'nexteda.impedance-check' && /^[0-9a-f]{64}$/.test(p.contentSha256)),
      'result.json must record pinned nexteda.impedance-check contentSha256',
    );
  });

  test('Strict mode (--strict) exits 1 because SI-005 TDR backfill is unverified', async () => {
    const r = await runCaseDir(path.resolve(CASE_DIR, '..'), 'strict', ['--strict']);
    assert.equal(r.status, 1, `expected exit 1 under --strict:\n${r.stdout}\n${r.stderr}`);
    assert.deepEqual(r.result.summary, { pass: 6, fail: 0, unverified: 1 });
  });

  test('Positive-control mutation: injecting a fault into board_good.json fails 06-good-board-zero-false-positives', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('good-board-fault', fixturesDir => {
      fs.copyFileSync(path.join(fixturesDir, 'fault_plane_split.json'), path.join(fixturesDir, 'board_good.json'));
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-good-board-fault');
    assert.equal(r.status, 1, `expected exit 1 when board_good.json has a plane split:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-good-board-zero-false-positives']);
  });

  test('Mutation check: drifting board_good.json RF width from imp_solve synthesis fails 06-stackup-pack-and-solve', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('width-drift', fixturesDir => {
      const fp = path.join(fixturesDir, 'board_good.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      const rf = board.traces.find(t => t.net === 'RF_50');
      rf.widthMm = 0.175; // still within ±10% of 50 Ω, but drifts > 0.005 mm from synthesized 0.1604 mm
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-width-drift');
    assert.equal(r.status, 1, `expected exit 1 on synthesized width drift:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-stackup-pack-and-solve']);
  });

  test('Mutation check: stackupId mismatch in a fault fixture fails 06-stackup-pack-and-solve', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('stackup-mismatch', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_plane_split.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      board.stackupId = 'JLC04161H-2116';
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-stackup-mismatch');
    assert.equal(r.status, 1, `expected exit 1 on fault fixture stackupId mismatch:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-stackup-pack-and-solve']);
  });

  test('Mutation check: contaminating fault_plane_split.json with extra L3 keepout intrusion fails 06-fault-plane-split', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('extra-finding', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_plane_split.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      const l3 = board.planes.find(p => p.layer === 'L3');
      l3.rect.maxX = 46; // adds an unexpected SI-003 finding alongside SI-001
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-extra-finding');
    assert.equal(r.status, 1, `expected exit 1 when extra unexpected finding is present:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-fault-plane-split']);
  });

  test('Mutation check: partial SI-002 (only 1 of 2 USB vias missing stitching GND via) fails 06-fault-stitching-via', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('partial-si002', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_missing_stitch_via.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      const dmVia = board.vias.find(v => v.net === 'USB_DM');
      dmVia.xMm = 33.0; // within 0.52 mm of the GND via at (33.5, 12.13), leaving only USB_DP failing
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-partial-si002');
    assert.equal(r.status, 1, `expected exit 1 when only 1 of 2 USB vias triggers SI-002:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-fault-stitching-via']);
  });

  test('Mutation check: unintended L2 copper intrusion in fault_antenna_keepout.json fails 06-fault-antenna-keepout', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('extra-keepout-layer', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_antenna_keepout.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      const l2 = board.planes.find(p => p.layer === 'L2');
      l2.rect.maxX = 46; // causes SI-003 on ['L2', 'L3'] instead of ['L3'] only
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-extra-keepout-layer');
    assert.equal(r.status, 1, `expected exit 1 when L2 also intrudes keepout:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, ['06-fault-antenna-keepout']);
  });

  const FAULT_MUTATIONS = [
    { fixture: 'fault_plane_split.json', expectedFailCheck: '06-fault-plane-split' },
    { fixture: 'fault_missing_stitch_via.json', expectedFailCheck: '06-fault-stitching-via' },
    { fixture: 'fault_antenna_keepout.json', expectedFailCheck: '06-fault-antenna-keepout' },
    { fixture: 'fault_impedance_out_of_spec.json', expectedFailCheck: '06-fault-impedance-out-of-spec' },
  ];

  for (const { fixture, expectedFailCheck } of FAULT_MUTATIONS) {
    test(`Mutation check: replacing ${fixture} with board_good.json fails ${expectedFailCheck}`, async () => {
      const mutatedCasesDir = makeMutatedCaseDir(expectedFailCheck, fixturesDir => {
        fs.copyFileSync(path.join(fixturesDir, 'board_good.json'), path.join(fixturesDir, fixture));
      });
      const r = await runCaseDir(mutatedCasesDir, `mut-${expectedFailCheck}`);
      assert.equal(r.status, 1, `expected exit 1 when ${fixture} is neutralized:\n${r.stdout}\n${r.stderr}`);
      const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
      const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
      assert.deepEqual(failedIds, [expectedFailCheck]);
    });
  }
});
