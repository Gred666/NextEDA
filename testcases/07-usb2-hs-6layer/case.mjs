// Case 7: ESP32-P4 USB 2.0 High-Speed 6-layer controlled impedance & multilayer SI checks (#690).
// Drives the real nexteda-host over MCP (pack_read on nexteda.pack-stackup-jlcpcb 6-layer pack +
// pinned nexteda.impedance-check imp_solve & imp_check_board with inline 6-layer stackup JLC06161H-3313).
import path from 'node:path';

export const id = '07-usb2-hs-6layer';
export const title = 'ESP32-P4 USB 2.0 HS 6-layer controlled impedance (JLC06161H-3313)';

const STACKUP_ID = 'JLC06161H-3313';
const EXPECTED_SNAPSHOT_DATE = '2027-01-02';
const PACK_PLUGIN_ID = 'nexteda.pack-stackup-jlcpcb';
const PACK_FILE = 'jlcpcb-6layer-stackups.json';
const IMP_PLUGIN_ID = 'nexteda.impedance-check';
const WIDTH_SYNTH_DRIFT_LIMIT_MM = 0.005;

const BOARD_FIXTURES = [
  'board_good.json',
  'fault_plane_split.json',
  'fault_missing_stitch_via.json',
  'fault_impedance_out_of_spec.json',
  'board_fab_revised.json',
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

function buildInline6LayerStackups(packJson) {
  const st = packJson.stackups?.[STACKUP_ID];
  const common = packJson.common;
  if (!st || !common) return { st: null, outerStackup: null, innerL3Stackup: null };
  const outerStackup = {
    id: st.id,
    layerCount: st.layerCount,
    layerRoles: st.layerRoles,
    pressedDielectricMm: st.pressedDielectricMm,
    nominalPrepregSheetMm: st.nominalPrepregSheetMm,
    prepregDk: st.prepregDk,
    coreThicknessMm: st.coreThicknessMm,
    coreDk: st.coreDk,
    outerCopperMm: common.outerCopperMm,
    innerCopperMm: common.innerCopperMm,
    etchFactorMm: common.etchFactorMm,
    solderMask: common.solderMask,
    snapshotDate: packJson.snapshotDate,
  };
  const innerL3Stackup = {
    ...outerStackup,
    pressedDielectricMm: st.centerDielectric?.pressedDielectricMm,
    upperDielectricMm: st.coreThicknessMm,
    coreDk: st.centerDielectric?.dk,
  };
  return { st, outerStackup, innerL3Stackup };
}

function renderImpedanceRequirementsTable({
  packJson,
  st,
  refL1_50,
  refL1_90,
  refL3_50,
  refL3_90,
  l1Ref50,
  l1Ref90,
  l1Syn90,
  l3Ref50,
  l3Ref90,
  l3Syn90,
  goodBoard,
  fabBoard,
  constraints,
}) {
  const usbGoodW = goodBoard.traces?.find(t => t.net === 'USB_HS_DP')?.widthMm;
  const usbFabW = fabBoard.traces?.find(t => t.net === 'USB_HS_DP')?.widthMm;
  const usbRule = constraints?.nets?.find(n => n.name === 'USB_HS');
  const usbTol = usbRule?.tolerancePct ?? 10;
  const usbTarget = usbRule?.targetOhm ?? 90;
  const usbLo = Number((usbTarget * (1 - usbTol / 100)).toFixed(1));
  const usbHi = Number((usbTarget * (1 + usbTol / 100)).toFixed(1));
  const stitchMm = constraints?.maxStitchViaDistanceMm ?? '?';
  const stitchLocked = constraints?.stitchViaThresholdLocked === true;
  const lines = [
    '# Case 7 Controlled-Impedance Requirements Table (6-Layer USB 2.0 High-Speed)',
    '',
    '- **Target MCU**: `ESP32-P4NRW32X` (QFN104, Chip Rev `v3.x`, Datasheet Pre-release v0.7 §4.2.2.9 p. 75–76)',
    `- **Locked Stackup**: \`${STACKUP_ID}\` (JLCPCB 6-layer 1.6 mm, snapshot \`${packJson.snapshotDate ?? 'missing'}\`, reviewBy \`${packJson.reviewBy ?? 'missing'}\`)`,
    `- **Layer Roles**: \`${Array.isArray(st?.layerRoles) ? st.layerRoles.join(' / ') : 'unknown'}\``,
    `- **Outer L1–L2 / L5–L6 Prepreg**: pressed \`${st?.pressedDielectricMm ?? '?'} mm\` (\`${st?.pressedDielectricMil ?? '?'} mil\`, \`${st?.prepregType ?? '?'}\`, Dk \`${st?.prepregDk ?? '?'}\`)`,
    `- **Inner L3 Stripline Dielectrics**: L3–L4 prepreg \`${st?.centerDielectric?.pressedDielectricMm ?? '?'} mm\` (\`${st?.centerDielectric?.material ?? '?'}\`, Dk \`${st?.centerDielectric?.dk ?? '?'}\`), L2–L3 core \`${st?.coreThicknessMm ?? '?'} mm\` (Dk \`${st?.coreDk ?? '?'}\`)`,
    `- **Copper / Solder Mask**: outer \`${packJson.common?.outerCopperMm ?? '?'} mm\` (1 oz), inner \`${packJson.common?.innerCopperMm ?? '?'} mm\` (0.5 oz), mask Dk \`${packJson.common?.solderMask?.erMask ?? '?'}\``,
    '',
    '## Impedance Targets & 2D FVM (`signoff`) Synthesis',
    '',
    '| Layer / Net | Topology | Target (Tolerance) | Spacing | JLCPCB Ref W → 2D FVM | 2D FVM Synth W → Z | Board Baseline / Fab-Revised W | Provenance |',
    '| --- | --- | --- | --- | --- | --- | --- | --- |',
    `| L1/L6 \`USB_HS\` (\`USB_HS_DP\`/\`DM\`) | \`diff_microstrip\` | ${usbTarget} Ω ±${usbTol}% (${usbLo}–${usbHi} Ω) | ${refL1_90?.spacingMm ?? '?'} mm (${refL1_90?.spacingMil ?? '?'} mil) | ${refL1_90 ? `${refL1_90.widthMm} mm (${refL1_90.widthMil} mil) → ${l1Ref90?.zDiffOhm ?? '?'} Ω` : 'missing'} | ${l1Syn90 ? `${l1Syn90.widthMm} mm (${l1Syn90.widthMil} mil) → ${l1Syn90.zDiffOhm} Ω` : 'missing'} | ${usbGoodW ?? '?'} mm / ${usbFabW ?? '?'} mm | USB 2.0 §7.1.1.3 & ESP32-P4 HDG / \`tool\` |`,
    `| L1/L6 50 Ω reference | \`microstrip\` | 50 Ω ±10% (45–55 Ω) | — | ${refL1_50 ? `${refL1_50.widthMm} mm (${refL1_50.widthMil} mil) → ${l1Ref50?.z0Ohm ?? '?'} Ω` : 'missing'} | — | — | JLCPCB 6L Calc \`2027-01-02\` / \`tool\` |`,
    `| L3 inner 90 Ω reference | \`diff_stripline\` | 90 Ω ±10% (81–99 Ω) | ${refL3_90?.spacingMm ?? '?'} mm (${refL3_90?.spacingMil ?? '?'} mil) | ${refL3_90 ? `${refL3_90.widthMm} mm (${refL3_90.widthMil} mil) → ${l3Ref90?.zDiffOhm ?? '?'} Ω` : 'missing'} | ${l3Syn90 ? `${l3Syn90.widthMm} mm (${l3Syn90.widthMil} mil) → ${l3Syn90.zDiffOhm} Ω` : 'missing'} | — | JLCPCB 6L Calc \`2027-01-02\` / \`tool\` |`,
    `| L3 inner 50 Ω reference | \`stripline\` | 50 Ω ±10% (45–55 Ω) | — | ${refL3_50 ? `${refL3_50.widthMm} mm (${refL3_50.widthMil} mil) → ${l3Ref50?.z0Ohm ?? '?'} Ω` : 'missing'} | — | — | JLCPCB 6L Calc \`2027-01-02\` / \`tool\` |`,
    '',
    '## Multilayer Return-Path, Time-Domain & Fab Calibration Policy',
    '',
    '- **Reference Plane Continuity (`SI-000` / `SI-001`, `P0`)**: USB 2.0 HS differential pair stays on outer layers (`L1`/`L6`) over unbroken `L2`/`L5` GND reference planes (`usb-high-speed`, ungraded `P0`).',
    `- **Layer-Transition Stitching GND Vias (\`SI-002\`, \`${stitchLocked ? 'P0' : 'P1'}\` ${stitchLocked ? 'locked' : 'provisional'})**: Paired GND vias flank the L1→L6 transition; \`${stitchMm} mm\` threshold stays explicitly \`thresholdStatus: "${stitchLocked ? 'locked' : 'provisional'}"\` / \`thresholdEvidenceSource: "${stitchLocked ? 'user' : 'unverified'}"\`.`,
    '- **No Onboard RF Antenna (`SI-003`)**: `ESP32-P4NRW32X` has no integrated Wi-Fi/BLE radio; `antennaKeepouts` is intentionally omitted so `SI-003` reports skipped.',
    '- **Time-Domain Length Matching (`07-time-domain-skew`, `unverified`)**: Deferred to `#690` Step 4 (propagation velocity & via delay modeling); neither USB 2.0 §7.1.3 (cable skew `< 100 ps`) nor ESP32-P4 HDG sets a standalone PCB ps skew gate.',
    '- **Fab TDR Coupon Backfill & Real-Board USB 2.0 HS Enumeration (`unverified`)**: Require physical 6-layer fabrication, returned TDR coupon report (`measurement` provenance), and 480 Mbps host enumeration.',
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

  // 1. Read 6-layer stackup pack + verify SHA-256 + 2D FVM signoff solve for L1 microstrip & L3 stripline
  const packRes = unwrapToolResult(
    await host.callTool('pack_read', { pluginId: PACK_PLUGIN_ID, path: PACK_FILE }),
    `pack_read(${PACK_FILE})`,
  );
  const packJson = JSON.parse(packRes.content);
  const { st, outerStackup, innerL3Stackup } = buildInline6LayerStackups(packJson);
  const refL1_50 = st?.referencePoints?.find(r => r.topology === 'microstrip' && r.targetOhm === 50);
  const refL1_90 = st?.referencePoints?.find(r => r.topology === 'diff_microstrip' && r.targetOhm === 90);
  const refL3_50 = st?.referencePoints?.find(r => r.topology === 'stripline' && r.targetOhm === 50);
  const refL3_90 = st?.referencePoints?.find(r => r.topology === 'diff_stripline' && r.targetOhm === 90);

  const callSolve = async (args, label) =>
    unwrapToolResult(await host.callPlugin(IMP_PLUGIN_ID, 'imp_solve', args), label);

  const [l1Ref50, l1Ref90, l1Syn90, l3Ref50, l3Ref90, l3Syn90] = outerStackup && innerL3Stackup
    ? await Promise.all([
        refL1_50
          ? callSolve({ stackup: outerStackup, topology: 'microstrip', widthMm: refL1_50.widthMm, mode: 'signoff' }, 'imp_solve(l1Ref50)')
          : Promise.resolve(null),
        refL1_90
          ? callSolve(
              { stackup: outerStackup, topology: 'diff_microstrip', widthMm: refL1_90.widthMm, spacingMm: refL1_90.spacingMm, mode: 'signoff' },
              'imp_solve(l1Ref90)',
            )
          : Promise.resolve(null),
        callSolve(
          { stackup: outerStackup, topology: 'diff_microstrip', targetOhm: 90, spacingMm: refL1_90?.spacingMm ?? 0.127, mode: 'signoff' },
          'imp_solve(l1Syn90)',
        ),
        refL3_50
          ? callSolve({ stackup: innerL3Stackup, topology: 'stripline', widthMm: refL3_50.widthMm, mode: 'signoff' }, 'imp_solve(l3Ref50)')
          : Promise.resolve(null),
        refL3_90
          ? callSolve(
              { stackup: innerL3Stackup, topology: 'diff_stripline', widthMm: refL3_90.widthMm, spacingMm: refL3_90.spacingMm, mode: 'signoff' },
              'imp_solve(l3Ref90)',
            )
          : Promise.resolve(null),
        callSolve(
          { stackup: innerL3Stackup, topology: 'diff_stripline', targetOhm: 90, spacingMm: refL3_90?.spacingMm ?? 0.127, mode: 'signoff' },
          'imp_solve(l3Syn90)',
        ),
      ])
    : [null, null, null, null, null, null];

  const stackupIssues = [];
  const expectedPackSha = ctx.plugins.get(PACK_PLUGIN_ID)?.contentSha256;
  if (!expectedPackSha || !/^[0-9a-f]{64}$/.test(expectedPackSha) || packRes.contentSha256 !== expectedPackSha) {
    stackupIssues.push('pack contentSha256 invalid or mismatch');
  }
  if (packJson.snapshotDate !== EXPECTED_SNAPSHOT_DATE) stackupIssues.push(`snapshotDate=${packJson.snapshotDate}`);
  if (
    !st ||
    st.layerCount !== 6 ||
    st.pressedDielectricMm !== 0.0994 ||
    st.centerDielectric?.pressedDielectricMm !== 0.1088 ||
    st.coreThicknessMm !== 0.55 ||
    packJson.common?.outerCopperMm !== 0.035
  ) {
    stackupIssues.push('JLC06161H-3313 dielectric/copper mismatch');
  }
  if (!refL1_50 || refL1_50.widthMm !== 0.15088) stackupIssues.push('L1 50Ω ref mismatch');
  if (!refL1_90 || refL1_90.widthMm !== 0.12344 || refL1_90.spacingMm !== 0.127) stackupIssues.push('L1 90Ω ref mismatch');
  if (!refL3_50 || refL3_50.widthMm !== 0.14275) stackupIssues.push('L3 50Ω ref mismatch');
  if (!refL3_90 || refL3_90.widthMm !== 0.1176 || refL3_90.spacingMm !== 0.127) stackupIssues.push('L3 90Ω ref mismatch');

  for (const [label, res] of [
    ['l1Ref50', l1Ref50],
    ['l1Ref90', l1Ref90],
    ['l1Syn90', l1Syn90],
    ['l3Ref50', l3Ref50],
    ['l3Ref90', l3Ref90],
    ['l3Syn90', l3Syn90],
  ]) {
    if (!res) {
      stackupIssues.push(`${label} missing`);
      continue;
    }
    if (res.snapshotDate !== EXPECTED_SNAPSHOT_DATE) stackupIssues.push(`${label} snapshotDate=${res.snapshotDate}`);
    if (!hasReportFiles(res, SOLVE_REPORT_FILES)) stackupIssues.push(`${label} missing run-dir report files`);
  }

  if (l1Ref50 && Math.abs(l1Ref50.z0Ohm - 50) / 50 > 0.05) stackupIssues.push(`L1 50Ω=${l1Ref50.z0Ohm}Ω (>5%)`);
  if (l1Ref90 && Math.abs(l1Ref90.zDiffOhm - 90) / 90 > 0.05) stackupIssues.push(`L1 90Ω=${l1Ref90.zDiffOhm}Ω (>5%)`);
  if (l3Ref50 && Math.abs(l3Ref50.z0Ohm - 50) / 50 > 0.05) stackupIssues.push(`L3 50Ω=${l3Ref50.z0Ohm}Ω (>5%)`);
  if (l3Ref90 && Math.abs(l3Ref90.zDiffOhm - 90) / 90 > 0.05) stackupIssues.push(`L3 90Ω=${l3Ref90.zDiffOhm}Ω (>5%)`);
  if (!l1Syn90?.converged || Math.abs(l1Syn90.zDiffOhm - 90) > 0.5) stackupIssues.push(`L1 syn 90Ω=${l1Syn90?.zDiffOhm}Ω`);
  if (!l3Syn90?.converged || Math.abs(l3Syn90.zDiffOhm - 90) > 0.5) stackupIssues.push(`L3 syn 90Ω=${l3Syn90?.zDiffOhm}Ω`);

  // Verify constraints do not hardcode widthMm, every board fixture locks JLC06161H-3313 (6L),
  // and board_good USB_HS trace widths match L1 90 Ω synthesis within 0.005 mm.
  const constraints = ctx.readFixtureJson('fixtures/constraints.json');
  if (!Array.isArray(constraints.nets) || constraints.nets.some(n => n.widthMm != null)) {
    stackupIssues.push('constraints.nets must not hardcode widthMm');
  }
  const boardFixtures = Object.fromEntries(BOARD_FIXTURES.map(name => [name, ctx.readFixtureJson(`fixtures/${name}`)]));
  for (const [name, board] of Object.entries(boardFixtures)) {
    if (board.stackupId !== STACKUP_ID || board.layerCount !== 6) {
      stackupIssues.push(`${name} stackup=${board.stackupId}/${board.layerCount}L`);
    }
  }
  const goodBoard = boardFixtures['board_good.json'];
  const fabBoard = boardFixtures['board_fab_revised.json'];
  const usbGoodTraces = (goodBoard.traces ?? []).filter(t => t.net === 'USB_HS_DP' || t.net === 'USB_HS_DM');
  if (usbGoodTraces.length === 0) {
    stackupIssues.push('board_good missing USB_HS traces');
  } else if (l1Syn90 && usbGoodTraces.some(t => Math.abs(Number(t.widthMm) - l1Syn90.widthMm) > WIDTH_SYNTH_DRIFT_LIMIT_MM)) {
    stackupIssues.push(`board_good USB_HS width drifts from synth ${l1Syn90.widthMm}mm`);
  }

  const stackupEv = ctx.writeEvidence('stackup-and-solve.json', {
    stackupId: STACKUP_ID,
    snapshotDate: packJson.snapshotDate,
    reviewBy: packJson.reviewBy,
    packContentSha256: packRes.contentSha256,
    refL1_50,
    refL1_90,
    refL3_50,
    refL3_90,
    l1Ref50,
    l1Ref90,
    l1Syn90,
    l3Ref50,
    l3Ref90,
    l3Syn90,
  });
  const tableEv = ctx.writeEvidence(
    'impedance-requirements-table.md',
    renderImpedanceRequirementsTable({
      packJson,
      st,
      refL1_50,
      refL1_90,
      refL3_50,
      refL3_90,
      l1Ref50,
      l1Ref90,
      l1Syn90,
      l3Ref50,
      l3Ref90,
      l3Syn90,
      goodBoard,
      fabBoard,
      constraints,
    }),
  );

  const checks = [
    {
      id: '07-stackup-pack-and-solve',
      title: 'Locked JLC06161H-3313 6-layer stackup pack and 2D FVM L1/L3 90 Ω solve',
      expected: `6L-3313(${EXPECTED_SNAPSHOT_DATE}) ±5%, syn ±0.5Ω`,
      actual:
        stackupIssues.length === 0
          ? `L1 ${l1Ref90.zDiffOhm}→${l1Syn90.zDiffOhm}Ω; L3 ${l3Ref90.zDiffOhm}→${l3Syn90.zDiffOhm}Ω`
          : `issues: ${stackupIssues.join('; ')}`,
      status: stackupIssues.length === 0 ? 'pass' : 'fail',
      source: 'tool',
      evidence: [stackupEv, tableEv],
    },
  ];

  const runCheck = async (fixtureName, label) => {
    const res = unwrapToolResult(
      await host.callPlugin(IMP_PLUGIN_ID, 'imp_check_board', {
        stackup: outerStackup,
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
    const nonAntSkipped = res.skippedChecks.filter(s => s.checkId !== 'SI-003');
    if (nonAntSkipped.length !== 0) {
      commonIssues.push(`unexpectedSkipped=${nonAntSkipped.map(s => s.checkId).join(',')}`);
    }
    if (ctx.treeHash(project) !== treeBefore) {
      commonIssues.push('project modified by read-only check');
    }
    return { res, commonIssues };
  };

  // 2. Good 6-layer board baseline: 0 findings, SI-000/001/002/004 all ran, project read-only intact
  const { res: goodRes, commonIssues: goodCommon } = await runCheck('board_good.json', 'board_good');
  const goodEv = ctx.writeEvidence('good-board-report.json', goodRes);
  const goodIssues = [...goodCommon];
  const goodStatusOk =
    goodRes.status === 'pass' ||
    (goodRes.status === 'incomplete' &&
      goodRes.skippedChecks.length === 1 &&
      goodRes.skippedChecks[0].checkId === 'SI-003');
  if (!goodStatusOk) goodIssues.push(`status=${goodRes.status}`);
  if (goodRes.findings.length !== 0 || goodRes.counts?.P0 !== 0 || goodRes.counts?.P1 !== 0) {
    goodIssues.push(`findings=${goodRes.findings.map(f => f.ruleId).join(',')}`);
  }
  const goodUsb = goodRes.impedanceEvaluations.find(e => e.label === 'USB_HS');
  if (
    goodRes.impedanceEvaluations.length !== 1 ||
    !goodUsb ||
    goodUsb.pass !== true ||
    goodUsb.evidenceSource !== 'tool'
  ) {
    goodIssues.push('expected 1 passing tool evaluation (USB_HS)');
  }

  checks.push({
    id: '07-good-board-zero-false-positives',
    title: 'Good 6-layer ESP32-P4 USB HS board baseline has 0 findings and intact tree',
    expected: '0 findings, USB_HS pass, tree intact',
    actual:
      goodIssues.length === 0
        ? `0 findings, USB_HS ${goodUsb.actualOhm}Ω, intact`
        : goodIssues.join('; '),
    status: goodIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [goodEv],
  });

  // 3. Fault 1: L5 GND plane split beneath L6 USB_HS pair -> exact 1 P0 SI-001 on L5 naming both nets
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
    !si001.every(f => f.severity === 'P0' && f.evidenceSource === 'tool' && f.refLayer === 'L5') ||
    splitNets.size !== 2 ||
    !splitNets.has('USB_HS_DP') ||
    !splitNets.has('USB_HS_DM')
  ) {
    splitIssues.push(`SI-001=${si001.length}(${[...splitNets].sort().join(',')}, ref=${si001[0]?.refLayer})`);
  }

  checks.push({
    id: '07-fault-plane-split',
    title: 'Fault injection: L5 GND plane split under L6 USB_HS caught by SI-001 (P0)',
    expected: '1 P0 SI-001 on L5 (DP, DM)',
    actual:
      splitIssues.length === 0
        ? `1 P0 SI-001 on L5 (DP, DM), extra=0`
        : splitIssues.join('; '),
    status: splitIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [splitEv],
  });

  // 4. Fault 2: Missing paired GND stitching vias at L1->L6 transition -> exact 2 P1 SI-002 (provisional 1.5 mm, P0=0)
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
    !stitchNets.has('USB_HS_DP') ||
    !stitchNets.has('USB_HS_DM') ||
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
    id: '07-fault-stitching-via',
    title: 'Fault injection: missing stitching GND vias caught by SI-002 (P1 provisional, P0=0)',
    expected: '2 P1 SI-002 (provisional 1.5mm)',
    actual:
      stitchIssues.length === 0
        ? `2 P1 SI-002 (P0=0, ${si002[0].measuredDistanceMm.toFixed(1)}mm)`
        : stitchIssues.join('; '),
    status: stitchIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [stitchEv],
  });

  // 5. Fault 3 + Fab width revision read-back: out-of-spec fails SI-004 (P0); fab-adjusted width passes within ±10%
  const { res: impRes, commonIssues: impCommon } = await runCheck(
    'fault_impedance_out_of_spec.json',
    'fault_impedance_out_of_spec',
  );
  const { res: fabRes, commonIssues: fabCommon } = await runCheck('board_fab_revised.json', 'board_fab_revised');
  const impEv = ctx.writeEvidence('fault-impedance-and-fab-revision.json', {
    outOfSpec: impRes,
    fabRevised: fabRes,
  });

  const si004Bad = impRes.findings.filter(f => f.ruleId === 'SI-004');
  const impIssues = [...impCommon, ...fabCommon];
  if (impRes.status !== 'fail') impIssues.push(`bad.status=${impRes.status}`);
  if (impRes.findings.length !== 1 || si004Bad.length !== 1 || impRes.counts?.P0 !== 1 || impRes.counts?.P1 !== 0) {
    impIssues.push(`bad.SI-004=${si004Bad.length}/${impRes.findings.length}`);
  } else if (
    si004Bad[0].severity !== 'P0' ||
    si004Bad[0].evidenceSource !== 'tool' ||
    si004Bad[0].label !== 'USB_HS' ||
    Math.abs(si004Bad[0].errorPct) <= 10
  ) {
    impIssues.push(`bad.SI-004=${si004Bad[0].actualOhm}Ω(${si004Bad[0].errorPct}%)`);
  }

  const fabStatusOk =
    fabRes.status === 'pass' ||
    (fabRes.status === 'incomplete' &&
      fabRes.skippedChecks.length === 1 &&
      fabRes.skippedChecks[0].checkId === 'SI-003');
  const fabUsb = fabRes.impedanceEvaluations.find(e => e.label === 'USB_HS');
  const goodW = goodBoard.traces?.find(t => t.net === 'USB_HS_DP')?.widthMm;
  const fabW = fabBoard.traces?.find(t => t.net === 'USB_HS_DP')?.widthMm;
  if (goodW != null && fabW != null && Math.abs(goodW - fabW) < 0.005) {
    impIssues.push('board_fab_revised width must differ from board_good');
  }
  if (!fabStatusOk || fabRes.findings.length !== 0 || fabRes.counts?.P0 !== 0 || fabRes.counts?.P1 !== 0) {
    impIssues.push(`fab.findings=${fabRes.findings.length}`);
  }
  if (!fabUsb || fabUsb.pass !== true || Math.abs(fabUsb.errorPct) > 10) {
    impIssues.push(`fab.USB_HS=${fabUsb?.actualOhm ?? '?'}Ω`);
  }

  checks.push({
    id: '07-fault-impedance-and-fab-revision',
    title: 'Fault injection (SI-004 >±10%) and fab-adjusted trace width read-back re-check',
    expected: 'bad 1 P0 SI-004; fab rev 0 findings',
    actual:
      impIssues.length === 0
        ? `bad ${si004Bad[0].actualOhm}Ω(P0); fab ${fabUsb.actualOhm}Ω(0)`
        : impIssues.join('; '),
    status: impIssues.length === 0 ? 'pass' : 'fail',
    source: 'tool',
    evidence: [impEv],
  });

  // 6. Time-domain length matching & via delay skew: explicitly unverified until #690 Step 4 implementation
  checks.push({
    id: '07-time-domain-skew',
    title: 'Time-domain intra-pair skew with via delay (deferred to #690 Step 4)',
    expected: 'Time-domain skew check with sourced limit',
    actual: 'not yet implemented (Step 4 pending)',
    status: 'unverified',
    source: 'unverified',
    evidence: [tableEv],
    reason:
      'Time-domain propagation velocity and via-delay skew checks await #690 Step 4 implementation; neither USB 2.0 §7.1.3 (cable skew < 100 ps) nor ESP32-P4 HDG specifies a standalone PCB ps skew gate.',
  });

  // 7. Fab TDR coupon backfill (SI-005): explicitly unverified offline across all board checks
  const allBoardRuns = [goodRes, splitRes, stitchRes, impRes, fabRes];
  const unexpectedCoupons = allBoardRuns.reduce(
    (sum, r) => sum + (Array.isArray(r.couponCalibrations) ? r.couponCalibrations.length : 0),
    0,
  );
  checks.push({
    id: '07-fab-coupon-tdr-backfill',
    title: 'Fab TDR impedance coupon measurement backfill (SI-005)',
    expected: 'Fab TDR coupon backfill (measurement)',
    actual:
      unexpectedCoupons > 0
        ? `unexpected offline couponCalibrations=${unexpectedCoupons}`
        : 'no 6L fab TDR report',
    status: unexpectedCoupons > 0 ? 'fail' : 'unverified',
    source: 'unverified',
    evidence: [goodEv, tableEv],
    ...(unexpectedCoupons > 0
      ? {}
      : {
          reason:
            'Physical JLCPCB 6-layer prototype fabrication and returned TDR impedance coupon report are required to verify SI-005 with measurement provenance.',
        }),
  });

  // 8. Physical 6-layer board USB 2.0 High-Speed (480 Mbps) enumeration: explicitly unverified offline
  checks.push({
    id: '07-usb2-hs-real-board-enumeration',
    title: 'Physical 6-layer board USB 2.0 High-Speed (480 Mbps) host enumeration',
    expected: 'Real-board 480 Mbps enumeration record',
    actual: 'no physical 6L board',
    status: 'unverified',
    source: 'unverified',
    evidence: [goodEv, tableEv],
    reason:
      'No fabricated 6-layer ESP32-P4 board is available in offline CI; physical USB 2.0 High-Speed (480 Mbps) enumeration and eye/BER capture remain unverified.',
  });

  return checks;
}
