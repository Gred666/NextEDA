// Case 6: ESP32-S3 + USB-C 4-layer controlled impedance & multilayer SI checks (#301).
// Drives the real nexteda-host over MCP (pack_read on nexteda.pack-stackup-jlcpcb + pinned
// nexteda.impedance-check imp_solve & imp_check_board) against locked stackup JLC04161H-3313.
import path from 'node:path';

export const id = '06-esp32s3-usb-4layer';
export const title = 'ESP32-S3 + USB 4-layer controlled impedance (JLC04161H-3313)';

const STACKUP_ID = 'JLC04161H-3313';
const EXPECTED_SNAPSHOT_DATE = '2026-12-20';
const PACK_PLUGIN_ID = 'nexteda.pack-stackup-jlcpcb';
const IMP_PLUGIN_ID = 'nexteda.impedance-check';

const FIXTURE_FILES = [
  'constraints.json',
  'board_good.json',
  'fault_plane_split.json',
  'fault_missing_stitch_via.json',
  'fault_antenna_keepout.json',
  'fault_impedance_out_of_spec.json',
];

function unwrapToolResult(res, label) {
  if (!res) throw new Error(`${label} returned empty response`);
  if (res.isError === true) {
    const text = res.content?.map(c => c.text ?? '').join(' ') || JSON.stringify(res);
    throw new Error(`${label} failed: ${text}`);
  }
  if (res.structuredContent && typeof res.structuredContent === 'object') {
    return res.structuredContent;
  }
  const text = res.content?.find(c => c.type === 'text')?.text;
  if (!text) throw new Error(`${label} returned no text or structuredContent`);
  return JSON.parse(text);
}

