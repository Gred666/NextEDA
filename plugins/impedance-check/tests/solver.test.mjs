import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { solveImpedance, synthesizeWidth, closedFormEstimate, resolveStackup, STACKUP_DATA } from '../lib/solver.mjs';
import { checkBoard } from '../lib/board-check.mjs';
import { writeBoardReports } from '../lib/report.mjs';
import os from 'node:os';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const PACK_JSON = path.resolve(HERE, '..', '..', 'pack-stackup-jlcpcb', 'jlcpcb-4layer-stackups.json');

test('impedance-check stackups.json stays in sync with pack-stackup-jlcpcb', () => {
  if (!fs.existsSync(PACK_JSON)) return; // isolated plugin sandbox may not expose sibling plugin
  const packData = JSON.parse(fs.readFileSync(PACK_JSON, 'utf8'));
  assert.deepEqual(STACKUP_DATA, packData);
});

// The reference widths are what JLCPCB's own impedance calculator gave on 2026-12-20. Against
// them this solver lands between -1.5% and +4.0%, so the bound is 5%, not tighter.
test('all 6 JLCPCB 4-layer reference points match within +-5% via half-domain 2D FVM', () => {
  for (const [id, st] of Object.entries(STACKUP_DATA.stackups)) {
    assert.ok(st.pressedDielectricMm > 0 && st.nominalPrepregSheetMm > 0);
    for (const rp of st.referencePoints) {
      const res = solveImpedance({
        stackupId: id,
        topology: rp.topology,
        widthMm: rp.widthMm,
        spacingMm: rp.spacingMm ?? 0.127,
        mode: 'fast',
      });
      const got = rp.topology.startsWith('diff') ? res.zDiffOhm : res.z0Ohm;
      const errPct = ((got - rp.targetOhm) / rp.targetOhm) * 100;
      assert.ok(
        Math.abs(errPct) <= 5,
        `${id} ${rp.topology}: got ${got} Ohm vs target ${rp.targetOhm} Ohm (${errPct.toFixed(2)}%)`,
      );
      assert.equal(res.evidenceSource, 'tool');
      assert.equal(res.snapshotDate, '2026-12-20');
    }
  }
});

test('bare microstrip agrees with Hammerstad-Jensen within 2% and solder mask lowers Z0', () => {
  const bare = solveImpedance({
    stackupId: 'JLC04161H-2116',
    topology: 'microstrip',
    widthMm: 0.1877,
    solderMaskEnabled: false,
  });
  const hj = closedFormEstimate({
    topology: 'microstrip',
    widthMm: 0.1877,
    stackup: resolveStackup('JLC04161H-2116'),
  });
  const diffPct = Math.abs((bare.z0Ohm - hj.z0Ohm) / hj.z0Ohm) * 100;
  assert.ok(diffPct <= 2.0, `bare 2D FVM ${bare.z0Ohm} vs H-J ${hj.z0Ohm} (${diffPct.toFixed(2)}%)`);

  const coated = solveImpedance({
    stackupId: 'JLC04161H-2116',
    topology: 'microstrip',
    widthMm: 0.1877,
    solderMaskEnabled: true,
  });
  assert.ok(coated.z0Ohm < bare.z0Ohm - 1.5, `expected solder mask to lower Z0: bare=${bare.z0Ohm}, coated=${coated.z0Ohm}`);
});

test('grid convergence (fast 0.008mm vs signoff 0.005mm) is within 1%', () => {
  const fast = solveImpedance({
    stackupId: 'JLC04161H-3313',
    topology: 'diff_microstrip',
    widthMm: 0.11633,
    spacingMm: 0.127,
    mode: 'fast',
  });
  const signoff = solveImpedance({
    stackupId: 'JLC04161H-3313',
    topology: 'diff_microstrip',
    widthMm: 0.11633,
    spacingMm: 0.127,
    mode: 'signoff',
  });
  const driftPct = Math.abs((fast.zDiffOhm - signoff.zDiffOhm) / signoff.zDiffOhm) * 100;
  assert.ok(driftPct <= 1.0, `fast=${fast.zDiffOhm} vs signoff=${signoff.zDiffOhm} (${driftPct.toFixed(2)}%)`);
});

