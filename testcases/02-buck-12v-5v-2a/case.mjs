// Case 2: 12V -> 5V/2A Synchronous Buck converter simulation via real nexteda-host + sim-ngspice.
//
// Passing checks in `offline()` mean "plugin output matched the expected contract", INCLUDING
// verifying that behavioral SPICE models honestly report verdict="unverified" and that fault /
// missing-model / encrypted-model variants are caught instead of slipping through.
import fs from 'node:fs';
import path from 'node:path';

export const id = '02-buck-12v-5v-2a';
export const title = '用例 2：12V 转 5V/2A 同步降压模块（ngspice 仿真）';

const PLUGIN_ID = 'nexteda.sim-ngspice';
const DESIGN_SOURCE = 'testcases/02-buck-12v-5v-2a/design.md';
const REQUIRED_FILES = ['result.json', 'transient.csv', 'transient.svg', 'ac_bode.csv', 'ac_bode.svg'];
const EXPECTED_CORNERS = ['nominal', 'low_lc_high_esr', 'high_lc_low_esr', 'low_vin'];
const INSTALL_HINT =
  '请先安装 ngspice 并加入 PATH：Ubuntu/Debian 运行 `sudo apt-get update && sudo apt-get install -y ngspice`；Windows 下载官方 `ngspice-47_64.7z`（SHA-256 59225971bd68cdd1199443649aa4615a9e6d684933f205ab49006a3942518f5a）并将 `Spice64/bin`（含 `ngspice_con.exe`）加入 PATH。';

function isFiniteNumber(v) {
  return typeof v === 'number' && Number.isFinite(v);
}

function fmtNum(v, digits = 2) {
  return isFiniteNumber(v) ? v.toFixed(digits) : 'missing';
}

function errorSummary(report) {
  if (report?.status === 'failed' && typeof report?.message === 'string' && report.message) {
    return `error: ${report.message}`;
  }
  return null;
}

function extractRunLinks(toolResult) {
  const blocks = Array.isArray(toolResult?.content) ? toolResult.content : [];
  const links = [];
  for (const b of blocks) {
    if (b?.type === 'resource_link' && typeof b.uri === 'string') {
      links.push({ name: b.name ?? null, uri: b.uri });
    } else if (typeof b?.resource?.uri === 'string') {
      links.push({ name: b.resource.name ?? null, uri: b.resource.uri });
    }
  }
  return links;
}

function hasRunLinkFor(runLinks, fileName) {
  return runLinks.some(
    l =>
      typeof l?.uri === 'string' &&
      l.uri.startsWith('nexteda://run/') &&
      (l.name === fileName || l.uri.endsWith(`/${fileName}`)),
  );
}

/**
 * Evaluate the nominal + 4-corner behavioral Buck report against locked design.md thresholds.
 * Exported for mutation tests in case.test.mjs.
 */
