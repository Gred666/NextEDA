// Offline report generator for manufacturing cross-check: diff.json, report.md, zero-external-link report.html.
import fs from 'node:fs';
import path from 'node:path';

function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function escapeMdCell(str) {
  return String(str ?? '')
    .replace(/\r?\n/g, ' ')
    .replace(/\|/g, '\\|');
}

const copperLine = c => `${c.padsChecked} pads and ${c.platedHoles} plated holes joined on a ${c.cellMm} mm grid; closest different nets ${c.closestGaps[0] ? `${c.closestGaps[0].nets.join(' / ')} at most ${c.closestGaps[0].gapMm} mm` : `more than ${2 * c.minGapMm} mm apart`}`;

export function renderMarkdownReport(result) {
  const lines = [
    '# Manufacturing Cross-Check Report',
    '',
    `> **Provenance Notice**: ${result.notice}`,
    '',
    `- **Status**: \`${result.status}\``,
    `- **Findings**: P0=${result.counts.P0}, P1=${result.counts.P1}, P2=${result.counts.P2}, P3=${result.counts.P3}`,
    `- **Skipped / Unverified Checks**: ${result.skippedChecks.length}`,
    `- **Copper Layers**: ${result.packSummary.copperLayerCount} | **Drills**: ${result.packSummary.totalDrillHoles} holes, ${result.packSummary.totalDrillSlots} slots`,
    `- **Board Outline**: ${result.packSummary.outlineBoundsMm ? `${result.packSummary.outlineBoundsMm.widthMm} x ${result.packSummary.outlineBoundsMm.heightMm} mm (closed=${result.packSummary.outlineClosed})` : 'missing'}`,
    `- **BOM / CPL**: ${result.packSummary.bomRowCount} BOM rows (${result.packSummary.bomEncoding ?? 'none'}), ${result.packSummary.cplRowCount} CPL rows (${result.packSummary.cplEncoding ?? 'none'})`,
    `- **Copper**: ${result.copper ? copperLine(result.copper) : 'nets not rebuilt, see skipped checks'}`,
    '',
  ];

  lines.push('## Findings', '');
  if (result.findings.length === 0) {
    lines.push('No manufacturing discrepancies detected on verified checks.', '');
  } else {
    lines.push('| ID | Rule | Severity | Evidence | Designators | Summary | Suggestion |');
    lines.push('|---|---|---|---|---|---|---|');
    for (const f of result.findings) {
      const des = f.designators.length ? escapeMdCell(f.designators.join(', ')) : '—';
      const summary = escapeMdCell(`${f.title}: ${f.observation}`);
      const suggestion = escapeMdCell(f.suggestion || '—');
      lines.push(`| ${escapeMdCell(f.id)} | ${escapeMdCell(f.ruleId)} | ${escapeMdCell(f.severity)} | \`${escapeMdCell(f.evidenceSource)}\` | ${des} | ${summary} | ${suggestion} |`);
    }
    lines.push('');
  }

  lines.push('## Skipped Checks (`unverified`)', '');
  if (result.skippedChecks.length === 0) {
    lines.push('None — all cross-check dimensions had required inputs.', '');
  } else {
    lines.push('| Check | Evidence | Reason |');
    lines.push('|---|---|---|');
    for (const s of result.skippedChecks) {
      lines.push(`| ${escapeMdCell(s.checkId)} | \`${escapeMdCell(s.evidenceSource)}\` | ${escapeMdCell(s.reason)} |`);
    }
    lines.push('');
  }

  return `${lines.join('\n')}\n`;
}

