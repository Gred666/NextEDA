// Modified by NextEDA from easyeda-schematic-review-skill@e025efc (Apache-2.0); see PATCHES.md.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  readJson, writeJson, writeText, escapeHtml, skillVersion, fileEntry,
  fmtDuration, estimateTokens, numArg, pageLabelOf,
} from './lib/util.mjs';
import { loadMessages, t, localizeFinding } from './lib/i18n.mjs';

const ASSETS = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', 'assets');
const SEVERITIES = ['P0', 'P1', 'P2', 'P3'];

/** Evidence grade of a finding in the NextEDA scheme: deterministic rule/DRC output is `tool`, model judgement is `inference`. */
const EVIDENCE_SOURCE_BY_FINDING_SOURCE = { rule: 'tool', drc: 'tool', ai: 'inference' };

export function evidenceSourceOf(finding) {
  return EVIDENCE_SOURCE_BY_FINDING_SOURCE[finding?.source] ?? 'unverified';
}

function pct(v) {
  const n = Number(v);
  if (!Number.isFinite(n)) return '—';
  return `${Math.round(n * 100)}%`;
}

function msg(messages, key, fallback = '') {
  return messages[key] ?? fallback;
}

function buildPageLabels(model) {
  const labels = new Map();
  for (const page of Object.values(model.geometry?.pages || {})) {
    const label = pageLabelOf(page);
    const name = page?.pageName;
    if (name && !labels.has(name)) labels.set(name, label || name);
    // location.pages now carries unique labels / schematic-dimensioned keys;
    // index those too so duplicate page names across schematics stay distinct.
    if (label && !labels.has(label)) labels.set(label, label);
    const fileKey = page?.pageFileKey;
    if (fileKey && !labels.has(fileKey)) labels.set(fileKey, label || fileKey);
  }
  const current = model.geometry?.currentPage;
  if (current && !labels.has(current)) {
    labels.set(current, model.geometry?.currentSchematic ? `${model.geometry.currentSchematic} / ${current}` : current);
  }
  return labels;
}

function pageDisplayName(name, pageLabels) {
  return pageLabels.get(name) || name;
}

function normalizeTokens(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const input = numArg(raw.input ?? raw.inputTokens ?? raw.input_tokens, null);
  const output = numArg(raw.output ?? raw.outputTokens ?? raw.output_tokens, null);
  const total = numArg(raw.total ?? raw.totalTokens ?? raw.total_tokens, null);
  if (input == null && output == null) return null;
  const i = input ?? 0;
  const o = output ?? 0;
  return { input: i, output: o, total: total ?? (i + o) };
}

/** Best-effort token usage when the review session did not record exact counts. */
function estimateTokensUsed(outDir) {
  const progressFile = path.join(outDir, 'progress.json');
  const progress = fs.existsSync(progressFile) ? readJson(progressFile, {}) : {};
  const reviewed = new Set(Object.entries(progress)
    .filter(([, v]) => v && v.status === 'done').map(([k]) => k));
  const packetsManifest = readJson(path.join(outDir, 'packets', 'manifest.json'), {});
  let input = 0;
  if (reviewed.size) {
    for (const packet of packetsManifest.packets || []) {
      if (reviewed.has(packet.fileKey) || reviewed.has(packet.packet_id)) {
        input += Number(packet.estimated_tokens) || 0;
      }
    }
  }
  let output = 0;
  const aiDir = path.join(outDir, 'ai');
  if (fs.existsSync(aiDir)) {
    for (const file of fs.readdirSync(aiDir)) {
      if (!/^findings\.ai\..*\.json$/i.test(file)) continue;
      try { output += estimateTokens(fs.readFileSync(path.join(aiDir, file), 'utf8')); } catch { /* ignore */ }
    }
  }
  if (!input && !output) return null;
  return { input, output, total: input + output };
}

function readReviewMeta(outDir) {
  const manifest = readJson(path.join(outDir, 'manifest.json'), {});
  const context = readJson(path.join(outDir, 'review-context.json'), {});
  const model = context.model || process.env.SCHEMATIC_REVIEW_MODEL || manifest.model || 'unknown';
  const startedAt = context.startedAt || manifest.runAt || null;
  const endedAt = context.endedAt || new Date().toISOString();
  let durationMs = numArg(context.durationMs, null);
  if (durationMs == null && startedAt) {
    const start = Date.parse(startedAt);
    const end = Date.parse(endedAt);
    if (Number.isFinite(start) && Number.isFinite(end) && end >= start) durationMs = end - start;
  }
  let tokens = normalizeTokens(context.tokens || context.usage);
  let tokensEstimated = false;
  if (!tokens) {
    tokens = estimateTokensUsed(outDir);
    tokensEstimated = Boolean(tokens);
  }
  return { model, startedAt, endedAt, durationMs, tokens, tokensEstimated };
}

function fmtCount(n) {
  return Number.isFinite(n) ? n.toLocaleString('en-US') : '—';
}

function tokensText(review, messages) {
  const unknown = t(messages, 'report.meta.unknown');
  if (!review.tokens) return unknown;
  return `${t(messages, 'report.tokens.input')} ${fmtCount(review.tokens.input)} · ` +
    `${t(messages, 'report.tokens.output')} ${fmtCount(review.tokens.output)} · ` +
    `${t(messages, 'report.tokens.total')} ${fmtCount(review.tokens.total)}` +
    (review.tokensEstimated ? ` (${t(messages, 'report.tokens.estimated')})` : '');
}