export function evaluateGoodBuck(report, spec, runLinks = [], evidence = []) {
  const errMsg = errorSummary(report);
  const thr = spec.thresholds;
  const tran = report?.transientMetrics ?? {};
  const ac = report?.acMetrics ?? {};
  const tc = report?.thresholdChecks ?? {};
  const corners = Array.isArray(report?.corners) ? report.corners : [];
  const files = Array.isArray(report?.files) ? report.files : [];
  const limitations = Array.isArray(report?.limitations) ? report.limitations : [];

  const voutAvg = tran.vout_avg_nominal;
  const voutMin = tran.vout_step_min;
  const voutOk =
    report?.status === 'ok' &&
    isFiniteNumber(voutAvg) &&
    voutAvg >= thr.voutMinV &&
    voutAvg <= thr.voutMaxV &&
    isFiniteNumber(voutMin) &&
    voutMin >= spec.transientMinVoutV &&
    tc.voutRegulation === 'within_threshold';

  const rippleMv = tran.vout_pp_mv;
  const rippleOk =
    report?.status === 'ok' &&
    isFiniteNumber(rippleMv) &&
    rippleMv <= thr.maxRippleMvpp &&
    tc.outputRipple === 'within_threshold';

  const pmNom = ac.phase_margin_deg;
  const cornerPms = corners.map(c => ({ name: c?.name ?? 'unknown', pm: c?.phaseMarginDeg }));
  const cornerNames = new Set(cornerPms.map(c => c.name));
  const hasAllExpectedCorners =
    corners.length === EXPECTED_CORNERS.length && EXPECTED_CORNERS.every(name => cornerNames.has(name));
  const validPms = cornerPms.map(c => c.pm).filter(isFiniteNumber);
  const allCornersValid =
    hasAllExpectedCorners && cornerPms.every(c => isFiniteNumber(c.pm) && c.pm >= thr.minPhaseMarginDeg);
  const pmOk =
    report?.status === 'ok' &&
    isFiniteNumber(pmNom) &&
    pmNom >= thr.minPhaseMarginDeg &&
    allCornersValid &&
    tc.phaseMargin === 'within_threshold';

  const pmRangeText =
    validPms.length > 0
      ? `${Math.min(...validPms).toFixed(2)}°..${Math.max(...validPms).toFixed(2)}°`
      : 'missing';

  const eff = tran.eff_conduction_only;
  const effOk =
    report?.status === 'ok' &&
    isFiniteNumber(eff) &&
    eff >= thr.minEfficiency &&
    eff <= 1.0 &&
    tc.efficiency === 'unverified_conduction_only_upper_bound';

  const missingFiles = REQUIRED_FILES.filter(f => !files.includes(f));
  const missingLinks = REQUIRED_FILES.filter(f => !hasRunLinkFor(runLinks, f));
  const honestOk =
    report?.status === 'ok' &&
    report?.verdict === 'unverified' &&
    report?.evidenceSource === 'unverified' &&
    report?.metricsEvidenceSource === 'tool' &&
    report?.transientModelTier === 'behavioral_switching' &&
    report?.acModelTier === 'behavioral_average' &&
    limitations.length > 0 &&
    missingFiles.length === 0 &&
    missingLinks.length === 0;

  return [
    {
      id: '02-good-vout-regulation',
      title: '好方案稳态输出电压与 1A→2A 阶跃谷底',
      expected: `${thr.voutMinV}..${thr.voutMaxV}V, 阶跃>=${spec.transientMinVoutV.toFixed(2)}V`,
      actual: errMsg ?? `${fmtNum(voutAvg, 4)}V, 阶跃=${fmtNum(voutMin, 4)}V (${tc.voutRegulation ?? 'missing'})`,
      status: voutOk ? 'pass' : 'fail',
      source: DESIGN_SOURCE,
      evidence,
    },
    {
      id: '02-good-ripple',
      title: '好方案满载稳态输出纹波（3×22µF MLCC）',
      expected: `Vout_pp <= ${thr.maxRippleMvpp} mVpp (within)`,
      actual: errMsg ?? `${fmtNum(rippleMv, 2)} mVpp (${tc.outputRipple ?? 'missing'})`,
      status: rippleOk ? 'pass' : 'fail',
      source: DESIGN_SOURCE,
      evidence,
    },
    {
      id: '02-good-phase-margin',
      title: '好方案标称与 4 角点环路相位裕度',
      expected: `4 角点 PM 均 >= ${thr.minPhaseMarginDeg}°`,
      actual: errMsg ?? `${corners.length}角点 ${pmRangeText} (nom ${fmtNum(pmNom, 2)}°)`,
      status: pmOk ? 'pass' : 'fail',
      source: DESIGN_SOURCE,
      evidence,
    },
    {
      id: '02-good-efficiency-upper-bound',
      title: '好方案导通效率上界与诚实限定标记',
      expected: `>=${(thr.minEfficiency * 100).toFixed(0)}%, conduction_only_upper_bound`,
      actual:
        errMsg ??
        `${isFiniteNumber(eff) ? `${(eff * 100).toFixed(2)}%` : 'missing'} (${String(tc.efficiency ?? 'missing').replace(/^unverified_/, '')})`,
      status: effOk ? 'pass' : 'fail',
      source: DESIGN_SOURCE,
      evidence,
    },
    {
      id: '02-good-honest-unverified',
      title: '行为级仿真诚实标记 unverified 与产物留证',
      expected: 'verdict=unverified, 5产物+run链接',
      actual:
        errMsg ??
        `${report?.verdict ?? 'missing'}/${report?.evidenceSource ?? 'missing'}, ${REQUIRED_FILES.length - missingFiles.length}/${REQUIRED_FILES.length}产物, ${runLinks.length} links`,
      status: honestOk ? 'pass' : 'fail',
      source: `${DESIGN_SOURCE} + docs/ngspice仿真插件.md §3.2`,
      evidence,
    },
  ];
}