export function renderHtmlReport(result) {
  const statusClass = result.status === 'pass' ? 'status-pass' : result.status === 'incomplete' ? 'status-incomplete' : 'status-fail';

  const findingRows = result.findings.length
    ? result.findings
        .map(
          f => `<tr>
            <td><code>${escapeHtml(f.id)}</code></td>
            <td><code>${escapeHtml(f.ruleId)}</code></td>
            <td><span class="badge sev-${escapeHtml(f.severity)}">${escapeHtml(f.severity)}</span></td>
            <td><code>${escapeHtml(f.evidenceSource)}</code></td>
            <td>${escapeHtml(f.designators.join(', ') || '—')}</td>
            <td><strong>${escapeHtml(f.title)}</strong><br>${escapeHtml(f.observation)}<div class="hint">${escapeHtml(f.suggestion)}</div></td>
          </tr>`,
        )
        .join('\n')
    : '<tr><td colspan="6">No manufacturing discrepancies detected on verified checks.</td></tr>';

  const skippedRows = result.skippedChecks.length
    ? result.skippedChecks
        .map(
          s => `<tr>
            <td><code>${escapeHtml(s.checkId)}</code></td>
            <td><code>${escapeHtml(s.evidenceSource)}</code></td>
            <td>${escapeHtml(s.reason)}</td>
          </tr>`,
        )
        .join('\n')
    : '<tr><td colspan="3">None — all checks had required inputs.</td></tr>';

  const outlineDesc = result.packSummary.outlineBoundsMm
    ? `${result.packSummary.outlineBoundsMm.widthMm} × ${result.packSummary.outlineBoundsMm.heightMm} mm (${result.packSummary.outlineClosed ? 'closed' : 'OPEN'})`
    : 'missing';
  const closest = result.copper?.closestGaps[0];
  const closestDesc = !result.copper ? 'not checked' : closest ? `at most ${closest.gapMm} mm` : `> ${2 * result.copper.minGapMm} mm`;

  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>NextEDA Manufacturing Cross-Check Report</title>
<style>
  :root {
    color-scheme: light dark;
    font-family: system-ui, -apple-system, Segoe UI, sans-serif;
    --bg: #fafafa; --surface: #ffffff; --surface-muted: #f3f4f6; --border: #e5e7eb;
    --text: #1f2937; --text-muted: #4b5563; --label: #6b7280;
    --notice-bg: #fffbeb; --notice-border: #b45309;
    --pass-bg: #dcfce7; --pass-fg: #166534;
    --inc-bg: #fef3c7; --inc-fg: #92400e;
    --fail-bg: #fee2e2; --fail-fg: #991b1b;
    --p1-bg: #ffedd5; --p1-fg: #9a3412;
  }
  @media (prefers-color-scheme: dark) {
    :root {
      --bg: #111317; --surface: #181b21; --surface-muted: #20242c; --border: #2c323d;
      --text: #e5e7eb; --text-muted: #b0b7c3; --label: #9ca3af;
      --notice-bg: #292214; --notice-border: #d97706;
      --pass-bg: #143524; --pass-fg: #86efac;
      --inc-bg: #3b2a12; --inc-fg: #fcd34d;
      --fail-bg: #3b171b; --fail-fg: #fca5a5;
      --p1-bg: #3c2112; --p1-fg: #fdba74;
    }
  }
  body { margin: 24px auto; max-width: 1080px; padding: 0 16px; line-height: 1.5; color: var(--text); background: var(--bg); }
  .notice { border-left: 4px solid var(--notice-border); background: var(--notice-bg); padding: 12px 16px; margin-bottom: 20px; font-size: 0.92rem; }
  .header { display: flex; align-items: center; justify-content: space-between; gap: 16px; border-bottom: 1px solid var(--border); padding-bottom: 12px; }
  .status { font-weight: 700; padding: 4px 12px; border-radius: 999px; text-transform: uppercase; font-size: 0.85rem; }
  .status-pass { color: var(--pass-fg); background: var(--pass-bg); }
  .status-incomplete { color: var(--inc-fg); background: var(--inc-bg); }
  .status-fail { color: var(--fail-fg); background: var(--fail-bg); }
  .cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; margin: 16px 0 24px; }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 12px; }
  .card .label { font-size: 0.8rem; color: var(--label); }
  .card .val { font-size: 1.2rem; font-weight: 600; margin-top: 4px; }
  table { width: 100%; border-collapse: collapse; background: var(--surface); border: 1px solid var(--border); margin-bottom: 24px; font-size: 0.9rem; }
  th, td { text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); vertical-align: top; overflow-wrap: anywhere; }
  th { background: var(--surface-muted); font-weight: 600; }
  .badge { display: inline-block; padding: 2px 8px; border-radius: 4px; font-weight: 600; font-size: 0.8rem; }
  .sev-P0 { background: var(--fail-bg); color: var(--fail-fg); }
  .sev-P1 { background: var(--p1-bg); color: var(--p1-fg); }
  .sev-P2 { background: var(--inc-bg); color: var(--inc-fg); }
  .sev-P3 { background: var(--surface-muted); color: var(--text-muted); }
  .hint { color: var(--text-muted); font-size: 0.85rem; margin-top: 4px; }
  code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.85em; }
</style>
</head>
<body>
  <div class="notice"><strong>Provenance Notice:</strong> ${escapeHtml(result.notice)}</div>
  <div class="header">
    <h1>Manufacturing Cross-Check Report</h1>
    <span class="status ${statusClass}">${escapeHtml(result.status)}</span>
  </div>
  <div class="cards">
    <div class="card"><div class="label">P0 / P1 Findings</div><div class="val">${result.counts.P0} / ${result.counts.P1}</div></div>
    <div class="card"><div class="label">Skipped (unverified)</div><div class="val">${result.skippedChecks.length}</div></div>
    <div class="card"><div class="label">Copper Layers</div><div class="val">${result.packSummary.copperLayerCount}</div></div>
    <div class="card"><div class="label">Board Outline</div><div class="val">${escapeHtml(outlineDesc)}</div></div>
    <div class="card"><div class="label">Drills (Holes / Slots)</div><div class="val">${result.packSummary.totalDrillHoles} / ${result.packSummary.totalDrillSlots}</div></div>
    <div class="card"><div class="label">Closest Different Nets</div><div class="val">${escapeHtml(closestDesc)}</div></div>
  </div>
  <h2>Findings</h2>
  <table>
    <thead><tr><th>ID</th><th>Rule</th><th>Severity</th><th>Evidence</th><th>Designators</th><th>Details</th></tr></thead>
    <tbody>${findingRows}</tbody>
  </table>
  <h2>Skipped Checks (unverified)</h2>
  <table>
    <thead><tr><th>Check</th><th>Evidence</th><th>Reason</th></tr></thead>
    <tbody>${skippedRows}</tbody>
  </table>
</body>
</html>
`;
}

export function writeReportsToRunDir(runDir, result) {
  const diffPath = path.join(runDir, 'diff.json');
  const mdPath = path.join(runDir, 'report.md');
  const htmlPath = path.join(runDir, 'report.html');
  fs.writeFileSync(diffPath, `${JSON.stringify(result, null, 2)}\n`, 'utf8');
  fs.writeFileSync(mdPath, renderMarkdownReport(result), 'utf8');
  fs.writeFileSync(htmlPath, renderHtmlReport(result), 'utf8');
  return ['diff.json', 'report.html', 'report.md'];
}