function severityLabel(sev, messages) {
  const key = { P0: 'report.severity.p0', P1: 'report.severity.p1', P2: 'report.severity.p2', P3: 'report.severity.p3' }[sev];
  return key ? t(messages, key) : sev;
}

function categoryLabel(cat, messages) {
  return cat ? msg(messages, `report.category.${cat}`, cat) : msg(messages, 'report.category.other', 'other');
}

function evidenceRows(finding) {
  const rows = [];
  for (const e of finding.evidence || []) {
    if (e.kind === 'net') rows.push({ type: 'net', target: e.net || '—', detail: (e.pins || []).join(', ') });
    else if (e.kind === 'pin') rows.push({ type: 'pin', target: `${e.designator || e.uid || ''}.${e.pin || ''}`, detail: `${e.name || ''}${e.net ? ' → ' + e.net : ''}` });
    else if (e.kind === 'component') rows.push({ type: 'component', target: e.designator || e.uid || '—', detail: e.property ? `${e.property}=${e.value ?? ''}` : '' });
    else if (e.kind === 'drc') rows.push({ type: 'drc', target: e.name || '—', detail: `${e.rule || 'DRC'} ${e.primitiveId || ''}` });
    else if (e.kind === 'bom') rows.push({ type: 'bom', target: (e.designators || []).join(', '), detail: e.detail || '' });
    else rows.push({ type: e.kind || 'evidence', target: '—', detail: '' });
  }
  return rows;
}

function renderEvidenceTable(finding, messages) {
  const rows = evidenceRows(finding);
  if (!rows.length) return '';
  const labels = ['report.evidence.target', 'report.evidence.type', 'report.evidence.detail'].map(k => escapeHtml(t(messages, k)));
  return `<table class="evidence"><thead><tr><th>${labels[0]}</th><th>${labels[1]}</th><th>${labels[2]}</th></tr></thead><tbody>${
    rows.map(r => `<tr><td data-label="${labels[0]}" class="mono" data-copy="${escapeHtml(r.target)}" title="${escapeHtml(t(messages, 'report.copy'))}">${escapeHtml(r.target)}</td><td data-label="${labels[1]}" class="type">${escapeHtml(msg(messages, `report.kind.${r.type}`, r.type))}</td><td data-label="${labels[2]}" class="mono">${escapeHtml(r.detail)}</td></tr>`).join('')
  }</tbody></table>`;
}

function screenshotHtml(finding, { selfContained, outDir, messages }) {
  const shot = (finding.screenshots || [])[0];
  if (!shot?.file) return '';
  const abs = path.join(outDir, shot.file);
  let src = shot.file.split(path.sep).join('/');
  if (selfContained && fs.existsSync(abs)) {
    src = `data:image/svg+xml;base64,${fs.readFileSync(abs).toString('base64')}`;
  }
  return `<figure class="shot">
    <img src="${escapeHtml(src)}" alt="${escapeHtml(finding.title)}" loading="lazy">
    ${shot.caption ? `<figcaption>${escapeHtml(shot.caption)}</figcaption>` : ''}
  </figure>`;
}

function enhancementList(f) {
  return Array.isArray(f.aiEnhancements) && f.aiEnhancements.length
    ? f.aiEnhancements
    : (f.aiEnhancement ? [f.aiEnhancement] : []);
}

