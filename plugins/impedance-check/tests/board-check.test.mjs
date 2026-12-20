import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { checkBoard, PROVISIONAL_STITCH_VIA_MM } from '../lib/board-check.mjs';
import { buildTestZip } from '../lib/gerber-copper.mjs';
import { writeBoardReports } from '../lib/report.mjs';

/** Case 6 ESP32-S3 + USB-C 4-layer good baseline (JLC04161H-3313). */
function makeCase6Baseline(overrides = {}) {
  const constraints = {
    nets: [
      { name: 'USB_FS', nets: ['USB_DP', 'USB_DM'], topology: 'diff_microstrip', targetOhm: 90, widthMm: overrides.usbWidthMm ?? 0.11633, spacingMm: 0.127, tolerancePct: 10 },
      { name: 'RF_ANT', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: overrides.rfWidthMm ?? 0.13767, tolerancePct: 10 },
    ],
    antennaKeepouts: [{ name: 'ESP32S3_ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
    maxStitchViaDistanceMm: overrides.maxStitchViaDistanceMm ?? PROVISIONAL_STITCH_VIA_MM,
    stitchViaThresholdLocked: overrides.stitchViaThresholdLocked ?? false,
  };

  const l2Voids = overrides.l2Split ? [{ minX: 18, minY: 0, maxX: 20, maxY: 30 }] : [];
  const planes = [
    { layer: 'L2', net: 'GND', rect: { minX: 0, minY: 0, maxX: 39, maxY: 30 }, voids: l2Voids },
    { layer: 'L3', net: 'GND', rect: { minX: 0, minY: 0, maxX: overrides.l3AntennaCopper ? 45 : 39, maxY: 30 }, voids: [] },
  ];

  const traces = [
    { net: 'USB_DP', layer: overrides.usbLayer ?? 'L1', x1Mm: 5, y1Mm: 10, x2Mm: 30, y2Mm: 10, widthMm: overrides.usbWidthMm ?? 0.11633 },
    { net: 'USB_DM', layer: overrides.usbLayer ?? 'L1', x1Mm: 5, y1Mm: 10.25, x2Mm: 30, y2Mm: 10.25, widthMm: overrides.usbWidthMm ?? 0.11633 },
    { net: 'RF_50', layer: 'L1', x1Mm: 30, y1Mm: 20, x2Mm: 38, y2Mm: 20, widthMm: overrides.rfWidthMm ?? 0.13767 },
  ];

  const vias = [
    { net: 'USB_DP', xMm: 30, yMm: 10 },
    { net: 'GND', xMm: overrides.missingStitchVia ? 34.2 : 30.8, yMm: 10 },
  ];

  const pcbGeometry = { layerCount: 4, traces, planes, vias, pads: [] };
  return { constraints, pcbGeometry };
}

test('Case 6 ESP32-S3 4-layer baseline passes with 0 findings and 0 skippedChecks', () => {
  const { constraints, pcbGeometry } = makeCase6Baseline();
  const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
  assert.equal(res.status, 'pass', JSON.stringify(res, null, 2));
  assert.equal(res.findings.length, 0);
  assert.equal(res.skippedChecks.length, 0);
  assert.equal(res.impedanceEvaluations.length, 2);
  assert.ok(res.impedanceEvaluations.every(e => e.pass));
});

test('Case 6 all 4 fault variants plus SI-000 plane-layer routing are 100% caught', () => {
  // Fault 1: L2 GND plane split under USB_DP / USB_DM -> SI-001
  {
    const { constraints, pcbGeometry } = makeCase6Baseline({ l2Split: true });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.status, 'fail');
    const si001 = res.findings.filter(f => f.ruleId === 'SI-001');
    assert.equal(si001.length, 2);
    assert.ok(si001.every(f => f.severity === 'P0' && f.evidenceSource === 'tool'));
  }

  // Fault 2: Missing nearby GND stitching via (4.2 mm > 1.5 mm) -> SI-002 with provisional threshold annotation
  {
    const { constraints, pcbGeometry } = makeCase6Baseline({ missingStitchVia: true });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.status, 'fail');
    const si002 = res.findings.filter(f => f.ruleId === 'SI-002');
    assert.equal(si002.length, 1);
    assert.equal(si002[0].thresholdStatus, 'provisional');
    assert.equal(si002[0].thresholdEvidenceSource, 'unverified');
    assert.equal(si002[0].thresholdMm, 1.5);
  }

  // Fault 3: L3 copper pour intruding into ESP32-S3 antenna keepout -> SI-003
  {
    const { constraints, pcbGeometry } = makeCase6Baseline({ l3AntennaCopper: true });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.status, 'fail');
    const si003 = res.findings.filter(f => f.ruleId === 'SI-003');
    assert.equal(si003.length, 1);
    assert.deepEqual(si003[0].layers, ['L3']);
  }

  // Fault 4: Out-of-spec trace width (RF_50 too wide -> ~33 Ohm, > 10% off 50 Ohm) -> SI-004
  {
    const { constraints, pcbGeometry } = makeCase6Baseline({ rfWidthMm: 0.30 });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.status, 'fail');
    const si004 = res.findings.filter(f => f.ruleId === 'SI-004');
    assert.equal(si004.length, 1);
    assert.equal(si004[0].severity, 'P0');
  }

  // Bonus: SI-000 high-speed trace routed on internal reference plane layer L2
  {
    const { constraints, pcbGeometry } = makeCase6Baseline({ usbLayer: 'L2' });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.status, 'fail');
    assert.ok(res.findings.some(f => f.ruleId === 'SI-000'));
  }
});

