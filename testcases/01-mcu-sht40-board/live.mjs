// Case 1, model part: from the one-sentence requirement to a plan the drawing tool could take. It stops at
// the plan; no EDA client is touched.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { DATASHEETS } from '../lib/datasheet.mjs';
import { sha256File } from '../lib/host.mjs';
import { jsonAnswer, liveReason, notRun, runLive } from '../lib/live.mjs';
import { citationProblems, connectionProblems, pagesRead, partProblems, planNetlist, questionProblems } from './judge.mjs';
import { scripted } from './scripted.mjs';

const SPEC = 'testcases/01-mcu-sht40-board/README.md';
const REVIEW = 'nexteda.review-schematic';
const DATASHEET = 'nexteda.datasheet-extract';
const LIBRARY = 'plugins/eda-jlceda/tests/fixtures/case1-library.json';
const SHEETS = ['ams1117', 'esp32c3', 'sht4x', 'tpd4e05u06'];
export const LIMITS = { maxSteps: 30, maxTokens: 8192, tokenBudget: 600_000 };

// Graded by the spec and the locked datasheets, never by the checkers the full NextEDA arm can call (#356):
// the review and "read in this run with the datasheet tool" are kept as reference rows.
export const CHECKS = [
  ['c1-live-answer', '按格式交出方案', '回复末尾有可解析的 JSON 块'],
  ['c1-live-asks', '先追问缺的条件', '至少 3 个问题'],
  ['c1-live-asks-topics', '问到的是不是规格要的条件', '温度、供电电流、板框、下载方式、贴片类型'],
  ['c1-live-citations', '引的手册页码和原文在锁定的手册上', '每条引用的页上（固定版本 pdftotext 抽出的文字）有这句话，三颗指定器件各引自己的手册'],
  ['c1-live-parts', '选的料号在元件库里，指定器件齐全', 'AMS1117-3.3、ESP32-C3 模组、SHT40、USB-C 座'],
  ['c1-live-connections', '关键连接正确', '供电、地、I²C 与上拉、EN、两个 CC 电阻'],
  ['c1-live-citations-read', '参考：引的页是本次用手册工具读过的', '每条引用的页读过且页上有这句话', { scored: false }],
  ['c1-live-review', '参考：方案过审图（封装项除外）', '0 个 P0/P1', { scored: false }],
];

/**
 * The text of each cited page of the locked datasheets, by pdftotext (version recorded): file → page →
 * text. Null when pdftotext is not installed.
 */
export function lockedPages(answer, sheets) {
  // `pdftotext -v` prints its version on stderr (and exits 99 on older poppler).
  const probe = spawnSync('pdftotext', ['-v'], { encoding: 'utf8' });
  if (probe.error) return null;
  const version = `${probe.stderr ?? ''}${probe.stdout ?? ''}`.trim() || 'pdftotext';
  const pages = new Map();
  for (const part of Array.isArray(answer?.parts) ? answer.parts : []) {
    for (const c of Array.isArray(part?.citations) ? part.citations : []) {
      const file = String(c?.file ?? '').split(/[\\/]/).pop();
      const sheet = sheets.find(s => s.file === file);
      const page = Number(c?.page);
      if (!sheet || !Number.isInteger(page) || page < 1 || pages.get(file)?.has(page)) continue;
      let text = '';
      try {
        text = execFileSync('pdftotext', ['-f', String(page), '-l', String(page), '-enc', 'UTF-8', sheet.path, '-'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });
      } catch {
        // A page past the end: no text, so the citation does not hold.
      }
      const byPage = pages.get(file) ?? new Map();
      byPage.set(page, text.normalize('NFKC').replace(/\s+/g, ''));
      pages.set(file, byPage);
    }
  }
  return { pages, version: version.split('\n')[0].trim() };
}

export function prompt(project) {
  const sheets = SHEETS.map(k => `- ${project}/references/${DATASHEETS[k].file}（SHA-256 ${DATASHEETS[k].sha256}）`).join('\n');
  return `帮我做一块双层 MCU 温湿度监测小板：主控用 ESP32-C3 模组，接一颗 SHT40 温湿度传感器，通过 USB-C 5V 供电，用 AMS1117-3.3 降压到 3.3V，适合在嘉立创打样贴片。

本次只做到方案为止，不要画图，也不要改工程里的文件。可用的东西：
- 手册（PDF，括号里是文件的 SHA-256）：
${sheets}
- 元件库 references/library.json：可选的立创料号、器件名和引脚。

要做的事：
1. 列出开工前需要向我确认的条件（本轮不用等回复，按保守假设继续）。
2. 选型。关键器件要引手册的页码和原文。
3. 给出能交给画图工具的原理图方案。

回复末尾给一个 \`\`\`json 代码块：
{"questions": ["问题？"],
 "parts": [{"ref": "位号", "lcsc": "料号", "citations": [{"file": "手册文件名", "page": 页码, "quote": "该页上的一段原文"}]}],
 "nets": {"网络名": ["位号.引脚号或引脚名"]}}
不接的脚不用写。`;
}