function renderFinding(f, opts) {
  const { messages, selfContained, outDir, idx, pageLabels, compact } = opts;
  const loc = f.location || {};
  const pages = (loc.pages || []).map(p => pageDisplayName(p, pageLabels));
  const designators = loc.designators || [];
  const nets = loc.nets || [];
  const search = [f.title, f.ruleId, f.category, ...designators, ...nets, ...(loc.pages || []), ...pages].join(' ').toLowerCase();
  const sev = String(f.severity || 'P3');
  const sourceLabel = t(messages, `report.source.${f.source || 'rule'}`);
  const shot = screenshotHtml(f, { selfContained, outDir, messages });
  const missingReason = !shot && f.screenshotPlaceholder
    ? (f.screenshotPlaceholder || (pages.length ? t(messages, 'report.screenshot.otherPage') : t(messages, 'report.screenshot.unavailable')))
    : '';
  const fields = [
    ['f-obs', 'report.observation', f.observation],
    ['f-imp', 'report.impact', f.impact],
    ['f-sug', 'report.suggestion', f.suggestion],
  ].filter(([, , text]) => text && String(text).trim());
  const fieldsHtml = fields.length
    ? `<dl class="fields">${fields.map(([cls, key, text]) => `<div class="field ${cls}"><dt>${escapeHtml(t(messages, key))}</dt><dd>${escapeHtml(text)}</dd></div>`).join('')}</dl>`
    : '';
  const aiHtml = enhancementList(f).map(e => `<div class="ai-note"><span class="ai-label">${escapeHtml(t(messages, 'report.ai.note'))}</span>${
    [e.observation, e.impact, e.suggestion].filter(x => x && String(x).trim()).map(x => `<p>${escapeHtml(x)}</p>`).join('')
  }</div>`).join('');
  const evidence = renderEvidenceTable(f, messages);
  const locChips = [
    pages.length ? `<span class="loc-chip"><span>${escapeHtml(t(messages, 'report.location.page'))}</span>${escapeHtml(pages.join('、'))}</span>` : '',
    designators.length ? `<span class="loc-chip" data-copy="${escapeHtml(designators.join(', '))}"><span>${escapeHtml(t(messages, 'report.location.designators'))}</span><b class="mono">${escapeHtml(designators.join(', '))}</b></span>` : '',
    nets.length ? `<span class="loc-chip" data-copy="${escapeHtml(nets.join(', '))}"><span>${escapeHtml(t(messages, 'report.location.nets'))}</span><b class="mono">${escapeHtml(nets.join(', '))}</b></span>` : '',
  ].filter(Boolean).join('');
  const chips = [
    f.ruleId ? `<span class="chip rule">${escapeHtml(f.ruleId)}</span>` : '',
    `<span class="chip">${escapeHtml(categoryLabel(f.category, messages))}</span>`,
    f.source === 'ai' ? `<span class="chip ai">${escapeHtml(sourceLabel)}</span>` : `<span class="chip">${escapeHtml(sourceLabel)}</span>`,
    f.confidence ? `<span class="chip">${escapeHtml(msg(messages, `report.confidence.${f.confidence}`, f.confidence))}</span>` : '',
  ].join('');
  const reviewLabel = t(messages, 'report.review.label');
  const statusButtons = ['pending', 'confirmed', 'waived'].map((s, i) =>
    `<button class="review-state-btn" data-status="${s}" aria-pressed="${i === 0 ? 'true' : 'false'}">${escapeHtml(t(messages, `report.review.status.${s}`))}</button>`).join('');
  return `<article class="finding sev-${escapeHtml(sev.toLowerCase())}${compact ? ' compact' : ''}" id="${escapeHtml(f.id)}" data-id="${escapeHtml(f.id)}" data-finding-key="${escapeHtml(f.findingKey || f.id)}" data-severity="${escapeHtml(sev)}" data-category="${escapeHtml(f.category || '')}" data-page="${escapeHtml((loc.pages || [])[0] || '')}" data-shot="${shot ? '1' : '0'}" data-search="${escapeHtml(search)}" data-index="${idx}">
    <header class="finding-head">
      <button class="finding-toggle" type="button" aria-expanded="false" aria-label="${escapeHtml(t(messages, 'report.group.expand'))}"><svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3l5 5-5 5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg></button>
      <span class="sev-badge">${escapeHtml(sev)} <em>${escapeHtml(severityLabel(sev, messages).replace(/^P\d\s*/, ''))}</em></span>
      <h3 class="finding-title">${escapeHtml(f.title)}</h3>
      <span class="finding-chips">${chips}</span>
      <span class="status-pill" data-status="pending">${escapeHtml(t(messages, 'report.review.status.pending'))}</span>
      <span class="finding-id">${escapeHtml(f.id)}</span>
    </header>
    ${compact && f.observation ? `<p class="finding-summary">${escapeHtml(f.observation)}</p>` : ''}
    <div class="finding-body${shot ? ' has-media' : ''}">
      <div class="finding-main">
        ${fieldsHtml}
        ${aiHtml}
        ${evidence ? `<div class="evidence-block"><h4>${escapeHtml(t(messages, 'report.evidence'))}</h4>${evidence}</div>` : ''}
        ${locChips ? `<div class="loc-chips">${locChips}</div>` : ''}
        ${missingReason ? `<p class="shot-missing">${escapeHtml(missingReason)}</p>` : ''}
      </div>
      ${shot ? `<div class="finding-media">${shot}</div>` : ''}
    </div>
    <footer class="finding-foot">
      <span class="review-label">${escapeHtml(reviewLabel)}</span>
      <span class="segmented" role="group" aria-label="${escapeHtml(reviewLabel)}">${statusButtons}</span>
      <input class="review-note" type="text" placeholder="${escapeHtml(t(messages, 'report.review.notePlaceholder'))}" aria-label="${escapeHtml(t(messages, 'report.review.note'))}">
      <button class="btn btn-sm copy-link" type="button">${escapeHtml(t(messages, 'report.review.copyLink'))}</button>
    </footer>
  </article>`;
}

function renderVerdict(counts, messages) {
  const level = counts.P0 ? ['p0', 'report.verdict.blocker', counts.P0, '!']
    : counts.P1 ? ['p1', 'report.verdict.major', counts.P1, '!']
      : counts.P2 ? ['p2', 'report.verdict.minor', counts.P2, 'i']
        : counts.P3 ? ['p3', 'report.verdict.info', counts.P3, 'i']
          : ['ok', 'report.verdict.clean', 0, '✓'];
  const [cls, key, count, icon] = level;
  const text = t(messages, key).replace('{count}', `<b>${count}</b>`);
  return `<h1 class="verdict ${cls}"><span class="verdict-icon" aria-hidden="true">${icon}</span><span>${text}</span></h1>`;
}

