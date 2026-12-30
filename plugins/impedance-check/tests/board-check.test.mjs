import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { checkBoard, PROVISIONAL_STITCH_VIA_MM, suggestedEvidence } from '../lib/board-check.mjs';
import { buildTestZip, extractCopperFromGerberZip } from '../lib/gerber-copper.mjs';
import { writeBoardReports, writeSolveReports } from '../lib/report.mjs';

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
    // One split under both traces is one place.
    assert.equal(si001.length, 1);
    assert.equal(si001[0].severity, 'P0');
    assert.equal(si001[0].evidenceSource, 'tool');
    assert.deepEqual(si001[0].gaps, [{ net: 'USB_DM', longestMm: 2, totalMm: 2 }, { net: 'USB_DP', longestMm: 2, totalMm: 2 }]);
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
    // #357: the routing finding rests on that net's traces and the stackup; the rest name nothing.
    const evidence = suggestedEvidence(res.findings);
    const failing = res.findings.filter(f => f.ruleId === 'SI-000' || f.severity === 'P0' || f.severity === 'P1');
    assert.equal(evidence.length, failing.length + 1);
    for (const [i, f] of failing.entries()) {
      assert.equal(evidence[i].verdict, 'fail');
      assert.equal(evidence[i].subject, f.title);
      assert.deepEqual(evidence[i].dependsOn, f.ruleId === 'SI-000' ? [`tracks:net:${f.net}`, 'stackup:board'] : undefined);
    }
    assert.deepEqual(evidence.at(-1), { reference: 'imp_check_board' });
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

test('a board whose only finding is a P2 plane gap passes, and both reports count and show it', () => {
  const { constraints, pcbGeometry } = makeCase6Baseline({ l2Split: true });
  constraints.nets[0].speed = { name: 'usb-full-speed', source: { document: 'the datasheet', page: 1 } };
  const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
  assert.deepEqual([res.status, res.counts], ['pass', { P0: 0, P1: 0, P2: 1, P3: 0 }]);
  const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-p2-'));
  try {
    writeBoardReports(runDir, res);
    for (const name of ['si-report.md', 'si-report.html']) {
      const report = fs.readFileSync(path.join(runDir, name), 'utf8');
      assert.match(report, /P0=0, P1=0, P2=1/, name);
      assert.match(report, /radiated emission has not been verified/, name);
    }
  } finally {
    fs.rmSync(runDir, { recursive: true, force: true });
  }
});

