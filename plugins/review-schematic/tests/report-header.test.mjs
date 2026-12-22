// NextEDA: tests for the report header (evidence sources, "rules pass is not a working board") and the offline guarantee.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { evidenceSourceOf } from '../scripts/render-html.mjs';
import { loadMessages } from '../scripts/lib/i18n.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const REVIEW = path.join(ROOT, 'scripts', 'review.mjs');
const FIXTURE = path.join(ROOT, 'tests', 'fixtures', 'projects', 'ne555.enet');

function runReview(lang) {
  const out = fs.mkdtempSync(path.join(os.tmpdir(), `sch-review-hdr-${lang}-`));
  const r = spawnSync(process.execPath, [REVIEW, 'run', '--netlist', FIXTURE, '--mode', 'quick', '--lang', lang, '--out', out], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
  return out;
}

test('the report header states the evidence sources and that a passing rule is not a working board', () => {
  for (const lang of ['zh', 'en']) {
    const out = runReview(lang);
    const html = fs.readFileSync(path.join(out, 'report.html'), 'utf8');
    const messages = loadMessages(lang);
    // The overview card at the top of the report, next to the verdict and the upstream disclaimer.
    const start = html.indexOf('<section class="hero" id="overview">');
    assert.ok(start >= 0, `${lang} report has the overview card`);
    const header = html.slice(start, html.indexOf('</section>', start));
    for (const key of ['report.evidenceSources', 'report.passNotice']) {
      assert.ok(messages[key], `${lang} ${key} is defined`);
      assert.ok(header.includes(messages[key]), `${lang} header contains ${key}`);
    }
    assert.match(messages['report.evidenceSources'], /tool/);
    assert.match(messages['report.evidenceSources'], /inference/);
    fs.rmSync(out, { recursive: true, force: true });
  }
});

test('the HTML report loads nothing from the network', () => {
  const out = runReview('zh');
  const html = fs.readFileSync(path.join(out, 'report.html'), 'utf8');
  assert.doesNotMatch(html, /(?:src|href|action)\s*=\s*["']?(?:https?:)?\/\//i);
  assert.doesNotMatch(html, /@import|url\(\s*["']?https?:/i);
  fs.rmSync(out, { recursive: true, force: true });
});

test('report.json carries an evidence source on every finding', () => {
  const out = runReview('zh');
  const report = JSON.parse(fs.readFileSync(path.join(out, 'report.json'), 'utf8'));
  assert.ok(report.findings.length > 0);
  for (const f of report.findings) assert.equal(f.evidenceSource, 'tool', f.id);
  fs.rmSync(out, { recursive: true, force: true });
});

test('evidenceSourceOf maps rule and DRC to tool, AI to inference, anything else to unverified', () => {
  assert.equal(evidenceSourceOf({ source: 'rule' }), 'tool');
  assert.equal(evidenceSourceOf({ source: 'drc' }), 'tool');
  assert.equal(evidenceSourceOf({ source: 'ai' }), 'inference');
  assert.equal(evidenceSourceOf({ source: 'whatever' }), 'unverified');
  assert.equal(evidenceSourceOf({}), 'unverified');
});