function renderSeverityBar(counts, openCount, messages) {
  const total = SEVERITIES.reduce((n, s) => n + (counts[s] || 0), 0);
  const segments = SEVERITIES.filter(s => counts[s] > 0)
    .map(s => `<span class="${s.toLowerCase()}" style="flex-grow:${counts[s]}" title="${escapeHtml(severityLabel(s, messages))} ${counts[s]}"></span>`).join('');
  const legend = SEVERITIES.map(s =>
    `<li class="${s.toLowerCase()}"><i></i>${escapeHtml(severityLabel(s, messages))} <b>${counts[s] || 0}</b></li>`).join('');
  return `<div class="sev-bar" role="img" aria-label="${escapeHtml(t(messages, 'report.filters.severity'))}: ${total}">${segments}</div>
    <ul class="sev-legend">${legend}<li class="open"><i></i>${escapeHtml(t(messages, 'report.severity.open'))} <b>${openCount}</b></li></ul>`;
}

function coverageHtml(data, model, messages) {
  const c = data.coverage || {};
  const reviewed = (c.packetsReviewed || []).length;
  const failed = (c.packetsFailed || []).length;
  const skipped = (c.packetsSkipped || []).length;
  const omittedDetail = Object.entries(c.omittedByRule || {}).map(([k, n]) => `${k}: ${n}`).join(', ');
  const skippedRules = (c.skippedRules || []).map(r => r.ruleId).join(', ');
  const rows = [
    [t(messages, 'report.coverage.packets'), `${reviewed}`, [failed ? `${t(messages, 'report.coverage.failed')} ${failed}` : '', skipped ? `${t(messages, 'report.coverage.unreviewed')} ${skipped}` : ''].filter(Boolean).join(' · ')],
    [t(messages, 'report.coverage.problems'), `${(data.findings || []).length}`, ''],
    [t(messages, 'report.coverage.openQuestions'), `${(data.openQuestions || []).length}`, ''],
    [t(messages, 'report.coverage.suppressed'), `${c.suppressedFindings || 0}`, ''],
    [t(messages, 'report.coverage.omittedCount'), `${c.omittedFindings || 0}`, omittedDetail],
    [t(messages, 'report.coverage.skipped'), skippedRules || '—', (c.skippedRules || []).map(r => r.reason).join('; ')],
  ];
  const meter = (labelKey, value) => `<div class="cov-meter"><div class="row"><span>${escapeHtml(t(messages, labelKey))}</span><b>${pct(value)}</b></div><div class="meter"><span style="width:${Math.round(Math.max(0, Math.min(1, Number(value) || 0)) * 100)}%"></span></div></div>`;
  return `<h2>${escapeHtml(t(messages, 'report.coverage'))}</h2>
    ${meter('report.coverage.componentsLabel', c.componentPercent)}
    ${meter('report.coverage.netsLabel', c.netPercent)}
    <dl class="cov-list">${rows.map(([k, v, sub]) => `<dt>${escapeHtml(k)}</dt><dd>${escapeHtml(v)}${sub ? `<small>${escapeHtml(sub)}</small>` : ''}</dd>`).join('')}</dl>
    <p class="cov-note">${escapeHtml(t(messages, 'report.coverage.note'))}</p>`;
}

function matrixTable(rows, { type, title, hint, messages }) {
  if (!rows.length) return '';
  const head = SEVERITIES.map(s => `<th class="${s.toLowerCase()}">${s}</th>`).join('');
  const body = rows.map(r => {
    const cells = SEVERITIES.map(s => {
      const n = r.counts[s] || 0;
      return `<td class="${s.toLowerCase()} ${n ? 'heat' : 'zero'}">${n}</td>`;
    }).join('');
    const attrs = r.key ? ` data-filter-type="${type}" data-filter-value="${escapeHtml(r.key)}" tabindex="0"` : '';
    return `<tr${attrs} aria-selected="false"><td>${escapeHtml(r.label)}</td>${cells}<td class="total">${r.total}</td></tr>`;
  }).join('');
  return `<div class="card"><div class="dash-head"><h2>${escapeHtml(title)}</h2><span>${escapeHtml(hint)}</span></div>
    <table class="matrix"><thead><tr><th>${escapeHtml(t(messages, type === 'category' ? 'report.filters.category' : 'report.filters.page'))}</th>${head}<th>${escapeHtml(t(messages, 'report.matrix.total'))}</th></tr></thead><tbody>${body}</tbody></table></div>`;
}

function matrixRows(findings, keyOf, labelOf) {
  const map = new Map();
  for (const f of findings) {
    const key = keyOf(f);
    const id = key || '';
    if (!map.has(id)) map.set(id, { key, label: labelOf(f, key), counts: { P0: 0, P1: 0, P2: 0, P3: 0 }, total: 0 });
    const row = map.get(id);
    if (SEVERITIES.includes(f.severity)) row.counts[f.severity]++;
    row.total++;
  }
  return [...map.values()].sort((a, b) =>
    (b.counts.P0 + b.counts.P1) - (a.counts.P0 + a.counts.P1) || b.total - a.total || a.label.localeCompare(b.label));
}