test('gerber-copper ZIP reader rejects bad CRC-32, lying uncompSize, duplicates, symlinks, and path traversal', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-zip-sec-'));
  try {
    const validContent = '%FSLAX36Y36*%\n%MOMM*%\nM02*\n';

    // 1. Corrupt CRC-32
    const badCrcBuf = Buffer.from(buildTestZip([['Top.GTL', validContent]]));
    const cdSigOff = badCrcBuf.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
    badCrcBuf.writeUInt32LE((badCrcBuf.readUInt32LE(cdSigOff + 16) ^ 0xffffffff) >>> 0, cdSigOff + 16);
    const badCrcPath = path.join(tmp, 'bad-crc.zip');
    fs.writeFileSync(badCrcPath, badCrcBuf);
    assert.throws(() => extractCopperFromGerberZip(badCrcPath), /CRC/i);

    // 2. Lying uncompSize
    const lyingBuf = Buffer.from(buildTestZip([['Top.GTL', validContent]]));
    const cdOff2 = lyingBuf.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
    lyingBuf.writeUInt32LE(5, cdOff2 + 24);
    const lyingPath = path.join(tmp, 'lying-size.zip');
    fs.writeFileSync(lyingPath, lyingBuf);
    assert.throws(() => extractCopperFromGerberZip(lyingPath), /uncompressed size mismatch/i);

    // 3. Duplicate normalized entry
    const dupPath = path.join(tmp, 'dup.zip');
    fs.writeFileSync(dupPath, buildTestZip([['./Top.GTL', validContent], ['Top.GTL', validContent]]));
    assert.throws(() => extractCopperFromGerberZip(dupPath), /duplicate/i);

    // 4. Symlink entry
    const symBuf = Buffer.from(buildTestZip([['Top.GTL', validContent]]));
    const cdOff4 = symBuf.indexOf(Buffer.from([0x50, 0x4b, 0x01, 0x02]));
    symBuf.writeUInt32LE((0o120777 << 16) >>> 0, cdOff4 + 38);
    const symPath = path.join(tmp, 'sym.zip');
    fs.writeFileSync(symPath, symBuf);
    assert.throws(() => extractCopperFromGerberZip(symPath), /symlink/i);

    // 5. Path traversal
    const travPath = path.join(tmp, 'trav.zip');
    fs.writeFileSync(travPath, buildTestZip([['../escape.GTL', validContent]]));
    assert.throws(() => extractCopperFromGerberZip(travPath), /traversal/i);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('gerber-copper handles %LPC*% clear polarity, rectangular apertures, G02/G03 arcs, and non-copper FileFunction', () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-gerber-adv-'));
  try {
    // 1. Clear polarity (%LPC*%) and Soldermask FileFunction must NOT trigger SI-003
    const clearOnly = [
      '%FSLAX36Y36*%',
      '%MOMM*%',
      '%LPC*%',
      'G36*',
      'X40000000Y0D02*',
      'X50000000Y0D01*',
      'X50000000Y10000000D01*',
      'X40000000Y10000000D01*',
      'G37*',
      'M02*',
    ].join('\n');
    const solderMaskNamedTop = [
      '%FSLAX36Y36*%',
      '%MOMM*%',
      '%TF.FileFunction,Soldermask,Top*%',
      'G36*',
      'X40000000Y0D02*',
      'X50000000Y0D01*',
      'X50000000Y10000000D01*',
      'G37*',
      'M02*',
    ].join('\n');
    const cleanZip = path.join(tmp, 'clean.zip');
    fs.writeFileSync(cleanZip, buildTestZip([['L2.G1', clearOnly], ['TopLayer_Mask.gbr', solderMaskNamedTop]]));
    const cleanRes = checkBoard({
      stackupId: 'JLC04161H-3313',
      constraints: {
        nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
        antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
      },
      gerberZip: cleanZip,
    });
    assert.equal(cleanRes.findings.filter(f => f.ruleId === 'SI-003').length, 0);

    // 2. Rectangular pad ADD11R,1.0X6.0* centered at (45, -2) reaches y=+1 inside keepout [0..18]
    const rectPadGerber = [
      '%FSLAX36Y36*%',
      '%MOMM*%',
      '%ADD11R,1.0X6.0*%',
      'D11*',
      'X45000000Y-2000000D03*',
      'M02*',
    ].join('\n');
    const rectZip = path.join(tmp, 'rect.zip');
    fs.writeFileSync(rectZip, buildTestZip([['Top.GTL', rectPadGerber]]));
    const rectRes = checkBoard({
      stackupId: 'JLC04161H-3313',
      constraints: {
        nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
        antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
      },
      gerberZip: rectZip,
    });
    assert.equal(rectRes.findings.filter(f => f.ruleId === 'SI-003').length, 1);

    // 3. G02 semicircle from (39, 5) to (39, 15) centered at (39, 10) bows right to x=44 into keepout [40..55]
    const arcGerber = [
      '%FSLAX36Y36*%',
      '%MOMM*%',
      '%ADD10C,0.2*%',
      'D10*',
      'G75*',
      'X39000000Y15000000D02*',
      'G02X39000000Y5000000I0J-5000000D01*',
      'M02*',
    ].join('\n');
    const arcZip = path.join(tmp, 'arc.zip');
    fs.writeFileSync(arcZip, buildTestZip([['Top.GTL', arcGerber]]));
    const arcRes = checkBoard({
      stackupId: 'JLC04161H-3313',
      constraints: {
        nets: [{ name: 'RF_50', net: 'RF_50', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
        antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
      },
      gerberZip: arcZip,
    });
    assert.equal(arcRes.findings.filter(f => f.ruleId === 'SI-003').length, 1);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('board-check rejects NaN/invalid geometry and degrades honestly when net attribution or copper is absent', () => {
  // Invalid keepout bounds
  assert.throws(
    () =>
      checkBoard({
        constraints: { antennaKeepouts: [{ name: 'BAD', minX: 55, maxX: 40, minY: 0, maxY: 10 }] },
        pcbGeometry: { traces: [] },
      }),
    /keepout/i,
  );
  // NaN stitch threshold
  assert.throws(
    () =>
      checkBoard({
        constraints: { maxStitchViaDistanceMm: Number.NaN, nets: [{ net: 'RF', targetOhm: 50, widthMm: 0.14 }] },
        pcbGeometry: { vias: [] },
      }),
    /maxStitchViaDistanceMm/i,
  );
  // NaN trace coordinates
  assert.throws(
    () =>
      checkBoard({
        constraints: { nets: [{ net: 'RF', targetOhm: 50, widthMm: 0.14 }] },
        pcbGeometry: {
          traces: [{ net: 'RF', layer: 'L1', x1Mm: Number.NaN, y1Mm: 0, x2Mm: 10, y2Mm: 0 }],
          planes: [],
        },
      }),
    /coordinate/i,
  );
  // NaN measuredOhm in SI-005
  assert.throws(
    () =>
      checkBoard({
        constraints: { nets: [] },
        measuredCoupons: [{ id: 'TDR-BAD', widthMm: 0.14, measuredOhm: Number.NaN }],
      }),
    /measuredOhm/i,
  );

  // Traces and vias present WITHOUT .net attribution (like current jlceda_read_board vias) -> MUST degrade to unverified!
  const noNets = checkBoard({
    stackupId: 'JLC04161H-3313',
    constraints: {
      nets: [
        { name: 'USB', nets: ['USB_DP', 'USB_DM'], topology: 'diff_microstrip', targetOhm: 90, widthMm: 0.11633 },
      ],
      antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
    },
    pcbGeometry: {
      layerCount: 4,
      traces: [{ layer: 'L1', x1Mm: 0, y1Mm: 0, x2Mm: 10, y2Mm: 0, widthMm: 0.12 }],
      planes: [{ layer: 'L2', net: 'GND', rect: { minX: 0, minY: 0, maxX: 35, maxY: 30 } }],
      vias: [{ xMm: 10, yMm: 10 }],
    },
  });
  assert.equal(noNets.status, 'incomplete');
  const skippedIds = noNets.skippedChecks.map(s => s.checkId);
  assert.ok(skippedIds.includes('SI-000'));
  assert.ok(skippedIds.includes('SI-001'));
  assert.ok(skippedIds.includes('SI-002'));
  assert.ok(skippedIds.includes('SI-004:USB'));

  // Empty pcbGeometry {} with antennaKeepouts -> SI-003 MUST be skipped, not silently pass
  const emptyGeom = checkBoard({
    stackupId: 'JLC04161H-3313',
    constraints: {
      nets: [{ name: 'RF', net: 'RF', topology: 'microstrip', targetOhm: 50, widthMm: 0.13767 }],
      antennaKeepouts: [{ name: 'ANT', minX: 40, minY: 0, maxX: 55, maxY: 18 }],
    },
    pcbGeometry: {},
  });
  assert.equal(emptyGeom.status, 'incomplete');
  assert.ok(emptyGeom.skippedChecks.some(s => s.checkId === 'SI-003'));
});

test('board-check catches narrow splits (<0.25mm), vias in keepout, multi-width segments, and respects plane voids', () => {
  // 1. Narrow 0.12 mm split in L2 under trace -> SI-001 must catch it
  {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    pcbGeometry.planes[0].voids = [{ minX: 18.06, minY: 0, maxX: 18.18, maxY: 30 }];
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.ok(res.findings.some(f => f.ruleId === 'SI-001'), 'expected SI-001 on 0.12 mm narrow split');
  }

  // 2. Via inside antenna keepout -> SI-003 must catch it
  {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    pcbGeometry.vias.push({ net: 'GND', xMm: 45, yMm: 8, outerDiameterMm: 0.6 });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.ok(res.findings.some(f => f.ruleId === 'SI-003'), 'expected SI-003 on via inside keepout');
  }

  // 3. Polygon plane with keepout void & rect plane void covering overlap region -> 0 SI-003 false positives
  {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    pcbGeometry.planes = [
      {
        layer: 'L2',
        net: 'GND',
        rect: { minX: 0, minY: 0, maxX: 45, maxY: 30 },
        voids: [{ rect: { minX: 40, minY: 0, maxX: 45, maxY: 18 } }],
      },
      {
        layer: 'L3',
        net: 'GND',
        polygon: [
          { xMm: 0, yMm: 0 },
          { xMm: 55, yMm: 0 },
          { xMm: 55, yMm: 30 },
          { xMm: 0, yMm: 30 },
        ],
        voids: [{ minX: 40, minY: 0, maxX: 55, maxY: 18 }],
      },
    ];
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.equal(res.findings.filter(f => f.ruleId === 'SI-003').length, 0);
  }

  // 4. Net with 2 segments: segment 0 valid width, segment 1 out-of-spec width -> SI-004 must catch segment 1
  {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    delete constraints.nets[1].widthMm; // derive from traces
    pcbGeometry.traces.push({ net: 'RF_50', layer: 'L1', x1Mm: 20, y1Mm: 20, x2Mm: 30, y2Mm: 20, widthMm: 0.30 });
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    assert.ok(res.findings.some(f => f.ruleId === 'SI-004'), 'expected SI-004 to catch second wide trace segment');
  }
});

test('reports escape Markdown pipes/newlines, render TDR calibrations & suggestions, and include dark-mode offline HTML', () => {
  const { constraints, pcbGeometry } = makeCase6Baseline({ l2Split: true });
  constraints.nets[1].name = 'RF|50\nANT';
  const res = checkBoard({
    stackupId: 'JLC04161H-3313',
    constraints,
    pcbGeometry,
    measuredCoupons: [{ id: 'TDR|50', topology: 'microstrip', widthMm: 0.13767, measuredOhm: 51.0, targetOhm: 50 }],
  });
  const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'imp-rpt-ux-'));
  try {
    writeBoardReports(runDir, res);
    const md = fs.readFileSync(path.join(runDir, 'si-report.md'), 'utf8');
    const html = fs.readFileSync(path.join(runDir, 'si-report.html'), 'utf8');
    assert.match(md, /RF\\\|50 ANT/);
    assert.match(md, /TDR\\\|50/);
    assert.match(md, /Coupon Calibrations/i);
    assert.match(md, /Bridge the split/);
    assert.match(html, /prefers-color-scheme:\s*dark/);
    assert.match(html, /TDR\|50/);
    assert.match(html, /Bridge the split/);
    assert.doesNotMatch(html, /(?:href|src)\s*=\s*["']https?:/i);

    writeSolveReports(runDir, {
      stackupId: 'JLC04161H-3313',
      snapshotDate: '2026-12-20',
      topology: 'cpwg',
      widthMm: 0.14,
      widthMil: 5.512,
      gapMm: 0.1,
      gapMil: 3.937,
      solderMaskEnabled: true,
      mode: 'fast',
      fineStepMm: 0.008,
      grid: '50x46',
      z0Ohm: 47.5,
      z0UncalibratedOhm: 45.24,
      toleranceBandOhm: [42.75, 52.25],
      closedFormRef: { model: 'CPWG', z0Ohm: 49.0 },
      calibrationOffsetPct: 5,
      synthesized: true,
      targetOhm: 47.5,
      converged: true,
      evidenceSource: 'tool',
    });
    const solveMd = fs.readFileSync(path.join(runDir, 'impedance-table.md'), 'utf8');
    assert.match(solveMd, /Gap.*0\.1 mm/);
    assert.match(solveMd, /Calibration.*\+5%/);
    assert.match(solveMd, /Target Impedance.*47\.5/);
  } finally {
    fs.rmSync(runDir, { recursive: true, force: true });
  }
});

test("SI-001 does not count the clearance rings of a trace's own layer transition as a split, but still counts other rings and wide voids (#345)", () => {
  const ring = (cx, cy, r) => ({
    polygon: Array.from({ length: 8 }, (_, i) => ({ xMm: cx + r * Math.cos((i * Math.PI) / 4), yMm: cy + r * Math.sin((i * Math.PI) / 4) })),
  });
  const si001 = (voids, viaNet = 'USB_DP', outerDiameterMm = 0.6, extraVias = [], topology) => {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    if (topology) constraints.nets[0].topology = topology;
    pcbGeometry.vias[0] = { net: viaNet, xMm: 30, yMm: 10, outerDiameterMm };
    pcbGeometry.vias.push(...extraVias);
    pcbGeometry.planes[0].voids = voids;
    const res = checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry });
    return res.findings.filter(f => f.ruleId === 'SI-001').flatMap(f => f.gaps.map(gap => gap.net));
  };
  // USB_DP ends on its own via at (30, 10); the 0.55 mm ring is that via's clearance.
  assert.ok(!si001([ring(30, 10, 0.55)]).includes('USB_DP'));
  // USB_DM (0.25 mm away) runs through the same ring: it is its pair partner's via, part of the pair's own
  // layer transition, so not reported either.
  assert.ok(!si001([ring(30, 10, 0.55)]).includes('USB_DM'));
  // Nets grouped in one rule without a differential topology are not partners: USB_DM is reported again.
  assert.ok(si001([ring(30, 10, 0.55)], 'USB_DP', 0.6, [], 'microstrip').includes('USB_DM'));
  // A slot that starts at the via ring and runs away from it is a split, though part of it is ring-sized.
  assert.ok(si001([{ minX: 29.5, minY: 9.5, maxX: 33, maxY: 10.5 }]).includes('USB_DP'));
  // The same ring around a via of another net counts for both.
  assert.deepEqual(si001([ring(30, 10, 0.55)], 'GND').filter(n => n.startsWith('USB')).sort(), ['USB_DM', 'USB_DP']);
  // One oval antipad shared by the pair's two vias (DM via 0.3 mm on, 0.25 mm across) is the transition too.
  const dmVia = { net: 'USB_DM', xMm: 30.3, yMm: 10.25, outerDiameterMm: 0.6 };
  const shared = { polygon: [...ring(30, 10, 0.55).polygon.slice(2, 7), ...ring(30.3, 10.25, 0.55).polygon.slice(6), ...ring(30.3, 10.25, 0.55).polygon.slice(0, 3)] };
  assert.deepEqual(si001([shared], 'USB_DP', 0.6, [dmVia]).filter(n => n.startsWith('USB')), []);
  // A partner's ring does not cover a net that is not in a differential pair: RF_50 through USB_DP's ring is reported.
  const rf = () => {
    const { constraints, pcbGeometry } = makeCase6Baseline();
    pcbGeometry.vias[0] = { net: 'USB_DP', xMm: 30, yMm: 10, outerDiameterMm: 0.6 };
    pcbGeometry.traces[2] = { ...pcbGeometry.traces[2], x1Mm: 29, y1Mm: 10.1, x2Mm: 31, y2Mm: 10.1 };
    pcbGeometry.planes[0].voids = [ring(30, 10, 0.55)];
    return checkBoard({ stackupId: 'JLC04161H-3313', constraints, pcbGeometry }).findings.filter(f => f.ruleId === 'SI-001').flatMap(f => f.gaps.map(gap => gap.net));
  };
  assert.ok(rf().includes('RF_50'));
  // A void much wider than the via's clearance is a split even if the trace's own via is in it.
  assert.ok(si001([ring(30, 10, 1.5)]).includes('USB_DP'));
  // A small void near the via that does not hold it (like the ring of the pair's other via) is reported.
  assert.ok(si001([ring(29.4, 10, 0.2)]).includes('USB_DP'));
  // A real split away from the via is still reported.
  assert.ok(si001([ring(30, 10, 0.55), { minX: 18, minY: 0, maxX: 20, maxY: 30 }]).includes('USB_DP'));
});

test('only a plane-layer routing finding names its objects (#357)', () => {
  const evidence = suggestedEvidence([
    { ruleId: 'SI-000', title: 'on a plane layer', net: 'USB_DP' },
    { ruleId: 'SI-001', severity: 'P0', title: 'split under the trace', net: 'USB_DP' },
    { ruleId: 'SI-002', severity: 'P2', title: 'no stitching via', net: 'USB_DP' },
    { ruleId: 'SI-000', title: 'no net', net: ' ' },
  ], [{ checkId: 'SI-003', reason: 'no Gerber' }]);
  assert.deepEqual(evidence, [
    {
      subject: 'on a plane layer',
      verdict: 'fail',
      reference: 'imp_check_board SI-000 USB_DP',
      dependsOn: ['tracks:net:USB_DP', 'stackup:board'],
    },
    // Without dependsOn the host lets no "pass" of this run through; an empty list stops only a
    // claim about the whole (#452).
    { subject: 'split under the trace', verdict: 'fail', reference: 'imp_check_board SI-001 USB_DP' },
    { subject: 'no net', verdict: 'fail', reference: 'imp_check_board SI-000' },
    { subject: '没做的检查：SI-003', verdict: 'unverified', reference: 'imp_check_board', dependsOn: [] },
    { reference: 'imp_check_board' },
  ]);
});