test('stripline, diff_stripline, cpwg sanity and secant trace-width synthesis', () => {
  const sl = solveImpedance({ stackupId: 'JLC04161H-3313', topology: 'stripline', widthMm: 0.10 });
  assert.ok(sl.z0Ohm > 25 && sl.z0Ohm < 75, `stripline Z0=${sl.z0Ohm}`);
  assert.ok(Math.abs(sl.erEff - 4.6) < 0.05, `homogeneous stripline erEff=${sl.erEff}`);

  const dsl = solveImpedance({ stackupId: 'JLC04161H-3313', topology: 'diff_stripline', widthMm: 0.10, spacingMm: 0.127 });
  assert.ok(dsl.zDiffOhm > 40 && dsl.zDiffOhm < 140, `diff_stripline Zdiff=${dsl.zDiffOhm}`);
  assert.ok(dsl.zEvenOhm > dsl.zOddOhm);

  const ms = solveImpedance({ stackupId: 'JLC04161H-3313', topology: 'microstrip', widthMm: 0.13767 });
  const cpwg = solveImpedance({ stackupId: 'JLC04161H-3313', topology: 'cpwg', widthMm: 0.13767, gapMm: 0.10 });
  assert.ok(cpwg.z0Ohm < ms.z0Ohm, `CPWG (${cpwg.z0Ohm}) must have lower Z0 than microstrip (${ms.z0Ohm})`);

  const syn = synthesizeWidth({
    stackupId: 'JLC04161H-3313',
    topology: 'diff_microstrip',
    targetOhm: 90,
    spacingMm: 0.127,
  });
  assert.equal(syn.synthesized, true);
  assert.ok(Math.abs(syn.zDiffOhm - 90) <= 0.5, `synthesized Zdiff=${syn.zDiffOhm}`);
  assert.ok(syn.widthMil > 4.0 && syn.widthMil < 5.5, `synthesized widthMil=${syn.widthMil}`);
});

test('resolveStackup rejects prototype keys and malformed custom stackups, preserves upperDielectricMm', () => {
  for (const badId of ['toString', 'constructor', '__proto__', 'valueOf']) {
    assert.throws(() => resolveStackup(badId), /unknown stackupId/);
  }
  assert.throws(() => resolveStackup(null, []), /custom stackup/);
  assert.throws(
    () => resolveStackup(null, { pressedDielectricMm: 0.1, prepregDk: 4.1, outerCopperMm: 0 }),
    /outerCopperMm/,
  );
  assert.throws(
    () => resolveStackup(null, { pressedDielectricMm: 0.1, prepregDk: 4.1, etchFactorMm: -0.01 }),
    /etchFactorMm/,
  );
  assert.throws(
    () => resolveStackup(null, { pressedDielectricMm: 0.1, prepregDk: 4.1, solderMask: { erMask: 0.5 } }),
    /erMask/,
  );
  const asym = resolveStackup(null, { pressedDielectricMm: 0.1, prepregDk: 4.1, upperDielectricMm: 0.2 });
  assert.equal(asym.upperDielectricMm, 0.2);
});

test('solveImpedance validates topology, mode, calibrationOffsetPct, and extreme geometry bounds', () => {
  assert.throws(() => solveImpedance({ topology: 'bogus', widthMm: 0.14 }), /unsupported topology/);
  assert.throws(() => solveImpedance({ topology: 'microstrip', widthMm: 0.14, mode: 'ultra' }), /mode/);
  assert.throws(
    () => solveImpedance({ topology: 'microstrip', widthMm: 0.14, calibrationOffsetPct: -120 }),
    /calibrationOffsetPct/,
  );
  assert.throws(
    () => solveImpedance({ topology: 'microstrip', widthMm: 0.14, calibrationOffsetPct: Number.NaN }),
    /calibrationOffsetPct/,
  );
  assert.throws(() => solveImpedance({ topology: 'microstrip', widthMm: 100 }), /widthMm/);
});