function renderGroup(group, opts) {
  const { messages } = opts;
  const cards = group.items.map((f, i) => renderFinding(f, { ...opts, idx: i, compact: group.compact })).join('\n');
  const actions = group.compact
    ? `<span class="group-actions"><button class="btn btn-sm group-action-btn" type="button" data-action="expand">${escapeHtml(t(messages, 'report.group.expand'))}</button> <button class="btn btn-sm group-action-btn" type="button" data-action="collapse">${escapeHtml(t(messages, 'report.group.collapse'))}</button></span>`
    : '';
  return `<div class="group ${group.cls}" data-group="${group.key}">
    <div class="group-head"><span class="group-title">${escapeHtml(group.title)}</span><span class="group-count">${group.items.length}</span><span class="group-hint">${escapeHtml(group.hint)}</span>${actions}</div>
    ${cards}
  </div>`;
}

function renderQuestions(questions, coverage, messages) {
  if (!questions.length) return '';
  const omitted = coverage?.omittedQuestions || 0;
  const items = questions.map((q, i) => {
    const text = typeof q === 'string' ? q : q.question;
    const why = typeof q === 'string' ? '' : q.why;
    const related = (typeof q === 'string' ? [] : (q.related || [])).map(r => `<span class="chip mono">${escapeHtml(r)}</span>`).join('');
    return `<li class="card q-item"><span class="q-num">${i + 1}</span><div><p class="q-text">${escapeHtml(text)}</p>${why ? `<p class="q-why"><span class="muted">${escapeHtml(t(messages, 'report.questions.why'))}</span>${escapeHtml(why)}</p>` : ''}${related ? `<div class="q-related">${related}</div>` : ''}</div></li>`;
  }).join('');
  const more = omitted ? `<small>${escapeHtml(t(messages, 'report.questions.omitted', { count: omitted }))}</small>` : '';
  return `<section class="section" id="questions"><h2>${escapeHtml(t(messages, 'report.questions'))}<small>${escapeHtml(t(messages, 'report.questions.count', { count: questions.length }))}${more ? ` · ${more}` : ''}</small></h2><ol class="q-list">${items}</ol></section>`;
}

function renderLimits(messages) {
  const items = ['datasheet', 'calc', 'pcb', 'safety'].map(k =>
    `<div class="card limit-item"><h3>${escapeHtml(t(messages, `report.limits.${k}.title`))}</h3><p>${escapeHtml(t(messages, `report.limits.${k}.body`))}</p></div>`).join('');
  return `<section class="section" id="limits"><h2>${escapeHtml(t(messages, 'report.limits'))}<small>${escapeHtml(t(messages, 'report.limits.sub'))}</small></h2>
    <div class="limits-grid">${items}</div>
    <p class="limits-note">${escapeHtml(t(messages, 'report.limits.note'))}</p></section>`;
}

function appendixFiles(outDir) {
  const rels = ['design.enet', 'bom.csv', 'drc.json', 'pins.json', 'geometry.json', 'model.json', 'lint.json', 'findings.final.json', 'manifest.json', 'review-context.json'];
  return rels.map(rel => fileEntry(outDir, rel, 'file')).filter(Boolean);
}

function renderAppendix(data, model, messages, outDir) {
  const skipped = data.coverage?.skippedRules || [];
  const drc = model.drc || [];
  const comps = model.components || [];
  const nets = model.nets || [];
  const pins = comps.reduce((n, c) => n + (c.pins?.length || 0), 0);
  const files = appendixFiles(outDir);
  const shots = fs.existsSync(path.join(outDir, 'screenshots'))
    ? fs.readdirSync(path.join(outDir, 'screenshots')).filter(f => f.endsWith('.svg')).length : 0;
  const sourceRows = [
    ['mode', model.source?.mode], ['project', model.source?.project], ['board', model.source?.board],
    ['schematic', model.source?.schematic], ['netlistType', model.source?.netlistType], ['netlistVersion', model.source?.netlistVersion],
  ].filter(([, v]) => v != null && v !== '');
  const unit = (n, key) => `${n} ${t(messages, key)}`;
  return `<section class="section" id="appendix"><h2>${escapeHtml(t(messages, 'report.appendix'))}</h2>
    <details class="card details-card"><summary>${escapeHtml(t(messages, 'report.appendix.model'))} · ${escapeHtml(`${unit(comps.length, 'report.unit.components')} / ${unit(nets.length, 'report.unit.nets')} / ${unit(pins, 'report.unit.pins')}`)}</summary>
      <div class="details-body"><table class="kv-table"><tbody>${sourceRows.map(([k, v]) => `<tr><th>${escapeHtml(k)}</th><td class="mono">${escapeHtml(String(v))}</td></tr>`).join('')}</tbody></table></div>
    </details>
    <details class="card details-card"><summary>${escapeHtml(t(messages, 'report.appendix.coverageDetail'))} · ${escapeHtml(t(messages, 'report.coverage.skipped'))} ${skipped.length}</summary>
      <div class="details-body">${skipped.length ? `<table class="kv-table"><thead><tr><th>Rule</th><th>Reason</th></tr></thead><tbody>${skipped.map(s => `<tr><td class="mono">${escapeHtml(s.ruleId)}</td><td>${escapeHtml(s.reason)}</td></tr>`).join('')}</tbody></table>` : `<p class="muted">—</p>`}</div>
    </details>
    <details class="card details-card"><summary>${escapeHtml(t(messages, 'report.appendix.drc'))} (${drc.length})</summary>
      <div class="details-body"><pre>${escapeHtml(JSON.stringify(drc, null, 2)).slice(0, 20000) || '[]'}</pre></div>
    </details>
    <details class="card details-card"><summary>${escapeHtml(t(messages, 'report.appendix.files'))} · ${escapeHtml(`${unit(files.length, 'report.unit.files')} + ${unit(shots, 'report.unit.screenshots')}`)}</summary>
      <div class="details-body"><table class="kv-table"><thead><tr><th>${escapeHtml(t(messages, 'report.appendix.path'))}</th><th>${escapeHtml(t(messages, 'report.appendix.bytes'))}</th><th>${escapeHtml(t(messages, 'report.appendix.sha256'))}</th></tr></thead><tbody>${
        files.map(f => `<tr><td class="mono">${escapeHtml(f.path)}</td><td class="num">${escapeHtml(String(f.bytes ?? '—'))}</td><td class="mono">${escapeHtml(String(f.sha256 || '').slice(0, 12))}</td></tr>`).join('')
      }</tbody></table></div>
    </details>
  </section>`;
}

