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
const WIDTH_SYNTH_DRIFT_LIMIT_MM = 0.005;

const BOARD_FIXTURES = [
  'board_good.json',
  'fault_plane_split.json',
  'fault_missing_stitch_via.json',
  'fault_antenna_keepout.json',
  'fault_impedance_out_of_spec.json',
];
const FIXTURE_FILES = ['constraints.json', ...BOARD_FIXTURES];
const SOLVE_REPORT_FILES = ['impedance-table.json', 'impedance-table.md'];
const BOARD_REPORT_FILES = ['si-report.html', 'si-report.json', 'si-report.md'];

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

function hasReportFiles(res, expectedFiles) {
  return (
    res?.pathsRelativeToRunDir === true &&
    Array.isArray(res?.files) &&
    expectedFiles.every(f => res.files.includes(f))
  );
}

function renderImpedanceRequirementsTable({
  packJson,
  st,
  ref50,
  ref90,
  rfRef,
  usbRef,
  rfSyn,
  usbSyn,
  goodBoard,
  constraints,
}) {
  const usbGoodW = goodBoard.traces?.find(t => t.net === 'USB_DP')?.widthMm;
  const rfGoodW = goodBoard.traces?.find(t => t.net === 'RF_50')?.widthMm;
  const rfRule = constraints?.nets?.find(n => n.name === 'RF_ANT');
  const usbRule = constraints?.nets?.find(n => n.name === 'USB_FS');
  const rfTol = rfRule?.tolerancePct ?? 10;
  const usbTol = usbRule?.tolerancePct ?? 10;
  const rfTarget = rfRule?.targetOhm ?? 50;
  const usbTarget = usbRule?.targetOhm ?? 90;
  const rfLo = Number((rfTarget * (1 - rfTol / 100)).toFixed(1));
  const rfHi = Number((rfTarget * (1 + rfTol / 100)).toFixed(1));
  const usbLo = Number((usbTarget * (1 - usbTol / 100)).toFixed(1));
  const usbHi = Number((usbTarget * (1 + usbTol / 100)).toFixed(1));
  const stitchMm = constraints?.maxStitchViaDistanceMm ?? '?';
  const stitchLocked = constraints?.stitchViaThresholdLocked === true;
  const ko = constraints?.antennaKeepouts?.[0];
  const koDesc = ko ? `\`${ko.name}\` \`[${ko.minX}..${ko.maxX}, ${ko.minY}..${ko.maxY}] mm\`` : 'missing';
  const lines = [
    '# Case 6 Controlled-Impedance Requirements Table',
    '',
    `- **Locked Stackup**: \`${STACKUP_ID}\` (JLCPCB 4-layer 1.6 mm, snapshot \`${packJson.snapshotDate ?? 'missing'}\`)`,
    `- **Layer Roles**: \`${Array.isArray(st?.layerRoles) ? st.layerRoles.join(' / ') : 'unknown'}\``,
    `- **L1–L2 Dielectric**: pressed \`${st?.pressedDielectricMm ?? '?'} mm\` (\`${st?.pressedDielectricMil ?? '?'} mil\`, \`${st?.prepregType ?? '?'}\`, Dk \`${st?.prepregDk ?? '?'}\`)`,
    `- **Copper / Solder Mask**: outer \`${packJson.common?.outerCopperMm ?? '?'} mm\` (1 oz), inner \`${packJson.common?.innerCopperMm ?? '?'} mm\` (0.5 oz), mask Dk \`${packJson.common?.solderMask?.erMask ?? '?'}\``,
    '',
    '## Impedance Targets & 2D FVM (`signoff`) Synthesis',
    '',
    '| Net / Pair | Topology | Target (Tolerance) | Spacing | JLCPCB Ref W → 2D FVM | 2D FVM Synth W → Z | Board Baseline W | Provenance |',
    '| --- | --- | --- | --- | --- | --- | --- | --- |',
    `| \`RF_ANT\` (\`RF_50\`) | \`microstrip\` | ${rfTarget} Ω ±${rfTol}% (${rfLo}–${rfHi} Ω) | — | ${ref50 ? `${ref50.widthMm} mm (${ref50.widthMil} mil) → ${rfRef?.z0Ohm ?? '?'} Ω` : 'missing'} | ${rfSyn ? `${rfSyn.widthMm} mm (${rfSyn.widthMil} mil) → ${rfSyn.z0Ohm} Ω` : 'missing'} | ${rfGoodW ?? '?'} mm | ESP32-S3 HDG / \`tool\` |`,
    `| \`USB_FS\` (\`USB_DP\`/\`USB_DM\`) | \`diff_microstrip\` | ${usbTarget} Ω ±${usbTol}% (${usbLo}–${usbHi} Ω) | ${ref90?.spacingMm ?? '?'} mm (${ref90?.spacingMil ?? '?'} mil) | ${ref90 ? `${ref90.widthMm} mm (${ref90.widthMil} mil) → ${usbRef?.zDiffOhm ?? '?'} Ω` : 'missing'} | ${usbSyn ? `${usbSyn.widthMm} mm (${usbSyn.widthMil} mil) → ${usbSyn.zDiffOhm} Ω` : 'missing'} | ${usbGoodW ?? '?'} mm | USB 2.0 §7.1.1.3 / \`tool\` |`,
    '',
    '## Multilayer Return-Path, Keepout & Fab Calibration Policy',
    '',
    '- **Reference Plane Continuity (`SI-000` / `SI-001`, `P0`)**: High-speed traces stay on outer signal layers (`L1`/`L4`) over unbroken `L2`/`L3` GND planes.',
    `- **Layer-Transition Stitching GND Via (\`SI-002\`, \`${stitchLocked ? 'P0' : 'P1'}\` ${stitchLocked ? 'locked' : 'advisory'})**: \`${stitchMm} mm\` limit is explicitly marked \`thresholdStatus: "${stitchLocked ? 'locked' : 'provisional'}"\` / \`thresholdEvidenceSource: "${stitchLocked ? 'user' : 'unverified'}"\` (${stitchLocked ? 'user-locked gate' : 'not a `P0` release gate until backed by an approved spec or user lock'}).`,
    `- **Antenna Keepout (\`SI-003\`, \`P0\`)**: ${koDesc} must remain copper-free across \`L1–L4\` (ESP32-S3 HDG).`,
    '- **Fab TDR Coupon Backfill (`SI-005`, `unverified` offline)**: Final trace widths must be confirmed on the fab impedance sheet and calibrated via returned TDR coupon measurements (`measurement` provenance).',
    '',
  ];
  return `${lines.join('\n')}\n`;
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

  // 1. Stackup pack read + 2D FVM signoff solve, width synthesis & fixture lock consistency
  const packRes = unwrapToolResult(
    await host.callTool('pack_read', { pluginId: PACK_PLUGIN_ID, path: 'jlcpcb-4layer-stackups.json' }),
    'pack_read(jlcpcb-4layer-stackups.json)',
  );
  const packJson = JSON.parse(packRes.content);
  const st = packJson.stackups?.[STACKUP_ID];
  const ref50 = st?.referencePoints?.find(r => r.topology === 'microstrip' && r.targetOhm === 50);
  const ref90 = st?.referencePoints?.find(r => r.topology === 'diff_microstrip' && r.targetOhm === 90);

  const callSolve = async (args, label) =>
    unwrapToolResult(await host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', args), label);

  const [rfRef, usbRef, rfSyn, usbSyn] = await Promise.all([
    Number.isFinite(ref50?.widthMm) && ref50.widthMm > 0
      ? callSolve({ stackupId: STACKUP_ID, topology: 'microstrip', widthMm: ref50.widthMm, mode: 'signoff' }, 'imp_solve(rfRef)')
      : Promise.resolve(null),
    Number.isFinite(ref90?.widthMm) && ref90.widthMm > 0 && Number.isFinite(ref90?.spacingMm) && ref90.spacingMm > 0
      ? callSolve(
          {
            stackupId: STACKUP_ID,
            topology: 'diff_microstrip',
            widthMm: ref90.widthMm,
            spacingMm: ref90.spacingMm,
            mode: 'signoff',
          },
          'imp_solve(usbRef)',
        )
      : Promise.resolve(null),
    callSolve({ stackupId: STACKUP_ID, topology: 'microstrip', targetOhm: 50, mode: 'signoff' }, 'imp_solve(rfSyn)'),
    callSolve(
      {
        stackupId: STACKUP_ID,
        topology: 'diff_microstrip',
        targetOhm: 90,
        spacingMm: ref90?.spacingMm ?? 0.127,
        mode: 'signoff',
      },
      'imp_solve(usbSyn)',
    ),
  ]);

  const stackupIssues = [];
  const expectedPackSha = ctx.plugins.get(PACK_PLUGIN_ID)?.contentSha256;
  if (!expectedPackSha || !/^[0-9a-f]{64}$/.test(expectedPackSha) || packRes.contentSha256 !== expectedPackSha) {
    stackupIssues.push('pack contentSha256 invalid or mismatch');
  }
  if (packJson.snapshotDate !== EXPECTED_SNAPSHOT_DATE) stackupIssues.push(`snapshotDate=${packJson.snapshotDate}`);
  if (!st || st.pressedDielectricMm !== 0.0994 || packJson.common?.outerCopperMm !== 0.035) {
    stackupIssues.push('JLC04161H-3313 dielectric/copper mismatch');
  }
  if (!ref50 || ref50.widthMm !== 0.15088) stackupIssues.push('50 Ohm JLCPCB ref mismatch');
  if (!ref90 || ref90.widthMm !== 0.12344 || ref90.spacingMm !== 0.127) stackupIssues.push('90 Ohm JLCPCB ref mismatch');

  for (const [label, res] of [
    ['rfRef', rfRef],
    ['usbRef', usbRef],
    ['rfSyn', rfSyn],
    ['usbSyn', usbSyn],
  ]) {
    if (!res) {
      stackupIssues.push(`${label} missing`);
      continue;
    }
    if (res.snapshotDate !== EXPECTED_SNAPSHOT_DATE) stackupIssues.push(`${label} snapshotDate=${res.snapshotDate}`);
    if (!hasReportFiles(res, SOLVE_REPORT_FILES)) stackupIssues.push(`${label} missing run-dir report files`);
  }

  if (rfRef && Math.abs(rfRef.z0Ohm - 50) / 50 > 0.05) stackupIssues.push(`ref 50Ω=${rfRef.z0Ohm}Ω (>5%)`);
  if (usbRef && Math.abs(usbRef.zDiffOhm - 90) / 90 > 0.05) stackupIssues.push(`ref 90Ω=${usbRef.zDiffOhm}Ω (>5%)`);
  if (!rfSyn?.converged || Math.abs(rfSyn.z0Ohm - 50) > 0.5) stackupIssues.push(`synth 50Ω=${rfSyn?.z0Ohm}Ω`);
  if (!usbSyn?.converged || Math.abs(usbSyn.zDiffOhm - 90) > 0.5) stackupIssues.push(`synth 90Ω=${usbSyn?.zDiffOhm}Ω`);

  // Verify constraints do not hardcode widthMm (SI-004 must evaluate real pcbGeometry trace widths),
  // every board fixture locks the exact same stackupId, and board_good widths match imp_solve synthesis.
  const constraints = ctx.readFixtureJson('fixtures/constraints.json');
  if (!Array.isArray(constraints.nets) || constraints.nets.some(n => n.widthMm != null)) {
    stackupIssues.push('constraints.nets must not hardcode widthMm');
  }
  const boardFixtures = Object.fromEntries(BOARD_FIXTURES.map(name => [name, ctx.readFixtureJson(`fixtures/${name}`)]));
  for (const [name, board] of Object.entries(boardFixtures)) {
    if (board.stackupId !== STACKUP_ID) stackupIssues.push(`${name} stackupId=${board.stackupId}`);
  }
  const goodBoard = boardFixtures['board_good.json'];
  const usbGoodTraces = (goodBoard.traces ?? []).filter(t => t.net === 'USB_DP' || t.net === 'USB_DM');
  const rfGoodTraces = (goodBoard.traces ?? []).filter(t => t.net === 'RF_50');
  if (usbGoodTraces.length === 0) {
    stackupIssues.push('board_good missing USB traces');
  } else if (usbSyn && usbGoodTraces.some(t => Math.abs(Number(t.widthMm) - usbSyn.widthMm) > WIDTH_SYNTH_DRIFT_LIMIT_MM)) {
    stackupIssues.push(`board_good USB width drifts from synth ${usbSyn.widthMm}mm`);
  }
  if (rfGoodTraces.length === 0) {
    stackupIssues.push('board_good missing RF_50 trace');
  } else if (rfSyn && rfGoodTraces.some(t => Math.abs(Number(t.widthMm) - rfSyn.widthMm) > WIDTH_SYNTH_DRIFT_LIMIT_MM)) {
    stackupIssues.push(`board_good RF_50 width drifts from synth ${rfSyn.widthMm}mm`);
  }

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
  const tableEv = ctx.writeEvidence(
    'impedance-requirements-table.md',
    renderImpedanceRequirementsTable({ packJson, st, ref50, ref90, rfRef, usbRef, rfSyn, usbSyn, goodBoard, constraints }),
  );

  const checks = [
    {
      id: '06-stackup-pack-and-solve',
      title: 'Locked JLC04161H-3313 stackup pack and 2D FVM 50 Ω / 90 Ω solve',
      expected: `3313(${EXPECTED_SNAPSHOT_DATE}) ref±5%, synth±0.5Ω`,
      actual:
        stackupIssues.length === 0
          ? `ref ${rfRef.z0Ohm}/${usbRef.zDiffOhm}Ω; syn ${rfSyn.z0Ohm}/${usbSyn.zDiffOhm}Ω`
          : `issues: ${stackupIssues.join('; ')}`,
      status: stackupIssues.length === 0 ? 'pass' : 'fail',
      source: 'tool',
      evidence: [stackupEv, tableEv],
    },
  ];

  const runCheck = async (fixtureName, label) => {
    const res = unwrapToolResult(
      await host.callPlugin(IMP_PLUGIN_ID, 'imp_check_board', {
        stackupId: STACKUP_ID,
        constraints: projectFile('constraints.json'),
        pcbGeometry: projectFile(fixtureName),
        mode: 'signoff',
      }),
      `imp_check_board(${label})`,
    );
    const commonIssues = [];
    if (res.stackupId !== STACKUP_ID) commonIssues.push(`stackupId=${res.stackupId}`);
    if (!hasReportFiles(res, BOARD_REPORT_FILES)) commonIssues.push('missing run-dir si-report files');
    if (res.findingCount !== res.findings.length) {
      commonIssues.push(`findingCount=${res.findingCount}!=findings=${res.findings.length}`);
    }
    if (res.skippedChecks.length !== 0) {
      commonIssues.push(`skipped=${res.skippedChecks.map(s => s.checkId).join(',')}`);
    }
    if (ctx.treeHash(project) !== treeBefore) {
      commonIssues.push('project modified by read-only check');
    }
    return { res, commonIssues };
  };

  // 2. Good board baseline: 0 findings, 0 skippedChecks, 2/2 passing impedance evaluations, project read-only
  const { res: goodRes, commonIssues: goodCommon } = await runCheck('board_good.json', 'board_good');
  const goodEv = ctx.writeEvidence('good-board-report.json', goodRes);
  const goodIssues = [...goodCommon];
  if (goodRes.status !== 'pass') goodIssues.push(`status=${goodRes.status}`);
  if (goodRes.findings.length !== 0 || goodRes.counts?.P0 !== 0 || goodRes.counts?.P1 !== 0) {
    goodIssues.push(`findings=${goodRes.findings.map(f => f.ruleId).join(',')}`);
  }
  const goodEvalLabels = new Set(goodRes.impedanceEvaluations.map(e => e.label));
  if (
    goodRes.impedanceEvaluations.length !== 2 ||
    !goodEvalLabels.has('USB_FS') ||
    !goodEvalLabels.has('RF_ANT') ||
    !goodRes.impedanceEvaluations.every(e => e.pass === true && e.evidenceSource === 'tool')
  ) {
    goodIssues.push('expected 2 passing tool evaluations (USB_FS, RF_ANT)');
  }
  const goodUsb = goodRes.impedanceEvaluations.find(e => e.label === 'USB_FS');
  const goodRf = goodRes.impedanceEvaluations.find(e => e.label === 'RF_ANT');

  checks.push({
    id: '06-good-board-zero-false-positives',
    title: 'Good 4-layer ESP32-S3 board baseline passes with 0 findings and 0 skipped checks',
    expected: 'pass, 0 findings/skipped, tree intact',
    actual:
      goodIssues.length === 0
        ? `pass, 0/0, USB ${goodUsb.actualOhm}Ω, RF ${goodRf.actualOhm}Ω`
        : goodIssues.join('; '),
    status: goodIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [goodEv],
  });

  // 3. Fault 1: L2 GND plane split beneath USB differential pair -> exactly 1 P0 SI-001 finding naming both nets
  const { res: splitRes, commonIssues: splitCommon } = await runCheck('fault_plane_split.json', 'fault_plane_split');
  const splitEv = ctx.writeEvidence('fault-plane-split.json', splitRes);
  const si001 = splitRes.findings.filter(f => f.ruleId === 'SI-001');
  const splitNets = new Set(si001.flatMap(f => (f.gaps ?? []).map(gap => gap.net)));
  const splitIssues = [...splitCommon];
  if (splitRes.status !== 'fail') splitIssues.push(`status=${splitRes.status}`);
  if (splitRes.findings.length !== 1) {
    splitIssues.push(`totalFindings=${splitRes.findings.length}(${splitRes.findings.map(f => f.ruleId).join(',')})`);
  }
  if (
    si001.length !== 1 ||
    splitRes.counts?.P0 !== 1 ||
    splitRes.counts?.P1 !== 0 ||
    !si001.every(f => f.severity === 'P0' && f.evidenceSource === 'tool' && f.refLayer === 'L2') ||
    splitNets.size !== 2 ||
    !splitNets.has('USB_DP') ||
    !splitNets.has('USB_DM')
  ) {
    splitIssues.push(`SI-001=${si001.length}(${[...splitNets].sort().join(',')})`);
  }

  checks.push({
    id: '06-fault-plane-split',
    title: 'Fault injection: L2 GND plane split caught by SI-001 (P0)',
    expected: '1 P0 SI-001 only (USB_DP, USB_DM)',
    actual:
      splitIssues.length === 0
        ? `1 P0 SI-001 (${[...splitNets].sort().join(',')}), extra=0`
        : splitIssues.join('; '),
    status: splitIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [splitEv],
  });

  // 4. Fault 2: Missing nearby GND stitching via -> exact 2 P1 SI-002 findings (provisional 1.5 mm, P0=0 non-gating)
  const { res: stitchRes, commonIssues: stitchCommon } = await runCheck(
    'fault_missing_stitch_via.json',
    'fault_missing_stitch_via',
  );
  const stitchEv = ctx.writeEvidence('fault-stitching-via.json', stitchRes);
  const si002 = stitchRes.findings.filter(f => f.ruleId === 'SI-002');
  const stitchNets = new Set(si002.map(f => f.net));
  const stitchIssues = [...stitchCommon];
  if (stitchRes.status !== 'fail') stitchIssues.push(`status=${stitchRes.status}`);
  if (stitchRes.findings.length !== 2) {
    stitchIssues.push(`totalFindings=${stitchRes.findings.length}(${stitchRes.findings.map(f => f.ruleId).join(',')})`);
  }
  if (
    si002.length !== 2 ||
    stitchRes.counts?.P0 !== 0 ||
    stitchRes.counts?.P1 !== 2 ||
    !stitchNets.has('USB_DP') ||
    !stitchNets.has('USB_DM') ||
    !si002.every(
      f =>
        f.severity === 'P1' &&
        f.evidenceSource === 'tool' &&
        f.thresholdStatus === 'provisional' &&
        f.thresholdEvidenceSource === 'unverified' &&
        f.thresholdMm === 1.5 &&
        f.measuredDistanceMm > 1.5,
    )
  ) {
    stitchIssues.push(`SI-002=${si002.length} P0=${stitchRes.counts?.P0} P1=${stitchRes.counts?.P1}`);
  }

  checks.push({
    id: '06-fault-stitching-via',
    title: 'Fault injection: missing stitching GND via caught by SI-002 (P1 provisional advisory, P0=0)',
    expected: '2 P1 SI-002 only (provisional 1.5mm)',
    actual:
      stitchIssues.length === 0
        ? `2 P1 SI-002 (P0=0, prov 1.5mm, ${si002[0].measuredDistanceMm.toFixed(2)}mm)`
        : stitchIssues.join('; '),
    status: stitchIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [stitchEv],
  });

  // 5. Fault 3: L3 copper pour intruding into ESP32-S3 antenna keepout -> exact 1 P0 SI-003 on L3 only
  const { res: antRes, commonIssues: antCommon } = await runCheck(
    'fault_antenna_keepout.json',
    'fault_antenna_keepout',
  );
  const antEv = ctx.writeEvidence('fault-antenna-keepout.json', antRes);
  const si003 = antRes.findings.filter(f => f.ruleId === 'SI-003');
  const antIssues = [...antCommon];
  if (antRes.status !== 'fail') antIssues.push(`status=${antRes.status}`);
  if (antRes.findings.length !== 1) {
    antIssues.push(`totalFindings=${antRes.findings.length}(${antRes.findings.map(f => f.ruleId).join(',')})`);
  }
  if (
    si003.length !== 1 ||
    antRes.counts?.P0 !== 1 ||
    antRes.counts?.P1 !== 0 ||
    si003[0].severity !== 'P0' ||
    si003[0].evidenceSource !== 'tool' ||
    si003[0].keepout !== 'ESP32S3_ANT' ||
    !Array.isArray(si003[0].layers) ||
    si003[0].layers.length !== 1 ||
    si003[0].layers[0] !== 'L3'
  ) {
    antIssues.push(
      si003.length > 0
        ? `SI-003=${si003.length} keepout=${si003[0].keepout} layers=${JSON.stringify(si003[0].layers)}`
        : 'SI-003=0',
    );
  }

  checks.push({
    id: '06-fault-antenna-keepout',
    title: 'Fault injection: L3 antenna keepout copper intrusion caught by SI-003 (P0)',
    expected: '1 P0 SI-003 only (ESP32S3_ANT: L3)',
    actual:
      antIssues.length === 0
        ? `1 P0 SI-003 (${si003[0].keepout}: ${si003[0].layers[0]}), extra=0`
        : antIssues.join('; '),
    status: antIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [antEv],
  });

  // 6. Fault 4: Out-of-spec trace widths (> ±10% on USB_FS & RF_ANT) -> exact 2 P0 SI-004 findings
  const { res: impRes, commonIssues: impCommon } = await runCheck(
    'fault_impedance_out_of_spec.json',
    'fault_impedance_out_of_spec',
  );
  const impEv = ctx.writeEvidence('fault-impedance-out-of-spec.json', impRes);
  const si004 = impRes.findings.filter(f => f.ruleId === 'SI-004');
  const impLabels = new Set(si004.map(f => f.label));
  const impIssues = [...impCommon];
  if (impRes.status !== 'fail') impIssues.push(`status=${impRes.status}`);
  if (impRes.findings.length !== 2) {
    impIssues.push(`totalFindings=${impRes.findings.length}(${impRes.findings.map(f => f.ruleId).join(',')})`);
  }
  if (
    si004.length !== 2 ||
    impRes.counts?.P0 !== 2 ||
    impRes.counts?.P1 !== 0 ||
    !si004.every(f => f.severity === 'P0' && f.evidenceSource === 'tool' && Math.abs(f.errorPct) > 10) ||
    !impLabels.has('USB_FS') ||
    !impLabels.has('RF_ANT') ||
    impRes.impedanceEvaluations.length !== 2 ||
    !impRes.impedanceEvaluations.every(e => e.pass === false)
  ) {
    impIssues.push(`SI-004=${si004.length}(${si004.map(f => `${f.label}:${f.actualOhm}Ω`).join(',')})`);
  }
  const badUsb = si004.find(f => f.label === 'USB_FS');
  const badRf = si004.find(f => f.label === 'RF_ANT');

  checks.push({
    id: '06-fault-impedance-out-of-spec',
    title: 'Fault injection: out-of-spec trace widths caught by SI-004 (P0)',
    expected: '2 P0 SI-004 only (>±10% USB & RF)',
    actual:
      impIssues.length === 0
        ? `2 P0 SI-004 (USB ${badUsb.actualOhm}Ω, RF ${badRf.actualOhm}Ω)`
        : impIssues.join('; '),
    status: impIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [impEv],
  });

  // 7. Fab TDR coupon backfill (SI-005): explicitly unverified offline across all board checks
  const allBoardRuns = [goodRes, splitRes, stitchRes, antRes, impRes];
  const unexpectedCoupons = allBoardRuns.reduce(
    (sum, r) => sum + (Array.isArray(r.couponCalibrations) ? r.couponCalibrations.length : 0),
    0,
  );
  checks.push({
    id: '06-fab-coupon-tdr-backfill',
    title: 'Fab TDR impedance coupon measurement backfill (SI-005)',
    expected: 'Fab TDR coupon backfill (measurement)',
    actual:
      unexpectedCoupons > 0
        ? `unexpected offline couponCalibrations=${unexpectedCoupons}`
        : 'no fab TDR report',
    status: unexpectedCoupons > 0 ? 'fail' : 'unverified',
    source: 'unverified',
    evidence: [goodEv, tableEv],
    ...(unexpectedCoupons > 0
      ? {}
      : {
          reason:
            'Physical JLCPCB 4-layer prototype fabrication and returned TDR impedance coupon report are required to verify SI-005 with measurement provenance.',
        }),
  });

  return checks;
}