test('closedFormEstimate stripline stays positive and close to 2D FVM on wide traces', () => {
  const st = resolveStackup('JLC04161H-3313');
  const cf = closedFormEstimate({ topology: 'stripline', widthMm: 0.5, stackup: st });
  const fvm = solveImpedance({ stackupId: 'JLC04161H-3313', topology: 'stripline', widthMm: 0.5 });
  assert.ok(cf.z0Ohm > 0, `expected positive closed-form stripline Z0, got ${cf.z0Ohm}`);
  const diffPct = Math.abs((cf.z0Ohm - fvm.z0Ohm) / fvm.z0Ohm) * 100;
  assert.ok(diffPct <= 5.0, `closed-form ${cf.z0Ohm} vs 2D FVM ${fvm.z0Ohm} (${diffPct.toFixed(2)}%)`);
});

test('synthesizeWidth converges on wide 2-layer stackup (>2mm) and flags unreachable targets', () => {
  const wide = synthesizeWidth({
    stackup: { pressedDielectricMm: 1.55, prepregDk: 4.5 },
    topology: 'microstrip',
    targetOhm: 50,
  });
  assert.equal(wide.converged, true, JSON.stringify(wide));
  assert.ok(Math.abs(wide.z0Ohm - 50) <= 0.5, `2-layer 50 Ohm synthesis got ${wide.z0Ohm} Ohm at W=${wide.widthMm} mm`);
  assert.ok(wide.widthMm > 2.0 && wide.widthMm < 4.0, `expected ~2.7-3.0mm width, got ${wide.widthMm}`);

  const impossible = synthesizeWidth({
    stackupId: 'JLC04161H-3313',
    topology: 'microstrip',
    targetOhm: 195,
  });
  assert.equal(impossible.converged, false);
});

test('factory stackup data past its review date is said to be, and a caller\'s own stackup is not (#373)', () => {
  const span = (Date.parse(STACKUP_DATA.reviewBy) - Date.parse(STACKUP_DATA.snapshotDate)) / 86_400_000;
  assert.ok(span > 0 && span <= 92, 'reviewBy within three months of the snapshot');
  const solve = (today, extra = {}) => solveImpedance({ widthMm: 0.15, today, ...extra });
  assert.equal(solve(STACKUP_DATA.reviewBy).stackupOverdue, undefined);
  const late = new Date(Date.parse(STACKUP_DATA.reviewBy) + 86_400_000).toISOString().slice(0, 10);
  assert.match(solve(late).stackupOverdue, new RegExp(`read ${STACKUP_DATA.snapshotDate}.*${STACKUP_DATA.reviewBy}.*unverified`));
  assert.match(solve(late, { topology: 'diff_microstrip' }).stackupOverdue, /unverified/);
  const own = { ...STACKUP_DATA.stackups['JLC04161H-3313'], ...STACKUP_DATA.common, id: 'mine' };
  assert.equal(solve(late, { stackup: own }).stackupOverdue, undefined);
});

test('an overdue board check says so in its report without changing its verdict (#373)', () => {
  const run = today => checkBoard({ constraints: {}, today });
  const late = run('2099-01-01');
  assert.match(late.stackupOverdue, /unverified/);
  assert.equal(late.status, run(STACKUP_DATA.reviewBy).status);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'stackup-review-'));
  try {
    writeBoardReports(dir, late);
    for (const name of ['si-report.md', 'si-report.html']) assert.match(fs.readFileSync(path.join(dir, name), 'utf8'), /Stackup review overdue/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
