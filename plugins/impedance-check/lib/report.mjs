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

export function writeSolveReports(runDir, solveResult) {
  const jsonName = 'impedance-table.json';
  const mdName = 'impedance-table.md';
  fs.writeFileSync(path.join(runDir, jsonName), `${JSON.stringify(solveResult, null, 2)}\n`, 'utf8');

  const isDiff = solveResult.topology.startsWith('diff');
  const zMain = isDiff ? solveResult.zDiffOhm : solveResult.z0Ohm;
  const lines = [
    '# Controlled Impedance Solution',
    '',
    `- **Stackup**: \`${solveResult.stackupId}\` (snapshot ${solveResult.snapshotDate})`,
    `- **Topology**: \`${solveResult.topology}\` (${solveResult.solderMaskEnabled ? 'with solder mask' : 'bare copper'})`,
    `- **Trace Width**: ${solveResult.widthMm} mm (${solveResult.widthMil} mil)${solveResult.spacingMm != null ? ` | **Spacing**: ${solveResult.spacingMm} mm (${solveResult.spacingMil} mil)` : ''}`,
    `- **2D FVM Impedance**: **${zMain} Ω** (tolerance ±10%: ${solveResult.toleranceBandOhm[0]}–${solveResult.toleranceBandOhm[1]} Ω)`,
    ...(isDiff ? [`- **Even / Odd / Common Mode**: Zeven=${solveResult.zEvenOhm} Ω, Zodd=${solveResult.zOddOhm} Ω, Zcomm=${solveResult.zCommonOhm} Ω`] : []),
    `- **Closed-Form Reference**: ${solveResult.closedFormRef.model} → ${isDiff ? solveResult.closedFormRef.zDiffOhm : solveResult.closedFormRef.z0Ohm} Ω`,
    `- **Grid / Evidence**: ${solveResult.grid} (fineStep=${solveResult.fineStepMm} mm) | \`${solveResult.evidenceSource}\``,
    '',
  ];
  fs.writeFileSync(path.join(runDir, mdName), `${lines.join('\n')}\n`, 'utf8');
  return [jsonName, mdName];
}

function renderKeepoutSvg(result) {
  const keepoutFindings = result.findings.filter(f => f.ruleId === 'SI-003' && f.rect);
  const splitFindings = result.findings.filter(f => f.ruleId === 'SI-001' && f.locationMm);
  const items = [];
  if (keepoutFindings.length === 0 && splitFindings.length === 0) {
    items.push('<text x="20" y="34" fill="#166534" font-size="13">No spatial keepout or reference-plane split violations detected.</text>');
  } else {
    let y = 26;
    for (const f of keepoutFindings.slice(0, 4)) {
      items.push(`<rect x="18" y="${y - 12}" width="16" height="16" fill="#fee2e2" stroke="#991b1b" stroke-width="1.5"/>`);
      items.push(`<text x="42" y="${y}" fill="#1f2937" font-size="12">SI-003 Keepout "${esc(f.keepout)}" copper on ${esc((f.layers || []).join(','))}</text>`);
      y += 24;
    }
    for (const f of splitFindings.slice(0, 4)) {
      items.push(`<circle cx="26" cy="${y - 4}" r="6" fill="#fef3c7" stroke="#92400e" stroke-width="1.5"/>`);
      items.push(`<text x="42" y="${y}" fill="#1f2937" font-size="12">SI-001 Plane split under "${esc(f.net)}" at (${f.locationMm.xMm}, ${f.locationMm.yMm}) mm</text>`);
      y += 24;
    }
  }
  const height = Math.max(60, 26 + (keepoutFindings.length + splitFindings.length) * 24);
  return `<svg xmlns="http://www.w3.org/2000/svg" width="640" height="${height}" viewBox="0 0 640 ${height}" style="background:#fff;border:1px solid #e5e7eb;border-radius:6px">${items.join('')}</svg>`;
}

