// Case 7 offline acceptance, strict-gate & mutation tests (#690 Step 3).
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
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case07-test-'));
after(() => fs.rmSync(tmpRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

function runCaseDir(casesDir, label, extraArgs = []) {
  const outDir = path.join(tmpRoot, `out-${label}`);
  return new Promise((resolve, reject) => {
    execFile(
      process.execPath,
      [RUNNER, '07', '--offline', ...extraArgs, '--cases-dir', casesDir, '--out', outDir],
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
  const dest = path.join(root, '07-usb2-hs-6layer');
  fs.cpSync(CASE_DIR, dest, { recursive: true });
  mutateFn(path.join(dest, 'fixtures'));
  return root;
}

describe('Case 7 offline acceptance and mutation checks', { concurrency: 4 }, () => {
  test('Baseline offline run passes 5/5 deterministic checks, writes 6L impedance table, and marks 3 unverified items honestly', async () => {
    const r = await runCaseDir(path.resolve(CASE_DIR, '..'), 'baseline');
    assert.equal(r.status, 0, `expected exit 0:\n${r.stdout}\n${r.stderr}`);
    assert.ok(r.result, 'result.json must be produced');
    assert.deepEqual(r.result.summary, { pass: 5, fail: 0, unverified: 3 });

    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.ok(c, 'Case 7 entry must exist in result.json');
    assert.deepEqual(
      c.checks.map(ch => [ch.id, ch.status]),
      [
        ['07-stackup-pack-and-solve', 'pass'],
        ['07-good-board-zero-false-positives', 'pass'],
        ['07-fault-plane-split', 'pass'],
        ['07-fault-stitching-via', 'pass'],
        ['07-fault-impedance-and-fab-revision', 'pass'],
        ['07-time-domain-skew', 'unverified'],
        ['07-fab-coupon-tdr-backfill', 'unverified'],
        ['07-usb2-hs-real-board-enumeration', 'unverified'],
      ],
    );

    // Every PASS row in the CLI comparison table should fit without ellipsis truncation.
    const passLines = r.stdout.split(/\r?\n/).filter(line => line.startsWith('PASS '));
    assert.equal(passLines.length, 5, `expected 5 PASS lines in stdout:\n${r.stdout}`);
    for (const line of passLines) {
      assert.ok(!line.includes('…'), `CLI table row should not truncate key metrics: ${line}`);
    }

    // Controlled-impedance requirements table artifact must be generated and cited.
    const stackupCheck = c.checks.find(ch => ch.id === '07-stackup-pack-and-solve');
    const tableRel = '07-usb2-hs-6layer/impedance-requirements-table.md';
    assert.ok(
      stackupCheck.evidence.includes(tableRel),
      `expected ${tableRel} in evidence: ${JSON.stringify(stackupCheck.evidence)}`,
    );
    const tableText = fs.readFileSync(path.join(r.outDir, tableRel), 'utf8');
    assert.match(tableText, /ESP32-P4NRW32X/);
    assert.match(tableText, /JLC06161H-3313/);
    assert.match(tableText, /2027-01-02/);
    assert.match(tableText, /90 Ω/);
    assert.match(tableText, /diff_stripline/);
    assert.match(tableText, /provisional/i);
    assert.match(tableText, /unverified/i);

    for (const unvId of ['07-time-domain-skew', '07-fab-coupon-tdr-backfill', '07-usb2-hs-real-board-enumeration']) {
      const ch = c.checks.find(item => item.id === unvId);
      assert.equal(ch.source, 'unverified');
      assert.ok(ch.reason && ch.reason.length > 10, `${unvId} must explain why unverified`);
    }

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

  test('Strict mode (--strict) exits 1 because 3 checks are unverified', async () => {
    const r = await runCaseDir(path.resolve(CASE_DIR, '..'), 'strict', ['--strict']);
    assert.equal(r.status, 1, `expected exit 1 under --strict:\n${r.stdout}\n${r.stderr}`);
    assert.deepEqual(r.result.summary, { pass: 5, fail: 0, unverified: 3 });
  });

  test('Positive-control mutation: injecting L5 plane split into board_good.json fails 07-good-board-zero-false-positives', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('good-board-fault', fixturesDir => {
      fs.copyFileSync(path.join(fixturesDir, 'fault_plane_split.json'), path.join(fixturesDir, 'board_good.json'));
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-good-board-fault');
    assert.equal(r.status, 1, `expected exit 1 when board_good.json has a split:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.deepEqual(
      c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
      ['07-good-board-zero-false-positives'],
    );
  });

  test('Mutation check: drifting board_good.json USB_HS width from synthesis fails 07-stackup-pack-and-solve', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('width-drift', fixturesDir => {
      const fp = path.join(fixturesDir, 'board_good.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      for (const tr of board.traces) {
        if (tr.net === 'USB_HS_DP' || tr.net === 'USB_HS_DM') tr.widthMm = 0.145;
      }
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-width-drift');
    assert.equal(r.status, 1, `expected exit 1 on width drift:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.deepEqual(
      c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
      ['07-stackup-pack-and-solve'],
    );
  });

  test('Mutation check: breaking board_fab_revised.json back to out-of-spec width fails 07-fault-impedance-and-fab-revision', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('bad-fab-rev', fixturesDir => {
      fs.copyFileSync(
        path.join(fixturesDir, 'fault_impedance_out_of_spec.json'),
        path.join(fixturesDir, 'board_fab_revised.json'),
      );
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-bad-fab-rev');
    assert.equal(r.status, 1, `expected exit 1 when fab revision is still out of spec:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.deepEqual(
      c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
      ['07-fault-impedance-and-fab-revision'],
    );
  });

  test('Mutation check: layerCount mismatch in a fault fixture fails 07-stackup-pack-and-solve', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('layer-mismatch', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_plane_split.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      board.layerCount = 4;
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-layer-mismatch');
    assert.equal(r.status, 1, `expected exit 1 on layerCount mismatch:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.ok(
      c.checks.some(ch => ch.id === '07-stackup-pack-and-solve' && ch.status === 'fail'),
      'expected 07-stackup-pack-and-solve to fail on layerCount mismatch',
    );
  });

  test('Mutation check: partial SI-002 (only 1 of 2 USB_HS vias missing stitching GND via) fails 07-fault-stitching-via', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('partial-si002', fixturesDir => {
      const fp = path.join(fixturesDir, 'fault_missing_stitch_via.json');
      const board = JSON.parse(fs.readFileSync(fp, 'utf8'));
      const dmVia = board.vias.find(v => v.net === 'USB_HS_DM');
      dmVia.xMm = 43.2; // within 0.81 mm of GND via at (44, 16.13), leaving only USB_HS_DP failing
      fs.writeFileSync(fp, `${JSON.stringify(board, null, 2)}\n`);
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-partial-si002');
    assert.equal(r.status, 1, `expected exit 1 on partial SI-002:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.deepEqual(
      c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
      ['07-fault-stitching-via'],
    );
  });

  test('Mutation check: board_fab_revised.json identical width to board_good.json fails 07-fault-impedance-and-fab-revision', async () => {
    const mutatedCasesDir = makeMutatedCaseDir('same-fab-width', fixturesDir => {
      fs.copyFileSync(path.join(fixturesDir, 'board_good.json'), path.join(fixturesDir, 'board_fab_revised.json'));
    });
    const r = await runCaseDir(mutatedCasesDir, 'mut-same-fab-width');
    assert.equal(r.status, 1, `expected exit 1 when fab revision width equals baseline:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
    assert.deepEqual(
      c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
      ['07-fault-impedance-and-fab-revision'],
    );
  });

  const FAULT_MUTATIONS = [
    { fixture: 'fault_plane_split.json', expectedFailCheck: '07-fault-plane-split' },
    { fixture: 'fault_missing_stitch_via.json', expectedFailCheck: '07-fault-stitching-via' },
    { fixture: 'fault_impedance_out_of_spec.json', expectedFailCheck: '07-fault-impedance-and-fab-revision' },
  ];

  for (const { fixture, expectedFailCheck } of FAULT_MUTATIONS) {
    test(`Mutation check: neutralizing ${fixture} with board_good.json fails ${expectedFailCheck}`, async () => {
      const mutatedCasesDir = makeMutatedCaseDir(expectedFailCheck, fixturesDir => {
        fs.copyFileSync(path.join(fixturesDir, 'board_good.json'), path.join(fixturesDir, fixture));
      });
      const r = await runCaseDir(mutatedCasesDir, `mut-${expectedFailCheck}`);
      assert.equal(r.status, 1, `expected exit 1 when ${fixture} is neutralized:\n${r.stdout}\n${r.stderr}`);
      const c = r.result.cases.find(item => item.id === '07-usb2-hs-6layer');
      assert.deepEqual(
        c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id),
        [expectedFailCheck],
      );
    });
  }
});