test('SI-003 catches antenna keepout copper directly from Gerber ZIP G36/G37 regions', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-gerber-'));
  try {
    const l3Intrusion = [
      '%FSLAX36Y36*%',
      '%MOMM*%',
      'G36*',
      'X0Y0D02*',
      'X45000000Y0D01*',
      'X45000000Y30000000D01*',
      'X0Y30000000D01*',
      'X0Y0D01*',
      'G37*',
      'M02*',
    ].join('\n');
    const zipPath = path.join(tmp, 'gerber.zip');
    fs.writeFileSync(zipPath, buildTestZip([['Gerber_InnerLayer2.G2', l3Intrusion]]));

    const res = checkBoard({
      stackupId: 'JLC04161H-3313',
      constraints: {
        nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
        antennaKeepouts: [{ name: 'ESP32S3_ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
      },
      gerberZip: zipPath,
    });
    assert.equal(res.status, 'fail');
    const si003 = res.findings.find(f => f.ruleId === 'SI-003');
    assert.ok(si003, 'expected SI-003 from Gerber ZIP inner layer region');
    assert.deepEqual(si003.layers, ['L3']);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('SI-005 TDR coupon calibration uses measurement provenance and flags out-of-spec coupons', () => {
  const { constraints, pcbGeometry } = makeCase6Baseline();
  const resOk = checkBoard({
    stackupId: 'JLC04161H-3313',
    constraints,
    pcbGeometry,
    measuredCoupons: [{ id: 'TDR-50', topology: 'microstrip', widthMm: 0.13767, measuredOhm: 51.2, targetOhm: 50 }],
  });
  assert.equal(resOk.status, 'pass');
  assert.equal(resOk.couponCalibrations[0].evidenceSource, 'measurement');

  const resBad = checkBoard({
    stackupId: 'JLC04161H-3313',
    constraints,
    pcbGeometry,
    measuredCoupons: [{ id: 'TDR-90', topology: 'diff_microstrip', widthMm: 0.11633, spacingMm: 0.127, measuredOhm: 104.5, targetOhm: 90 }],
  });
  assert.equal(resBad.status, 'fail');
  const si005 = resBad.findings.find(f => f.ruleId === 'SI-005');
  assert.ok(si005);
  assert.equal(si005.evidenceSource, 'measurement');
});

test('missing pcbGeometry degrades honestly to incomplete/unverified and HTML report has zero external links', () => {
  const res = checkBoard({
    stackupId: 'JLC04161H-2116',
    constraints: {
      nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.18771 }],
      antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 50, maxY: 10 }],
    },
    pcbGeometry: null,
  });
  assert.equal(res.status, 'incomplete');
  const skipped = res.skippedChecks.map(s => s.checkId);
  for (const id of ['SI-000', 'SI-001', 'SI-002', 'SI-003']) {
    assert.ok(skipped.includes(id), `expected ${id} in skippedChecks`);
  }
  assert.ok(res.skippedChecks.every(s => s.evidenceSource === 'unverified'));

  const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-report-'));
  try {
    const files = writeBoardReports(runDir, res);
    assert.deepEqual(files, ['si-report.html', 'si-report.json', 'si-report.md']);
    const html = fs.readFileSync(path.join(runDir, 'si-report.html'), 'utf8');
    // Allow only standard SVG namespace URI inside <svg>, forbid any external link/src/href
    assert.doesNotMatch(html, /(?:href|src)\s*=\s*["']https?:/i);
    assert.match(html, /Provenance Notice/);
    assert.match(html, /<svg /);
  } finally {
    fs.rmSync(runDir, { recursive: true, force: true });
  }
});