export function writeBoardReports(runDir, result) {
  const jsonName = 'si-report.json';
  const mdName = 'si-report.md';
  const htmlName = 'si-report.html';

  fs.writeFileSync(path.join(runDir, jsonName), `${JSON.stringify(result, null, 2)}\n`, 'utf8');

  const md = [
    '# Controlled Impedance & Return-Path Report',
    '',
    `> **Provenance Notice**: ${result.notice}`,
    '',
    `- **Status**: \`${result.status}\` | **Stackup**: \`${result.stackupId}\` (snapshot ${result.snapshotDate})`,
    `- **Findings**: P0=${result.counts.P0}, P1=${result.counts.P1} | **Skipped (unverified)**: ${result.skippedChecks.length}`,
    '',
    '## Impedance Evaluations',
    '',
    ...(result.impedanceEvaluations.length
      ? [
          '| Net / Pair | Topology | Width (mil) | Target (Ω) | 2D FVM (Ω) | Error (%) | Pass |',
          '|---|---|---|---|---|---|---|',
          ...result.impedanceEvaluations.map(
            e => `| ${e.label} | ${e.topology} | ${e.widthMil} | ${e.targetOhm} | ${e.actualOhm} | ${e.errorPct}% | ${e.pass ? 'yes' : 'NO'} |`,
          ),
        ]
      : ['No impedance evaluations executed.']),
    '',
    '## Findings',
    '',
    ...(result.findings.length
      ? [
          '| ID | Rule | Severity | Evidence | Details |',
          '|---|---|---|---|---|',
          ...result.findings.map(f => `| ${f.id} | ${f.ruleId} | ${f.severity} | \`${f.evidenceSource}\` | ${f.title}: ${f.observation} |`),
        ]
      : ['No SI violations detected on verified checks.']),
    '',
    '## Skipped Checks (`unverified`)',
    '',
    ...(result.skippedChecks.length
      ? result.skippedChecks.map(s => `- \`${s.checkId}\` (\`${s.evidenceSource}\`): ${s.reason}`)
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
  body { font-family: system-ui, -apple-system, Segoe UI, sans-serif; max-width: 1040px; margin: 24px auto; padding: 0 16px; color: #1f2937; background: #fafafa; line-height: 1.5; }
  .notice { border-left: 4px solid #b45309; background: #fffbeb; padding: 12px 16px; margin-bottom: 18px; font-size: 0.92rem; }
  table { width: 100%; border-collapse: collapse; background: #fff; border: 1px solid #e5e7eb; margin: 12px 0 22px; font-size: 0.9rem; }
  th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid #e5e7eb; }
  th { background: #f3f4f6; }
  .sev-P0 { background: #fee2e2; color: #991b1b; padding: 2px 7px; border-radius: 4px; font-weight: 600; }
  .sev-P1 { background: #ffedd5; color: #9a3412; padding: 2px 7px; border-radius: 4px; font-weight: 600; }
  code { font-family: ui-monospace, Consolas, monospace; font-size: 0.85em; }
</style>
</head>
<body>
  <div class="notice"><strong>Provenance Notice:</strong> ${esc(result.notice)}</div>
  <h1>Controlled Impedance &amp; Return-Path Report</h1>
  <p>Status: <strong>${esc(result.status)}</strong> · Stackup: <code>${esc(result.stackupId)}</code> (${esc(result.snapshotDate)}) · P0=${result.counts.P0}, P1=${result.counts.P1}, Skipped=${result.skippedChecks.length}</p>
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
  <h2>Findings</h2>
  <table>
    <thead><tr><th>ID</th><th>Rule</th><th>Severity</th><th>Evidence</th><th>Details</th></tr></thead>
    <tbody>${
      result.findings.length
        ? result.findings
            .map(
              f =>
                `<tr><td><code>${esc(f.id)}</code></td><td><code>${esc(f.ruleId)}</code></td><td><span class="sev-${esc(f.severity)}">${esc(f.severity)}</span></td><td><code>${esc(f.evidenceSource)}</code></td><td><strong>${esc(f.title)}</strong><br>${esc(f.observation)}</td></tr>`,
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