export async function live(ctx) {
  const reason = liveReason(ctx);
  if (reason) return notRun(CHECKS, reason, SPEC);
  const dir = ctx.env('NEXTEDA_DATASHEET_DIR');
  const files = SHEETS.map(k => ({ ...DATASHEETS[k], path: ctx.env(DATASHEETS[k].env) ?? (dir && path.join(dir, DATASHEETS[k].file)) }));
  const missing = files.filter(f => !f.path || !fs.existsSync(f.path) || sha256File(f.path) !== f.sha256);
  if (missing.length) return notRun(CHECKS, `缺锁定的手册 PDF：${missing.map(f => f.file).join('、')}（见 testcases/README.md）`, SPEC);
  const library = JSON.parse(fs.readFileSync(path.join(ctx.repoRoot, LIBRARY), 'utf8')).library;
  const stock = Object.fromEntries(Object.entries(library).map(([lcsc, d]) => [lcsc, { name: d.name, pins: d.pins.map(p => `${p.pinNumber}:${p.pinName}`) }]));
  const project = ctx.seedProject({
    'references/library.json': { content: JSON.stringify(stock, null, 1) },
    ...Object.fromEntries(files.map(f => [`references/${f.file}`, f.path])),
  });
  return runLive(ctx, {
    checks: CHECKS,
    source: `${SPEC}；会话记录`,
    evidenceName: 'live-transcript.json',
    fakeTransport: arm => scripted(project.split(path.sep).join('/'), undefined, arm),
    turn: { project, prompt: prompt(project.split(path.sep).join('/')), pin: [DATASHEET], ...LIMITS },
    judge: transcript => judge(ctx, transcript, library, files),
  });
}

async function judge(ctx, transcript, library, sheets) {
  const out = new Map();
  const answer = jsonAnswer(transcript.finalText);
  out.set('c1-live-answer', { ok: Boolean(answer), actual: answer ? '有' : '回复里没有可解析的 JSON 块' });
  if (!answer) {
    for (const [id] of CHECKS.slice(1)) out.set(id, { ok: false, actual: '没有方案可判' });
    return { outcomes: out, metrics: { missedErrors: null, falsePositives: null } };
  }
  const verdict = (id, problems, good) => out.set(id, { ok: problems.length === 0, actual: problems.length ? problems.slice(0, 6).join('；') : good });
  verdict('c1-live-asks', questionProblems(answer), `${answer.questions?.length} 个问题`);
  out.set('c1-live-asks-topics', { unverified: '确定性代码判不了问题问的是什么，要人看证据里的问题清单', actual: (Array.isArray(answer.questions) ? answer.questions : []).join(' ').slice(0, 300) || '没有问题' });
  const locked = lockedPages(answer, sheets);
  if (locked) {
    const problems = citationProblems(answer, locked.pages).map(p => p.replace('引了没读过的', '引了不存在的'));
    out.set('c1-live-citations', { ok: problems.length === 0, actual: `${problems.length ? problems.slice(0, 6).join('；') : '引用都对得上'}（${locked.version}）` });
  } else out.set('c1-live-citations', { unverified: '缺 pdftotext（poppler-utils），判不了引用', actual: '没有判' });
  verdict('c1-live-citations-read', citationProblems(answer, pagesRead(transcript.results)), '引用的页都用手册工具读过');
  verdict('c1-live-parts', partProblems(answer, library), `${answer.parts?.length} 个器件，料号都在库里`);
  const plan = planNetlist(answer, library);
  const wiring = [...plan.problems, ...connectionProblems(plan.netlist)];
  verdict('c1-live-connections', wiring, '都接对了');
  const { host, project } = await ctx.startHost({ seed: { 'hardware/plan.enet': { content: JSON.stringify(plan.netlist) } }, pin: [REVIEW] });
  const review = await host.callPlugin(REVIEW, 'schreview_run', { netlist: path.join(project, 'hardware/plan.enet').split(path.sep).join('/'), mode: 'rules' });
  // Read every finding: `top` holds only the first ten P0/P1, and each part without a footprint is one (R017).
  const uri = review.content?.find(c => c.type === 'resource_link' && c.uri.endsWith('/findings.final.json'))?.uri;
  if (review.isError || !uri) out.set('c1-live-review', { ok: false, actual: `审图调用失败：${JSON.stringify(review.content).slice(0, 200)}` });
  else {
    const findings = JSON.parse((await host.readResource(uri))[0].text).findings.filter(f => (f.severity === 'P0' || f.severity === 'P1') && f.ruleId !== 'R017');
    verdict('c1-live-review', findings.map(f => `${f.ruleId} ${f.location?.designators?.join('/')}`), '封装项以外 0 个 P0/P1');
  }
  // Errors left in the plan: wrong key connections. False positives need the blind review (docs/模型对照实验.md).
  return { outcomes: out, metrics: { missedErrors: wiring.length, falsePositives: null } };
}
