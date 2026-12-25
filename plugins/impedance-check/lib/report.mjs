// Offline report generators for imp_solve and imp_check_board (zero external links, inline SVG).
import fs from 'node:fs';
import path from 'node:path';

function esc(s) {
  return String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function mdCell(s) {
  return String(s ?? '')
    .replace(/\r?\n/g, ' ')
    .replace(/\|/g, '\\|');
}

export function writeSolveReports(runDir, solveResult) {
  const jsonName = 'impedance-table.json';
  const mdName = 'impedance-table.md';
  fs.writeFileSync(path.join(runDir, jsonName), `${JSON.stringify(solveResult, null, 2)}\n`, 'utf8');

  const isDiff = solveResult.topology.startsWith('diff');
  const zMain = isDiff ? solveResult.zDiffOhm : solveResult.z0Ohm;
  const zUncal = isDiff ? solveResult.zDiffUncalibratedOhm : solveResult.z0UncalibratedOhm;
  const geomParts = [`${solveResult.widthMm} mm (${solveResult.widthMil} mil)`];
  if (solveResult.spacingMm != null) geomParts.push(`**Spacing**: ${solveResult.spacingMm} mm (${solveResult.spacingMil} mil)`);
  if (solveResult.gapMm != null) geomParts.push(`**Gap**: ${solveResult.gapMm} mm (${solveResult.gapMil} mil)`);

  const lines = [
    '# Controlled Impedance Solution',
    '',
    `- **Stackup**: \`${mdCell(solveResult.stackupId)}\` (snapshot ${mdCell(solveResult.snapshotDate)})`,
    ...(solveResult.stackupOverdue ? [`- **Stackup review overdue**: ${mdCell(solveResult.stackupOverdue)}`] : []),
    `- **Topology**: \`${mdCell(solveResult.topology)}\` (${solveResult.solderMaskEnabled ? 'with solder mask' : 'bare copper'})`,
    `- **Trace Width**: ${geomParts.join(' | ')}`,
    ...(solveResult.synthesized
      ? [`- **Target Impedance**: ${solveResult.targetOhm} Ω (converged: ${solveResult.converged ? 'yes' : 'NO'})`]
      : []),
    `- **2D FVM Impedance**: **${zMain} Ω** (tolerance ±10%: ${solveResult.toleranceBandOhm[0]}–${solveResult.toleranceBandOhm[1]} Ω)`,
    ...(solveResult.calibrationOffsetPct
      ? [
          `- **Calibration Offset**: ${solveResult.calibrationOffsetPct >= 0 ? '+' : ''}${solveResult.calibrationOffsetPct}% (uncalibrated 2D FVM: ${zUncal} Ω)`,
        ]
      : []),
    ...(isDiff ? [`- **Even / Odd / Common Mode**: Zeven=${solveResult.zEvenOhm} Ω, Zodd=${solveResult.zOddOhm} Ω, Zcomm=${solveResult.zCommonOhm} Ω`] : []),
    `- **Closed-Form Reference**: ${mdCell(solveResult.closedFormRef.model)} → ${isDiff ? solveResult.closedFormRef.zDiffOhm : solveResult.closedFormRef.z0Ohm} Ω`,
    `- **Grid / Evidence**: ${solveResult.grid} (fineStep=${solveResult.fineStepMm} mm) | \`${solveResult.evidenceSource}\``,
    '',
  ];
  fs.writeFileSync(path.join(runDir, mdName), `${lines.join('\n')}\n`, 'utf8');
  return [jsonName, mdName];
}

function renderKeepoutSvg(result) {
  const keepoutFindings = result.findings.filter(f => f.ruleId === 'SI-003' && f.rect);
  const splitFindings = result.findings.filter(f => f.ruleId === 'SI-001' && f.locationMm);
  const viaFindings = result.findings.filter(f => f.ruleId === 'SI-002' && f.locationMm);
  const items = [];
  let rows = 0;

  if (keepoutFindings.length === 0 && splitFindings.length === 0 && viaFindings.length === 0) {
    items.push('<text x="20" y="34" class="svg-ok" font-size="13">No spatial keepout, reference-plane split, or stitching-via violations detected.</text>');
    rows = 1;
  } else {
    let y = 26;
    const shownKo = keepoutFindings.slice(0, 4);
    for (const f of shownKo) {
      items.push(`<rect x="18" y="${y - 12}" width="14" height="14" rx="2" fill="#fee2e2" stroke="#991b1b" stroke-width="1.5"/>`);
      items.push(`<text x="42" y="${y}" class="svg-text" font-size="12">SI-003 Keepout "${esc(f.keepout)}" copper on ${esc((f.layers || []).join(','))}</text>`);
      y += 24;
      rows++;
    }
    const shownSplits = splitFindings.slice(0, 4);
    for (const f of shownSplits) {
      items.push(`<circle cx="25" cy="${y - 4}" r="6" fill="#fef3c7" stroke="#92400e" stroke-width="1.5"/>`);
      items.push(`<text x="42" y="${y}" class="svg-text" font-size="12">SI-001 Plane split under "${esc(f.net)}" at (${f.locationMm.xMm}, ${f.locationMm.yMm}) mm</text>`);
      y += 24;
      rows++;
    }
    const shownVias = viaFindings.slice(0, 4);
    for (const f of shownVias) {
      items.push(`<circle cx="25" cy="${y - 4}" r="6" fill="#e0e7ff" stroke="#3730a3" stroke-width="1.5"/>`);
      items.push(`<text x="42" y="${y}" class="svg-text" font-size="12">SI-002 Stitching via gap on "${esc(f.net)}" at (${f.locationMm.xMm}, ${f.locationMm.yMm}) mm</text>`);
      y += 24;
      rows++;
    }
    const hidden = (keepoutFindings.length - shownKo.length) + (splitFindings.length - shownSplits.length) + (viaFindings.length - shownVias.length);
    if (hidden > 0) {
      items.push(`<text x="42" y="${y}" class="svg-muted" font-size="12">... (+${hidden} more spatial finding(s); see table below)</text>`);
      rows++;
    }
  }
  const height = Math.max(56, 22 + rows * 24);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="720" height="${height}" viewBox="0 0 720 ${height}" class="spatial-svg">${items.join('')}</svg>`;
}

export function writeBoardReports(runDir, result) {
  const jsonName = 'si-report.json';
  const mdName = 'si-report.md';
  const htmlName = 'si-report.html';

  fs.writeFileSync(path.join(runDir, jsonName), `${JSON.stringify(result, null, 2)}\n`, 'utf8');

  const coupons = Array.isArray(result.couponCalibrations) ? result.couponCalibrations : [];
  const md = [
    '# Controlled Impedance & Return-Path Report',
    '',
    `> **Provenance Notice**: ${result.notice}`,
    '',
    `- **Status**: \`${result.status}\` | **Stackup**: \`${mdCell(result.stackupId)}\` (snapshot ${mdCell(result.snapshotDate)})`,
    ...(result.stackupOverdue ? [`- **Stackup review overdue**: ${mdCell(result.stackupOverdue)}`] : []),
    `- **Findings**: P0=${result.counts.P0}, P1=${result.counts.P1}, P2=${result.counts.P2} | **Skipped (unverified)**: ${result.skippedChecks.length}`,
    '',
    '## Impedance Evaluations',
    '',
    ...(result.impedanceEvaluations.length
      ? [
          '| Net / Pair | Topology | Width (mil) | Target (Ω) | 2D FVM (Ω) | Error (%) | Pass |',
          '|---|---|---|---|---|---|---|',
          ...result.impedanceEvaluations.map(
            e => `| ${mdCell(e.label)} | ${mdCell(e.topology)} | ${e.widthMil} | ${e.targetOhm} | ${e.actualOhm} | ${e.errorPct}% | ${e.pass ? 'yes' : 'NO'} |`,
          ),
        ]
      : ['No impedance evaluations executed.']),
    '',
    ...(coupons.length
      ? [
          '## TDR Coupon Calibrations (`measurement`)',
          '',
          '| Coupon ID | Topology | 2D FVM (Ω) | Measured (Ω) | Target (Ω) | Model Delta (%) | Spec Delta (%) | Evidence |',
          '|---|---|---|---|---|---|---|---|',
          ...coupons.map(
            c =>
              `| ${mdCell(c.id)} | ${mdCell(c.topology)} | ${c.predictedOhm} | ${c.measuredOhm} | ${c.targetOhm} | ${c.modelDeltaPct}% | ${c.specDeltaPct}% | \`${c.evidenceSource}\` |`,
          ),
          '',
        ]
      : []),
    '## Findings',
    '',
    ...(result.findings.length
      ? [
          '| ID | Rule | Severity | Evidence | Details | Suggestion |',
          '|---|---|---|---|---|---|',
          ...result.findings.map(
            f =>
              `| ${mdCell(f.id)} | ${mdCell(f.ruleId)} | ${mdCell(f.severity)} | \`${mdCell(f.evidenceSource)}\` | ${mdCell(f.title)}: ${mdCell(f.observation)} | ${mdCell(f.suggestion)} |`,
          ),
        ]
      : ['No SI violations detected on verified checks.']),
    '',
    '## Skipped Checks (`unverified`)',
    '',
    ...(result.skippedChecks.length
      ? result.skippedChecks.map(s => `- \`${mdCell(s.checkId)}\` (\`${mdCell(s.evidenceSource)}\`): ${mdCell(s.reason)}`)
      : ['None.']),
    '',
  ].join('\n');
  fs.writeFileSync(path.join(runDir, mdName), `${md}\n`, 'utf8');

  const html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>NextEDA Controlled Impedance &amp; SI Report</title>
<style>
  :root {
    --bg: #fafafa; --card: #ffffff; --fg: #1f2937; --muted: #6b7280; --border: #e5e7eb; --th: #f3f4f6;
    --notice-bg: #fffbeb; --notice-border: #b45309; --ok: #166534;
    --p0-bg: #fee2e2; --p0-fg: #991b1b; --p1-bg: #ffedd5; --p1-fg: #9a3412;
    --pass-bg: #dcfce7; --pass-fg: #166534; --inc-bg: #fef3c7; --inc-fg: #92400e;
  }
  @media (prefers-color-scheme: dark) {
    :root {
      --bg: #111418; --card: #191e24; --fg: #e5e7eb; --muted: #9ca3af; --border: #2c3440; --th: #212832;
      --notice-bg: #2a2112; --notice-border: #d97706; --ok: #4ade80;
      --p0-bg: #451a1a; --p0-fg: #fca5a5; --p1-bg: #432310; --p1-fg: #fdba74;
      --pass-bg: #143322; --pass-fg: #86efac; --inc-bg: #3b2a10; --inc-fg: #fde68a;
    }
  }
  body { font-family: system-ui, -apple-system, Segoe UI, sans-serif; max-width: 1080px; margin: 24px auto; padding: 0 16px; color: var(--fg); background: var(--bg); line-height: 1.5; }
  .notice { border-left: 4px solid var(--notice-border); background: var(--notice-bg); padding: 12px 16px; margin-bottom: 18px; font-size: 0.92rem; border-radius: 4px; }
  .badge { display: inline-block; padding: 2px 8px; border-radius: 4px; font-weight: 600; font-size: 0.85em; }
  .st-pass { background: var(--pass-bg); color: var(--pass-fg); }
  .st-fail { background: var(--p0-bg); color: var(--p0-fg); }
  .st-incomplete { background: var(--inc-bg); color: var(--inc-fg); }
  table { width: 100%; border-collapse: collapse; background: var(--card); border: 1px solid var(--border); margin: 12px 0 22px; font-size: 0.9rem; }
  th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); vertical-align: top; }
  th { background: var(--th); }
  .sev-P0 { background: var(--p0-bg); color: var(--p0-fg); padding: 2px 7px; border-radius: 4px; font-weight: 600; }
  .sev-P1 { background: var(--p1-bg); color: var(--p1-fg); padding: 2px 7px; border-radius: 4px; font-weight: 600; }
  .suggestion { color: var(--muted); font-size: 0.88em; margin-top: 4px; }
  .spatial-svg { width: 100%; max-width: 720px; height: auto; background: var(--card); border: 1px solid var(--border); border-radius: 6px; display: block; }
  .svg-text { fill: var(--fg); }
  .svg-ok { fill: var(--ok); }
  .svg-muted { fill: var(--muted); }
  code { font-family: ui-monospace, Consolas, monospace; font-size: 0.85em; }