/**
 * Evaluate the degraded small-Cout fault variant: must be caught as verdict='fail' on ripple & PM.
 */
export function evaluateDegradedBuck(report, spec, evidence = []) {
  const errMsg = errorSummary(report);
  const thr = spec.thresholds;
  const rippleMv = report?.transientMetrics?.vout_pp_mv;
  const pmDeg = report?.acMetrics?.phase_margin_deg;
  const tc = report?.thresholdChecks ?? {};
  const caught =
    report?.status === 'ok' &&
    report?.verdict === 'fail' &&
    report?.evidenceSource === 'tool' &&
    report?.metricsEvidenceSource === 'tool' &&
    tc.outputRipple === 'fail' &&
    tc.phaseMargin === 'fail' &&
    isFiniteNumber(rippleMv) &&
    rippleMv > thr.maxRippleMvpp &&
    isFiniteNumber(pmDeg) &&
    pmDeg < thr.minPhaseMarginDeg;

  return {
    id: '02-fault-small-cout',
    title: '故障变体拦截：小 Cout（2.2µF / 120mΩ ESR）纹波与相位裕度超限',
    expected: `verdict=fail (>${thr.maxRippleMvpp}mVpp, PM<${thr.minPhaseMarginDeg}°)`,
    actual:
      errMsg ??
      `${report?.verdict ?? 'missing'}: ${fmtNum(rippleMv, 2)}mVpp(${tc.outputRipple ?? 'missing'}), PM=${fmtNum(pmDeg, 2)}°(${tc.phaseMargin ?? 'missing'})`,
    status: caught ? 'pass' : 'fail',
    source: DESIGN_SOURCE,
    evidence,
  };
}

/**
 * Evaluate the missing-model netlist variant: must report missingCount >= 1 & evidenceSource='unverified'.
 */
export function evaluateMissingModel(report, evidence = []) {
  const errMsg = errorSummary(report);
  const components = Array.isArray(report?.components) ? report.components : [];
  const icMissing = components.some(
    c => c?.designator === 'XU1' && c?.modelRef === 'TPS563201' && c?.status === 'missing_model',
  );
  const caught =
    report?.format === 'spice_cir' &&
    report?.evidenceSource === 'unverified' &&
    typeof report?.missingCount === 'number' &&
    report.missingCount >= 1 &&
    icMissing;

  return {
    id: '02-missing-vendor-model',
    title: '缺失模型变体：无 .subckt TPS563201 必须记为 unverified',
    expected: 'unverified, XU1=missing_model (>=1)',
    actual:
      errMsg ??
      `${report?.evidenceSource ?? 'missing'}, missing=${report?.missingCount ?? 'missing'} (XU1=${icMissing ? 'missing' : 'other'})`,
    status: caught ? 'pass' : 'fail',
    source: 'testcases/02-buck-12v-5v-2a/fixtures/buck_missing_model.cir',
    evidence,
  };
}

/**
 * Evaluate the synthetic encrypted-vendor-model library variant: must flag encryptedCount >= 1 -> unverified.
 */
export function evaluateEncryptedModel(report, evidence = []) {
  const errMsg = errorSummary(report);
  const components = Array.isArray(report?.components) ? report.components : [];
  const libs = Array.isArray(report?.encryptedLibraries) ? report.encryptedLibraries : [];
  const icEncrypted = components.some(
    c => c?.designator === 'XU1' && c?.modelRef === 'TPS563201' && c?.status === 'encrypted_vendor_model',
  );
  const caught =
    report?.format === 'spice_cir' &&
    report?.evidenceSource === 'unverified' &&
    typeof report?.encryptedCount === 'number' &&
    report.encryptedCount >= 1 &&
    libs.length >= 1 &&
    icEncrypted;

  return {
    id: '02-encrypted-vendor-model',
    title: '加密原厂模型变体：检出 *BEGIN_ENCRYPT 必须记为 unverified',
    expected: 'unverified, XU1=encrypted (>=1 lib)',
    actual:
      errMsg ??
      `${report?.evidenceSource ?? 'missing'}, enc=${report?.encryptedCount ?? 'missing'}, libs=${libs.length} (XU1=${icEncrypted ? 'enc' : 'other'})`,
    status: caught ? 'pass' : 'fail',
    source: 'testcases/02-buck-12v-5v-2a/fixtures/buck_encrypted_model.lib',
    evidence,
  };
}