export async function offline(ctx) {
  const seed = {};
  for (const name of FIXTURE_FILES) {
    seed[`hardware/${name}`] = ctx.fixturePath(`fixtures/${name}`);
  }

  const { host, project } = await ctx.startHost({
    seed,
    pin: [IMP_PLUGIN_ID],
  });
  const treeBefore = ctx.treeHash(project);
  const projectFile = name => path.join(project, 'hardware', name);

  // 1. Stackup pack read + 2D FVM signoff solve & width synthesis consistency
  const packRes = unwrapToolResult(
    await host.callTool('pack_read', { pluginId: PACK_PLUGIN_ID, path: 'jlcpcb-4layer-stackups.json' }),
    'pack_read(jlcpcb-4layer-stackups.json)',
  );
  const packJson = JSON.parse(packRes.content);
  const st = packJson.stackups?.[STACKUP_ID];
  const ref50 = st?.referencePoints?.find(r => r.topology === 'microstrip' && r.targetOhm === 50);
  const ref90 = st?.referencePoints?.find(r => r.topology === 'diff_microstrip' && r.targetOhm === 90);

  const [rfRef, usbRef, rfSyn, usbSyn] = await Promise.all([
    host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', {
      stackupId: STACKUP_ID,
      topology: 'microstrip',
      widthMm: ref50.widthMm,
      mode: 'signoff',
    }),
    host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', {
      stackupId: STACKUP_ID,
      topology: 'diff_microstrip',
      widthMm: ref90.widthMm,
      spacingMm: ref90.spacingMm,
      mode: 'signoff',
    }),
    host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', {
      stackupId: STACKUP_ID,
      topology: 'microstrip',
      targetOhm: 50,
      mode: 'signoff',
    }),
    host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', {
      stackupId: STACKUP_ID,
      topology: 'diff_microstrip',
      targetOhm: 90,
      spacingMm: ref90.spacingMm,
      mode: 'signoff',
    }),
  ]).then(results => results.map((r, i) => unwrapToolResult(r, `imp_solve[${i}]`)));

  const stackupIssues = [];
  const expectedPackSha = ctx.plugins.get(PACK_PLUGIN_ID)?.contentSha256;
  if (packRes.contentSha256 !== expectedPackSha) stackupIssues.push('pack contentSha256 mismatch');
  if (packJson.snapshotDate !== EXPECTED_SNAPSHOT_DATE) stackupIssues.push(`snapshotDate=${packJson.snapshotDate}`);
  if (!st || st.pressedDielectricMm !== 0.0994 || packJson.common?.outerCopperMm !== 0.035) {
    stackupIssues.push('JLC04161H-3313 dielectric/copper mismatch');
  }
  if (!ref50 || ref50.widthMm !== 0.15088) stackupIssues.push('50 Ohm JLCPCB ref mismatch');
  if (!ref90 || ref90.widthMm !== 0.12344 || ref90.spacingMm !== 0.127) stackupIssues.push('90 Ohm JLCPCB ref mismatch');
  if (rfRef.snapshotDate !== EXPECTED_SNAPSHOT_DATE || usbRef.snapshotDate !== EXPECTED_SNAPSHOT_DATE) {
    stackupIssues.push('imp_solve snapshotDate drift');
  }
  if (Math.abs(rfRef.z0Ohm - 50) / 50 > 0.05) stackupIssues.push(`ref 50 Ohm solved ${rfRef.z0Ohm} Ohm (>5%)`);
  if (Math.abs(usbRef.zDiffOhm - 90) / 90 > 0.05) stackupIssues.push(`ref 90 Ohm solved ${usbRef.zDiffOhm} Ohm (>5%)`);
  if (!rfSyn.converged || Math.abs(rfSyn.z0Ohm - 50) > 0.5) stackupIssues.push(`50 Ohm synth=${rfSyn.z0Ohm} Ohm`);
  if (!usbSyn.converged || Math.abs(usbSyn.zDiffOhm - 90) > 0.5) stackupIssues.push(`90 Ohm synth=${usbSyn.zDiffOhm} Ohm`);

  const goodBoardFixture = ctx.readFixtureJson('fixtures/board_good.json');
  if (goodBoardFixture.stackupId !== STACKUP_ID) stackupIssues.push(`board_good stackupId=${goodBoardFixture.stackupId}`);

  const stackupEv = ctx.writeEvidence('stackup-and-solve.json', {
    stackupId: STACKUP_ID,
    snapshotDate: packJson.snapshotDate,
    packContentSha256: packRes.contentSha256,
    ref50,
    ref90,
    rfRef,
    usbRef,
    rfSyn,
    usbSyn,
  });

  const checks = [
    {
      id: '06-stackup-pack-and-solve',
      title: 'Locked JLC04161H-3313 stackup pack and 2D FVM 50 Ω / 90 Ω solve',
      expected: `JLC04161H-3313 (${EXPECTED_SNAPSHOT_DATE}), ref within ±5%, synth within ±0.5 Ω`,
      actual:
        stackupIssues.length === 0
          ? `ref 50Ω=${rfRef.z0Ohm}Ω, ref 90Ω=${usbRef.zDiffOhm}Ω; synth 50Ω=${rfSyn.z0Ohm}Ω (W=${rfSyn.widthMm}mm), 90Ω=${usbSyn.zDiffOhm}Ω (W=${usbSyn.widthMm}mm)`
          : `issues: ${stackupIssues.join('; ')}`,
      status: stackupIssues.length === 0 ? 'pass' : 'fail',
      source: 'tool',
      evidence: [stackupEv],
    },
  ];

  const runCheck = async (fixtureName, label) =>
    unwrapToolResult(
      await host.callPlugin(IMP_PLUGIN_ID, 'imp_check_board', {
        stackupId: STACKUP_ID,
        constraints: projectFile('constraints.json'),
        pcbGeometry: projectFile(fixtureName),
        mode: 'signoff',
      }),
      `imp_check_board(${label})`,
    );

  // 2. Good board baseline: 0 findings, 0 skippedChecks, read-only project untouched
  const goodRes = await runCheck('board_good.json', 'board_good');
  const goodEv = ctx.writeEvidence('good-board-report.json', goodRes);
  const treeAfter = ctx.treeHash(project);
  const goodIssues = [];
  if (goodRes.status !== 'pass') goodIssues.push(`status=${goodRes.status}`);
  if (goodRes.findingCount !== 0 || goodRes.findings.length !== 0) {
    goodIssues.push(`findings=${goodRes.findings.map(f => f.ruleId).join(',')}`);
  }
  if (goodRes.skippedChecks.length !== 0) {
    goodIssues.push(`skipped=${goodRes.skippedChecks.map(s => s.checkId).join(',')}`);
  }
  if (goodRes.impedanceEvaluations.length !== 2 || !goodRes.impedanceEvaluations.every(e => e.pass)) {
    goodIssues.push('expected 2 passing impedance evaluations');
  }
  if (treeAfter !== treeBefore) goodIssues.push('project directory was modified by read-only checks');

  checks.push({
    id: '06-good-board-zero-false-positives',
    title: 'Good 4-layer ESP32-S3 board baseline passes with 0 findings and 0 skipped checks',
    expected: 'status=pass, 0 findings, 0 skippedChecks, 2/2 impedance pass, project unchanged',
    actual:
      goodIssues.length === 0
        ? `status=pass, 0 findings, 0 skipped, evals=${goodRes.impedanceEvaluations.map(e => `${e.label}:${e.actualOhm}Ω`).join(', ')}`
        : goodIssues.join('; '),
    status: goodIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [goodEv],
  });

  // 3. Fault 1: L2 GND plane split beneath USB differential pair -> SI-001 (P0)
  const splitRes = await runCheck('fault_plane_split.json', 'fault_plane_split');
  const splitEv = ctx.writeEvidence('fault-plane-split.json', splitRes);
  const si001 = splitRes.findings.filter(f => f.ruleId === 'SI-001');
  const splitNets = new Set(si001.map(f => f.net));
  const splitOk =
    splitRes.status === 'fail' &&
    si001.length === 2 &&
    si001.every(f => f.severity === 'P0' && f.evidenceSource === 'tool') &&
    splitNets.has('USB_DP') &&
    splitNets.has('USB_DM');

  checks.push({
    id: '06-fault-plane-split',
    title: 'Fault injection: L2 GND plane split caught by SI-001 (P0)',
    expected: 'status=fail, 2 P0 SI-001 findings covering USB_DP and USB_DM',
    actual: `status=${splitRes.status}, SI-001=${si001.length} (${[...splitNets].sort().join(',')}), severities=${[...new Set(si001.map(f => f.severity))].join(',')}`,
    status: splitOk ? 'pass' : 'fail',
    source: 'tool',
    evidence: [splitEv],
  });

  // 4. Fault 2: Missing nearby GND stitching via -> SI-002 (provisional 1.5 mm, unverified threshold source)
  const stitchRes = await runCheck('fault_missing_stitch_via.json', 'fault_missing_stitch_via');
  const stitchEv = ctx.writeEvidence('fault-stitching-via.json', stitchRes);
  const si002 = stitchRes.findings.filter(f => f.ruleId === 'SI-002');
  const stitchOk =
    stitchRes.status === 'fail' &&
    si002.length >= 1 &&
    si002.every(
      f =>
        f.severity === 'P1' &&
        f.thresholdStatus === 'provisional' &&
        f.thresholdEvidenceSource === 'unverified' &&
        f.thresholdMm === 1.5 &&
        f.measuredDistanceMm > 1.5,
    );

  checks.push({
    id: '06-fault-stitching-via',
    title: 'Fault injection: missing stitching GND via caught by SI-002 with provisional threshold',
    expected: 'status=fail, SI-002 (P1), thresholdStatus=provisional, thresholdEvidenceSource=unverified, limit=1.5mm',
    actual:
      si002.length > 0
        ? `status=${stitchRes.status}, SI-002=${si002.length}, threshold=${si002[0].thresholdMm}mm (${si002[0].thresholdStatus}/${si002[0].thresholdEvidenceSource}), dist=${si002[0].measuredDistanceMm}mm`
        : `status=${stitchRes.status}, SI-002=0`,
    status: stitchOk ? 'pass' : 'fail',
    source: 'tool',
    evidence: [stitchEv],
  });

  // 5. Fault 3: L3 copper pour intruding into ESP32-S3 antenna keepout -> SI-003 (P0)
  const antRes = await runCheck('fault_antenna_keepout.json', 'fault_antenna_keepout');
  const antEv = ctx.writeEvidence('fault-antenna-keepout.json', antRes);
  const si003 = antRes.findings.filter(f => f.ruleId === 'SI-003');
  const antOk =
    antRes.status === 'fail' &&
    si003.length === 1 &&
    si003[0].severity === 'P0' &&
    si003[0].keepout === 'ESP32S3_ANT' &&
    Array.isArray(si003[0].layers) &&
    si003[0].layers.includes('L3');

  checks.push({
    id: '06-fault-antenna-keepout',
    title: 'Fault injection: L3 antenna keepout copper intrusion caught by SI-003 (P0)',
    expected: 'status=fail, 1 P0 SI-003 finding on ESP32S3_ANT layer L3',
    actual:
      si003.length > 0
        ? `status=${antRes.status}, SI-003=${si003.length}, keepout=${si003[0].keepout}, layers=${JSON.stringify(si003[0].layers)}`
        : `status=${antRes.status}, SI-003=0`,
    status: antOk ? 'pass' : 'fail',
    source: 'tool',
    evidence: [antEv],
  });

  // 6. Fault 4: Out-of-spec trace widths (> ±10% on USB_FS & RF_ANT) -> SI-004 (P0)
  const impRes = await runCheck('fault_impedance_out_of_spec.json', 'fault_impedance_out_of_spec');
  const impEv = ctx.writeEvidence('fault-impedance-out-of-spec.json', impRes);
  const si004 = impRes.findings.filter(f => f.ruleId === 'SI-004');
  const impLabels = new Set(si004.map(f => f.label));
  const impOk =
    impRes.status === 'fail' &&
    si004.length === 2 &&
    si004.every(f => f.severity === 'P0' && Math.abs(f.errorPct) > 10) &&
    impLabels.has('USB_FS') &&
    impLabels.has('RF_ANT');

  checks.push({
    id: '06-fault-impedance-out-of-spec',
    title: 'Fault injection: out-of-spec trace widths caught by SI-004 (P0)',
    expected: 'status=fail, 2 P0 SI-004 findings (> ±10%) for USB_FS and RF_ANT',
    actual: `status=${impRes.status}, SI-004=${si004.length} (${si004.map(f => `${f.label}:${f.actualOhm}Ω/${f.errorPct}%`).join(', ')})`,
    status: impOk ? 'pass' : 'fail',
    source: 'tool',
    evidence: [impEv],
  });

  // 7. Fab TDR coupon backfill (SI-005): explicitly unverified offline
  const hasUnexpectedCoupons = Array.isArray(goodRes.couponCalibrations) && goodRes.couponCalibrations.length > 0;
  checks.push({
    id: '06-fab-coupon-tdr-backfill',
    title: 'Fab TDR impedance coupon measurement backfill (SI-005)',
    expected: 'JLCPCB ±10% TDR coupon report backfilled via measuredCoupons (measurement provenance)',
    actual: hasUnexpectedCoupons
      ? `unexpected offline couponCalibrations=${goodRes.couponCalibrations.length}`
      : 'no physical fab TDR coupon measurement report available in offline run',
    status: hasUnexpectedCoupons ? 'fail' : 'unverified',
    source: 'unverified',
    evidence: [goodEv],
    ...(hasUnexpectedCoupons
      ? {}
      : {
          reason:
            'Physical JLCPCB 4-layer prototype fabrication and returned TDR impedance coupon report are required to verify SI-005 with measurement provenance.',
        }),
  });

  return checks;
}