</style>
</head>
<body>
  <div class="notice"><strong>Provenance Notice:</strong> ${esc(result.notice)}</div>
  <h1>Controlled Impedance &amp; Return-Path Report</h1>
  <p>Status: <span class="badge st-${esc(result.status)}">${esc(result.status)}</span> · Stackup: <code>${esc(result.stackupId)}</code> (${esc(result.snapshotDate)}) · P0=${result.counts.P0}, P1=${result.counts.P1}, P2=${result.counts.P2}, Skipped=${result.skippedChecks.length}</p>
  ${result.stackupOverdue ? `<p><strong>Stackup review overdue:</strong> ${esc(result.stackupOverdue)}</p>` : ''}
  <h2>Spatial Summary</h2>
  ${renderKeepoutSvg(result)}
  <h2>Impedance Evaluations</h2>
  <table>
    <thead><tr><th>Net / Pair</th><th>Topology</th><th>Width (mil)</th><th>Target (Ω)</th><th>2D FVM (Ω)</th><th>Error (%)</th><th>Result</th></tr></thead>
    <tbody>${
      result.impedanceEvaluations.length
        ? result.impedanceEvaluations
            .map(
              e =>
                `<tr><td>${esc(e.label)}</td><td><code>${esc(e.topology)}</code></td><td>${e.widthMil}</td><td>${e.targetOhm}</td><td>${e.actualOhm}</td><td>${e.errorPct}%</td><td>${e.pass ? 'PASS' : 'FAIL'}</td></tr>`,
            )
            .join('\n')
        : '<tr><td colspan="7">No impedance evaluations executed.</td></tr>'
    }</tbody>
  </table>
  ${
    coupons.length
      ? `<h2>TDR Coupon Calibrations (measurement)</h2>
  <table>
    <thead><tr><th>Coupon ID</th><th>Topology</th><th>2D FVM (Ω)</th><th>Measured (Ω)</th><th>Target (Ω)</th><th>Model Delta (%)</th><th>Spec Delta (%)</th><th>Evidence</th></tr></thead>
    <tbody>${coupons
      .map(
        c =>
          `<tr><td><code>${esc(c.id)}</code></td><td><code>${esc(c.topology)}</code></td><td>${c.predictedOhm}</td><td>${c.measuredOhm}</td><td>${c.targetOhm}</td><td>${c.modelDeltaPct}%</td><td>${c.specDeltaPct}%</td><td><code>${esc(c.evidenceSource)}</code></td></tr>`,
      )
      .join('\n')}</tbody>
  </table>`
      : ''
  }
  <h2>Findings</h2>
  <table>
    <thead><tr><th>ID</th><th>Rule</th><th>Severity</th><th>Evidence</th><th>Details &amp; Suggestion</th></tr></thead>
    <tbody>${
      result.findings.length
        ? result.findings
            .map(
              f =>
                `<tr><td><code>${esc(f.id)}</code></td><td><code>${esc(f.ruleId)}</code></td><td><span class="sev-${esc(f.severity)}">${esc(f.severity)}</span></td><td><code>${esc(f.evidenceSource)}</code></td><td><strong>${esc(f.title)}</strong><br>${esc(f.observation)}<div class="suggestion">Suggestion: ${esc(f.suggestion)}</div></td></tr>`,
            )
            .join('\n')
        : '<tr><td colspan="5">No SI violations detected on verified checks.</td></tr>'
    }</tbody>
  </table>
  <h2>Skipped Checks (unverified)</h2>
  <table>
    <thead><tr><th>Check</th><th>Evidence</th><th>Reason</th></tr></thead>
    <tbody>${
      result.skippedChecks.length
        ? result.skippedChecks.map(s => `<tr><td><code>${esc(s.checkId)}</code></td><td><code>${esc(s.evidenceSource)}</code></td><td>${esc(s.reason)}</td></tr>`).join('\n')
        : '<tr><td colspan="3">None.</td></tr>'
    }</tbody>
  </table>
</body>
</html>
`;
  fs.writeFileSync(path.join(runDir, htmlName), html, 'utf8');
  return [htmlName, jsonName, mdName];
}