export async function offline(ctx) {
  const spec = ctx.readFixtureJson('fixtures/spec.json');
  // A tool that is not there means the case did not run (testcases/README.md): unverified, never a pass.
  const pluginBinary = path.join(path.dirname(ctx.hostBinary), process.platform === 'win32' ? 'nexteda-ngspice.exe' : 'nexteda-ngspice');
  if (!fs.existsSync(pluginBinary)) {
    return [
      {
        id: '02-ngspice-probe',
        title: 'ngspice 外部仿真器探活',
        expected: 'found=true 且返回版本号',
        actual: '没有运行',
        status: 'unverified',
        reason: '缺仿真插件的构建产物：cargo build --locked -p nexteda-host -p nexteda-sim-ngspice',
        source: 'testcases/02-buck-12v-5v-2a/README.md',
        evidence: [],
      },
    ];
  }
  const { host, project } = await ctx.startHost({
    seed: {
      'design.md': ctx.fixturePath('design.md'),
      'sim/buck_missing_model.cir': ctx.fixturePath('fixtures/buck_missing_model.cir'),
      'sim/buck_encrypted_model.lib': ctx.fixturePath('fixtures/buck_encrypted_model.lib'),
    },
    pin: [PLUGIN_ID],
  });
  const treeBefore = ctx.treeHash(project);

  // 1. Probe ngspice first: without ngspice nothing ran, so the case says so with install instructions.
  const probeRes = await host.callPlugin(PLUGIN_ID, 'ngspice_probe', {});
  const probe = probeRes?.structuredContent ?? null;
  const probeEvidence = ctx.writeEvidence('probe.json', {
    isError: probeRes?.isError === true,
    report: probe,
  });

  if (probeRes?.isError === true || !probe?.found) {
    const detail = probe?.message ?? probeRes?.content?.[0]?.text ?? 'ngspice_not_found';
    // Print full install guidance on stderr because the terminal table clips cells at 46 columns.
    console.error(`[${id}] 未找到 ngspice（${detail}）。${INSTALL_HINT}`);
    return [
      {
        id: '02-ngspice-probe',
        title: 'ngspice 外部仿真器探活',
        expected: 'found=true 且返回版本号',
        actual: `未找到 ngspice（${detail}）。${INSTALL_HINT}`,
        status: 'unverified',
        reason: `没有运行：未找到 ngspice。${INSTALL_HINT}`,
        source: 'testcases/02-buck-12v-5v-2a/README.md',
        evidence: [probeEvidence],
      },
    ];
  }

  const probeOk =
    typeof probe.version === 'string' && probe.version.trim().length > 0 && probe.evidenceSource === 'tool';
  const probeCheck = {
    id: '02-ngspice-probe',
    title: 'ngspice 外部仿真器探活',
    expected: 'found=true 且返回版本号',
    actual: `${probe.version ?? 'unknown'} (${probe.source ?? 'unknown'}, klu=${Boolean(probe.kluEnabled)})`,
    status: probeOk ? 'pass' : 'fail',
    source: 'plugins/sim-ngspice/nexteda-plugin.json',
    evidence: [probeEvidence],
  };

  // 2. Nominal + 4-corner behavioral Buck simulation
  const goodRes = await host.callPlugin(PLUGIN_ID, 'ngspice_buck_analyze', {
    ...spec.good,
    thresholds: spec.thresholds,
  });
  const goodReport = goodRes?.structuredContent ?? null;
  const goodLinks = extractRunLinks(goodRes);
  const goodEvidence = ctx.writeEvidence('good-buck.json', {
    isError: goodRes?.isError === true,
    ngspiceVersion: probe.version,
    runLinks: goodLinks,
    report: goodReport,
  });

  // 3. Degraded small-Cout fault variant
  const badRes = await host.callPlugin(PLUGIN_ID, 'ngspice_buck_analyze', {
    ...spec.degradedSmallCout,
    thresholds: spec.thresholds,
  });
  const badReport = badRes?.structuredContent ?? null;
  const badLinks = extractRunLinks(badRes);
  const badEvidence = ctx.writeEvidence('fault-small-cout.json', {
    isError: badRes?.isError === true,
    runLinks: badLinks,
    report: badReport,
  });

  // 4. Missing vendor subcircuit model variant
  const missingNetlistPath = path.join(project, 'sim', 'buck_missing_model.cir');
  const missingRes = await host.callPlugin(PLUGIN_ID, 'ngspice_check_netlist_models', {
    netlistPath: missingNetlistPath,
  });
  const missingReport = missingRes?.structuredContent ?? null;
  const missingEvidence = ctx.writeEvidence('missing-model.json', {
    isError: missingRes?.isError === true,
    report: missingReport,
  });

  // 5. Encrypted vendor SPICE library variant (synthetic fixture)
  const encryptedLibPath = path.join(project, 'sim', 'buck_encrypted_model.lib');
  const encryptedRes = await host.callPlugin(PLUGIN_ID, 'ngspice_check_netlist_models', {
    netlistPath: missingNetlistPath,
    modelLibraryPaths: [encryptedLibPath],
  });
  const encryptedReport = encryptedRes?.structuredContent ?? null;
  const encryptedEvidence = ctx.writeEvidence('encrypted-model.json', {
    isError: encryptedRes?.isError === true,
    report: encryptedReport,
  });

  // 6. Verify read-only simulation never mutates project files
  const treeAfter = ctx.treeHash(project);

  // 7. Consolidated summary evidence (includes project tree hashes before/after simulation)
  const summaryEvidence = ctx.writeEvidence('summary.json', {
    caseId: id,
    ngspiceVersion: probe.version,
    discoverySource: probe.source,
    projectTreeHashBefore: treeBefore,
    projectTreeHashAfter: treeAfter,
    goodMetrics: {
      voutAvgNominalV: goodReport?.transientMetrics?.vout_avg_nominal ?? null,
      voutStepMinV: goodReport?.transientMetrics?.vout_step_min ?? null,
      voutPpMv: goodReport?.transientMetrics?.vout_pp_mv ?? null,
      effConductionOnly: goodReport?.transientMetrics?.eff_conduction_only ?? null,
      phaseMarginDeg: goodReport?.acMetrics?.phase_margin_deg ?? null,
      corners: goodReport?.corners ?? [],
      verdict: goodReport?.verdict ?? null,
    },
    degradedMetrics: {
      voutPpMv: badReport?.transientMetrics?.vout_pp_mv ?? null,
      phaseMarginDeg: badReport?.acMetrics?.phase_margin_deg ?? null,
      verdict: badReport?.verdict ?? null,
    },
    missingModel: {
      missingCount: missingReport?.missingCount ?? null,
      evidenceSource: missingReport?.evidenceSource ?? null,
    },
    encryptedModel: {
      encryptedCount: encryptedReport?.encryptedCount ?? null,
      evidenceSource: encryptedReport?.evidenceSource ?? null,
    },
    goodRunLinks: goodLinks,
    badRunLinks: badLinks,
  });

  const treeCheck = {
    id: '02-project-readonly',
    title: '仿真过程不改写用户工程文件',
    expected: `treeHash 不变 (${treeBefore.slice(0, 12)})`,
    actual: treeAfter === treeBefore ? `unchanged (${treeAfter.slice(0, 12)})` : `mutated (${treeAfter.slice(0, 12)})`,
    status: treeAfter === treeBefore ? 'pass' : 'fail',
    source: 'plugins/sim-ngspice/nexteda-plugin.json (filesystem=project-readonly)',
    evidence: [summaryEvidence],
  };

  // 8. Explicit honest unverified item for silicon loop, schematic/PCB layout (#232), and bench measurements
  const unverifiedScope = {
    id: '02-vendor-silicon-and-bench',
    title: '原厂加密硅片环路、原理图/PCB 落图与实板台架验证',
    expected: '原厂模型/落图(#232)/实板台架验证',
    actual: '仅离线行为仿真',
    status: 'unverified',
    reason:
      'TPS563201 原厂模型为加密格式（ngspice 无法执行）、原理图/PCB 落图待 #232 写入工具就绪、整机效率/温升/纹波待实板台架实测',
    source: `${DESIGN_SOURCE} §四`,
    evidence: [summaryEvidence],
  };

  return [
    probeCheck,
    ...evaluateGoodBuck(goodReport, spec, goodLinks, [goodEvidence]),
    evaluateDegradedBuck(badReport, spec, [badEvidence]),
    evaluateMissingModel(missingReport, [missingEvidence]),
    evaluateEncryptedModel(encryptedReport, [encryptedEvidence]),
    treeCheck,
    unverifiedScope,
  ];
}