export function renderReport(options = {}) {
  const outDir = options.outDir;
  const lang = options.lang || 'zh';
  const messages = loadMessages(lang);
  const data = readJson(path.join(outDir, 'findings.final.json'));
  const model = readJson(path.join(outDir, 'model.json'));
  data.findings = (data.findings || []).map(f => f.source === 'rule' ? localizeFinding(f, lang, messages) : f);
  const selfContained = Boolean(options.selfContained);
  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of data.findings) if (SEVERITIES.includes(f.severity)) counts[f.severity]++;
  const total = data.findings.length;
  const openQuestions = data.openQuestions || [];
  const css = fs.readFileSync(path.join(ASSETS, 'report.css'), 'utf8');
  const js = fs.readFileSync(path.join(ASSETS, 'report.js'), 'utf8');
  const date = new Date(data.generatedAt || Date.now()).toLocaleString(lang === 'en' ? 'en-US' : 'zh-CN');
  const categories = [...new Set(data.findings.map(f => f.category).filter(Boolean))].sort();
  const pageLabels = buildPageLabels(model);
  const pageOptions = [...new Set(data.findings.flatMap(f => f.location?.pages || []))]
    .map(raw => ({ raw, label: pageDisplayName(raw, pageLabels) }))
    .sort((a, b) => a.label.localeCompare(b.label));
  const review = readReviewMeta(outDir);
  const coverage = data.coverage || {};

  const groups = [
    { key: 'critical', cls: 'g-critical', compact: false, items: data.findings.filter(f => f.severity === 'P0' || f.severity === 'P1'), title: t(messages, 'report.group.critical'), hint: t(messages, 'report.group.critical.hint') },
    { key: 'minor', cls: 'g-minor', compact: true, items: data.findings.filter(f => f.severity === 'P2'), title: t(messages, 'report.group.minor'), hint: t(messages, 'report.group.minor.hint') },
    { key: 'info', cls: 'g-info', compact: true, items: data.findings.filter(f => !['P0', 'P1', 'P2'].includes(f.severity)), title: t(messages, 'report.group.info'), hint: t(messages, 'report.group.info.hint') },
  ].filter(g => g.items.length);
  const renderOpts = { messages, selfContained, outDir, pageLabels };
  const groupsHtml = groups.map(g => renderGroup(g, renderOpts)).join('\n');
  const catMatrix = matrixTable(matrixRows(data.findings, f => f.category || '', f => categoryLabel(f.category, messages)), { type: 'category', title: t(messages, 'report.matrix.category'), hint: t(messages, 'report.matrix.hint'), messages });
  const pageMatrix = matrixTable(matrixRows(data.findings, f => (f.location?.pages || [])[0] || '', (f, key) => key ? pageDisplayName(key, pageLabels) : t(messages, 'report.matrix.unknownPage')), { type: 'page', title: t(messages, 'report.matrix.page'), hint: t(messages, 'report.matrix.hint'), messages });

  const metaItems = [
    [t(messages, 'report.meta.project'), model.source?.project],
    [t(messages, 'report.meta.board'), model.source?.board],
    [t(messages, 'report.meta.schematic'), model.source?.schematic],
    [t(messages, 'report.meta.mode'), msg(messages, `report.mode.${data.mode}`, data.mode)],
    [t(messages, 'report.meta.date'), date],
    [t(messages, 'report.meta.model'), review.model],
    [t(messages, 'report.meta.duration'), review.durationMs != null ? fmtDuration(review.durationMs) : t(messages, 'report.meta.unknown')],
    [t(messages, 'report.meta.tokens'), tokensText(review, messages)],
  ].filter(([, v]) => v != null && v !== '' && v !== 'unknown');
  const banners = [
    coverage.partial ? `<div class="banner"><strong>!</strong><span>${escapeHtml(t(messages, 'report.partial', { reason: coverage.partialReason || 'AI 包未全部完成' }))}</span></div>` : '',
    coverage.scope ? `<div class="banner"><strong>i</strong><span>${escapeHtml(t(messages, 'report.scope'))}: ${escapeHtml(coverage.scope)}</span></div>` : '',
    (model.warnings || []).length ? `<div class="banner"><strong>i</strong><span>${escapeHtml(model.warnings.join('；'))}</span></div>` : '',
  ].filter(Boolean).join('');

  const pills = [
    `<button class="sev-pill" type="button" data-severity="all" aria-pressed="true">${escapeHtml(t(messages, 'report.filters.all'))} <b>${total}</b></button>`,
    ...SEVERITIES.map(s => `<button class="sev-pill ${s.toLowerCase()}" type="button" data-severity="${s}" aria-pressed="false"><i></i>${s} <b>${counts[s] || 0}</b></button>`),
  ].join('');
  const filterControls = `<select id="filter-category" class="select" aria-label="${escapeHtml(t(messages, 'report.filters.category'))}"><option value="all">${escapeHtml(t(messages, 'report.filters.category'))}</option>${categories.map(c => `<option value="${escapeHtml(c)}">${escapeHtml(categoryLabel(c, messages))}</option>`).join('')}</select>
    <select id="filter-page" class="select" aria-label="${escapeHtml(t(messages, 'report.filters.page'))}"><option value="all">${escapeHtml(t(messages, 'report.filters.page'))}</option>${pageOptions.map(p => `<option value="${escapeHtml(p.raw)}">${escapeHtml(p.label)}</option>`).join('')}</select>
    <select id="filter-status" class="select" aria-label="${escapeHtml(t(messages, 'report.filters.status'))}"><option value="all">${escapeHtml(t(messages, 'report.filters.status'))}</option>${['pending', 'confirmed', 'waived'].map(s => `<option value="${s}">${escapeHtml(t(messages, `report.review.status.${s}`))}</option>`).join('')}</select>
    <button id="only-shots" class="toggle-chip" type="button" aria-pressed="false">${escapeHtml(t(messages, 'report.filters.onlyShots'))}</button>
    <button id="toggle-all" class="btn btn-sm" type="button" data-state="collapsed">${escapeHtml(t(messages, 'report.expandAll'))}</button>
    <button id="clear-filters" class="btn btn-sm" type="button">${escapeHtml(t(messages, 'report.filters.clear'))}</button>
    <span class="visible-count">${escapeHtml(t(messages, 'report.filters.showing', { shown: '%S%', total })).replace('%S%', `<b id="visible-count">${total}</b>`)}</span>`;

  const embedded = {
    runId: data.runId,
    skillVersion: data.skillVersion,
    lang,
    findings: data.findings.map(f => ({ id: f.id, findingKey: f.findingKey, severity: f.severity, category: f.category, title: f.title })),
    i18n: {
      copied: t(messages, 'report.copied'), copiedLink: t(messages, 'report.copiedLink'),
      storageFailed: t(messages, 'report.review.localStorageFailed'),
      minutesTitle: t(messages, 'report.minutes.title'), minutesRun: t(messages, 'report.minutes.run'),
      minutesGenerated: t(messages, 'report.minutes.generated'), minutesStatus: t(messages, 'report.minutes.status'),
      minutesNote: t(messages, 'report.minutes.note'),
      statusPending: t(messages, 'report.review.status.pending'), statusConfirmed: t(messages, 'report.review.status.confirmed'),
      statusWaived: t(messages, 'report.review.status.waived'),
      progress: t(messages, 'report.review.progress'),
      expandAll: t(messages, 'report.expandAll'), collapseAll: t(messages, 'report.collapseAll'),
    },
  };
  const projectLabel = [model.source?.project, model.source?.board].filter(Boolean).join(' · ');
  const brandSub = projectLabel || model.source?.schematic || data.runId || '';
  const html = `<!DOCTYPE html>
<html lang="${lang === 'en' ? 'en' : 'zh-CN'}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escapeHtml(t(messages, 'report.title'))} · ${escapeHtml(data.runId || '')}</title>
<style>${css}</style>
</head>
<body class="lang-${lang === 'en' ? 'en' : 'zh'}">
<header class="topbar">
  <div class="topbar-inner">
    <div class="brand">
      <span class="brand-mark" aria-hidden="true"><svg viewBox="0 0 20 20" width="16" height="16"><path d="M4 10.5l4 4 8-9" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/></svg></span>
      <div class="brand-text"><div class="brand-title">${escapeHtml(t(messages, 'report.title'))}</div><div class="brand-sub">${escapeHtml(brandSub)}</div></div>
    </div>
    <div class="sev-pills" role="group" aria-label="${escapeHtml(t(messages, 'report.filters.severity'))}">${pills}</div>
    <div class="topbar-tools">
      <label class="search"><input id="search" type="search" placeholder="${escapeHtml(t(messages, 'report.search.placeholder'))}" aria-label="${escapeHtml(t(messages, 'report.search.placeholder'))}"></label>
      <span class="progress" title="${escapeHtml(t(messages, 'report.review.label'))}"><span id="progress-text">0 / ${total}</span><span class="progress-bar"><b id="progress-fill"></b></span></span>
      <button id="export-minutes" class="btn btn-primary" type="button">${escapeHtml(t(messages, 'report.review.export'))}</button>
    </div>
  </div>
</header>
<main class="container">
  <section class="hero" id="overview">
    <div class="card hero-main">
      <p class="eyebrow">${escapeHtml(t(messages, 'report.overview'))}</p>
      ${renderVerdict(counts, messages)}
      ${renderSeverityBar(counts, openQuestions.length, messages)}
      <dl class="meta">${metaItems.map(([k, v]) => `<div><dt>${escapeHtml(k)}</dt><dd>${escapeHtml(String(v))}</dd></div>`).join('')}</dl>
      <nav class="jumps"><a href="#findings">${escapeHtml(t(messages, 'report.findings'))}</a><a href="#questions">${escapeHtml(t(messages, 'report.questions'))}</a><a href="#limits">${escapeHtml(t(messages, 'report.limits'))}</a><a href="#coverage">${escapeHtml(t(messages, 'report.coverage'))}</a><a href="#appendix">${escapeHtml(t(messages, 'report.appendix'))}</a></nav>
      <p class="disclaimer">⚠ ${escapeHtml(t(messages, 'report.disclaimer'))}</p>
      <p class="disclaimer">${escapeHtml(t(messages, 'report.evidenceSources'))}</p>
      <p class="disclaimer">${escapeHtml(t(messages, 'report.passNotice'))}</p>
      ${banners}
    </div>
    <aside class="card hero-side" id="coverage">${coverageHtml(data, model, messages)}</aside>
  </section>

  ${catMatrix || pageMatrix ? `<section class="dash" id="matrix">${catMatrix}${pageMatrix}</section>` : ''}

  <section id="findings">
    <div class="section-head"><h2>${escapeHtml(t(messages, 'report.findings'))}</h2><div class="filters">${filterControls}</div></div>
    <div id="storage-hint" class="banner" hidden><strong>!</strong><span>${escapeHtml(t(messages, 'report.review.localStorageFailed'))}</span></div>
    ${total ? groupsHtml : `<div class="empty-state"><strong>${escapeHtml(t(messages, 'report.empty'))}</strong>${escapeHtml(t(messages, 'report.empty.hint'))}</div>`}
    <div id="filter-empty" class="empty-state" hidden><strong>${escapeHtml(t(messages, 'report.filterEmpty'))}</strong>${escapeHtml(t(messages, 'report.filterEmpty.hint'))}</div>
  </section>
  ${renderQuestions(openQuestions, coverage, messages)}
  ${renderLimits(messages)}
  ${renderAppendix(data, model, messages, outDir)}
  <footer class="report-footer">${escapeHtml(t(messages, 'report.footer', {
    version: data.skillVersion || skillVersion(),
    runId: data.runId || '',
    ruleVersion: '1.0',
    model: review.model,
  }))}</footer>
</main>
<div id="lightbox" class="lightbox" hidden><button class="lightbox-close" type="button" aria-label="${escapeHtml(t(messages, 'report.lightbox.close'))}">×</button><img id="lightbox-img" alt=""><span class="lightbox-hint">${escapeHtml(t(messages, 'report.lightbox.hint'))}</span></div>
<div id="toast" class="toast"></div>
<script>window.__REPORT__ = ${JSON.stringify(embedded).replace(/</g, '\\u003c')};</script>
<script>${js}</script>
</body>
</html>`;
  const htmlFile = path.join(outDir, 'report.html');
  writeText(htmlFile, html);

  const artifacts = [
    fileEntry(outDir, 'report.html', 'report'),
    fileEntry(outDir, 'model.json', 'model'),
    fileEntry(outDir, 'lint.json', 'lint'),
    fileEntry(outDir, 'findings.final.json', 'other'),
    fileEntry(outDir, 'manifest.json', 'other'),
    ...(fs.existsSync(path.join(outDir, 'screenshots'))
      ? fs.readdirSync(path.join(outDir, 'screenshots')).filter(f => f.endsWith('.svg')).sort()
        .map(f => fileEntry(outDir, path.join('screenshots', f), 'screenshot'))
      : []),
  ].filter(Boolean);

  const reportJson = {
    schemaVersion: '1.0',
    runId: data.runId,
    skillVersion: data.skillVersion || skillVersion(),
    generatedAt: new Date().toISOString(),
    lang,
    mode: data.mode,
    source: data.source,
    stats: data.stats,
    findings: data.findings.map(f => ({ ...f, evidenceSource: evidenceSourceOf(f) })),
    openQuestions,
    coverage: data.coverage,
    review,
    screenshots: data.screenshots || { generated: 0, failed: 0, skipped: 0 },
    artifacts,
  };
  writeJson(path.join(outDir, 'report.json'), reportJson);
  return { htmlFile, reportJson };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const outDir = process.argv[2];
  if (!outDir) {
    console.error('用法: node render-html.mjs <runDir> [--lang zh|en] [--self-contained]');
    process.exit(3);
  }
  const args = process.argv.slice(3);
  const li = args.indexOf('--lang');
  try {
    const r = renderReport({
      outDir,
      lang: li >= 0 ? args[li + 1] : 'zh',
      selfContained: args.includes('--self-contained'),
    });
    console.log(`report written: ${r.htmlFile}`);
  } catch (err) {
    console.error(err.stack || err.message);
    process.exit(4);
  }
}
