// Case 6 offline acceptance & 4/4 fault-injection mutation tests (#301).
// Requires nexteda-host binary: cargo build --locked -p nexteda-host (or NEXTEDA_HOST_BIN).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const CASE_DIR = path.dirname(fileURLToPath(import.meta.url));
const RUNNER = path.resolve(CASE_DIR, '..', 'run.mjs');
const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case06-test-'));
after(() => fs.rmSync(tmpRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));

function runCaseDir(casesDir, label) {
  const outDir = path.join(tmpRoot, `out-${label}`);
  const r = spawnSync(
    process.execPath,
    [RUNNER, '06', '--offline', '--cases-dir', casesDir, '--out', outDir],
    { encoding: 'utf8' },
  );
  const resultFile = path.join(outDir, 'result.json');
  const result = fs.existsSync(resultFile) ? JSON.parse(fs.readFileSync(resultFile, 'utf8')) : null;
  return { ...r, outDir, result };
}

function makeMutatedCaseDir(name, replaceFixture) {
  const root = path.join(tmpRoot, `cases-${name}`);
  const dest = path.join(root, '06-esp32s3-usb-4layer');
  fs.cpSync(CASE_DIR, dest, { recursive: true });
  // Replace the target fault fixture with the clean good board baseline.
  fs.copyFileSync(
    path.join(dest, 'fixtures', 'board_good.json'),
    path.join(dest, 'fixtures', replaceFixture),
  );
  return root;
}

test('Case 6 offline run passes 6/6 deterministic checks and reports SI-005 TDR backfill as unverified', () => {
  const r = runCaseDir(path.resolve(CASE_DIR, '..'), 'baseline');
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
  const tdr = c.checks.find(ch => ch.id === '06-fab-coupon-tdr-backfill');
  assert.equal(tdr.source, 'unverified');
  assert.match(tdr.reason, /TDR/i);

  // Verify evidence files were actually written under outDir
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

const MUTATIONS = [
  { fixture: 'fault_plane_split.json', expectedFailCheck: '06-fault-plane-split' },
  { fixture: 'fault_missing_stitch_via.json', expectedFailCheck: '06-fault-stitching-via' },
  { fixture: 'fault_antenna_keepout.json', expectedFailCheck: '06-fault-antenna-keepout' },
  { fixture: 'fault_impedance_out_of_spec.json', expectedFailCheck: '06-fault-impedance-out-of-spec' },
];

for (const { fixture, expectedFailCheck } of MUTATIONS) {
  test(`Mutation check: replacing ${fixture} with board_good.json fails ${expectedFailCheck}`, () => {
    const mutatedCasesDir = makeMutatedCaseDir(expectedFailCheck, fixture);
    const r = runCaseDir(mutatedCasesDir, `mut-${expectedFailCheck}`);
    assert.equal(r.status, 1, `expected exit 1 when ${fixture} is neutralized:\n${r.stdout}\n${r.stderr}`);
    const c = r.result.cases.find(item => item.id === '06-esp32s3-usb-4layer');
    const failedIds = c.checks.filter(ch => ch.status === 'fail').map(ch => ch.id);
    assert.deepEqual(failedIds, [expectedFailCheck]);
  });
}
