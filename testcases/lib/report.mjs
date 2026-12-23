// Terminal comparison table and the summary line.
const WIDE = /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff00-\uff60\uffe0-\uffe6]/u;
const width = s => [...s].reduce((n, ch) => n + (WIDE.test(ch) ? 2 : 1), 0);
const pad = (s, w) => s + ' '.repeat(Math.max(0, w - width(s)));
function clip(s, w) {
  const flat = String(s).replace(/\s+/g, ' ');
  let out = '';
  for (const ch of flat) {
    if (width(out + ch) > w - 1) return `${out}…`;
    out += ch;
  }
  return out;
}
const MARK = { pass: 'PASS', fail: 'FAIL', unverified: 'UNVERIFIED' };

export function renderCase(result) {
  const lines = [`\n== ${result.id} ${result.title}（${result.durationMs} ms）==`];
  const rows = result.checks.map(c => [c.scored === false ? `参考 ${MARK[c.status]}` : MARK[c.status], c.id, clip(c.expected, 38), clip(c.status === 'unverified' ? `${c.actual} [${c.reason}]` : c.actual, 46)]);
  const cols = [16, Math.max(4, ...rows.map(r => width(r[1]))), 38, 46];
  lines.push(['结果', '检查项', '预期', '实测'].map((h, i) => pad(h, cols[i])).join('  '));
  for (const r of rows) lines.push(r.map((cell, i) => pad(cell, cols[i])).join('  '));
  return lines.join('\n');
}

/** Scored checks only: a reference check (`scored: false`) is listed but neither passes nor fails a run. */
export function count(results) {
  const total = { pass: 0, fail: 0, unverified: 0 };
  for (const r of results) for (const c of r.checks) if (c.scored !== false) total[c.status] += 1;
  return total;
}

export function renderSummary(results, { offlineOnly }) {
  const total = count(results);
  const lines = [`\n通过 ${total.pass}　失败 ${total.fail}　未验证 ${total.unverified}`];
  const unverified = results.flatMap(r => r.checks.filter(c => c.status === 'unverified' && c.scored !== false).map(c => `  - ${c.id}：${c.reason}`));
  const reference = results.flatMap(r => r.checks.filter(c => c.scored === false));
  if (reference.length) lines.push(`参考项 ${reference.length} 条（记录但不计分）：${reference.map(c => `${c.id} ${MARK[c.status]}`).join('，')}`);
  if (unverified.length) lines.push('未验证（不算通过）：', ...unverified);
  if (offlineOnly) lines.push('已按 --offline 跳过需要真实模型的 live 部分，它们没有运行，也不算通过。');
  return lines.join('\n');
}
