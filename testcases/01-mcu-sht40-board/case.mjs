// Case 1 (offline part): fixed inputs, fixed criteria for traceability, datasheet pages, review and
// manufacturing cross-check. The drawing step waits for the EDA lane. See README.md.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadExport, manufacturing, netlist } from './board.mjs';
import { requirementIds, traceProblems, traceResults } from './trace.mjs';

export const id = '01-mcu-sht40-board';
export const title = '用例 1：MCU 温湿度小板（离线部分）';

const SPEC = 'testcases/01-mcu-sht40-board/README.md';
const REVIEW = 'nexteda.review-schematic';
const MFG = 'nexteda.mfg-check';
const posix = p => p.replaceAll('\\', '/');
const content = value => ({ content: value });

const row = (cid, title, expected, actual, ok, source, evidence = []) => ({ id: cid, title, expected, actual, status: ok ? 'pass' : 'fail', source, evidence });
const unverified = (cid, title, expected, reason, source) => ({ id: cid, title, expected, actual: '没有运行', status: 'unverified', reason, source, evidence: [] });

export async function offline(ctx) {
  const checks = [];
  const exported = loadExport(ctx.env('NEXTEDA_CASE1_EXPORT'));
  const origin = exported ? '真实导出（NEXTEDA_CASE1_EXPORT）' : '合成板（board.mjs，不是真实工程）';
  const board = exported?.netlist ?? netlist();
  const pack = exported?.manufacturing ?? manufacturing();

  // 1. Requirements and traceability: judged last (below), against what the other checks of this run found.

  // 2. Selection-table facts with pages, against the locked datasheets.
  const selection = ctx.readFixtureJson('fixtures/selection.json');
  for (const part of selection.parts) {
    const bad = part.pagesRead.filter(p => !Number.isInteger(p) || p < 1 || p > part.pdfPages);
    checks.push(row(`c1-pages-${part.key}`, `${part.part}（${part.lcsc}）选型事实带已读页码`, `已读页都在 1..${part.pdfPages} 内，并列出手册 SHA-256 前缀 ${part.sha256Prefix}`, bad.length ? `页码越界：${bad.join(',')}` : `已读页 ${part.pagesRead.join(',')}；${part.facts.length} 条事实`, bad.length === 0 && part.facts.length > 0, 'docs/手册解析.md 2.2 节'));
    const file = ctx.env(part.env);
    if (!file) {
      checks.push(unverified(`c1-datasheet-${part.key}`, `${part.part} 手册 PDF 的 SHA-256 与页内数值`, `本地 PDF 的 SHA-256 以 ${part.sha256Prefix} 开头，页内数值与选型表一致`, `缺手册 PDF（不入库）：把本地路径放进环境变量 ${part.env}；页内数值的逐项对照由 datasheet-extract 做，还没有接进本用例`, 'docs/手册参数抽取插件.md'));
    } else {
      const sha = createHash('sha256').update(fs.readFileSync(file)).digest('hex');
      if (!sha.startsWith(part.sha256Prefix)) {
        checks.push(row(`c1-datasheet-${part.key}`, `${part.part} 手册 PDF 的 SHA-256`, `以 ${part.sha256Prefix} 开头`, `${sha.slice(0, 12)}…`, false, 'docs/手册解析.md 2.2 节'));
      } else {
        checks.push({ id: `c1-datasheet-${part.key}`, title: `${part.part} 手册 PDF 的 SHA-256 与页内数值`, expected: `SHA-256 以 ${part.sha256Prefix} 开头，页内数值与选型表一致`, actual: 'SHA-256 相符；页内数值对照尚未接入', status: 'unverified', reason: '页内数值的逐项对照由 datasheet-extract 做，还没有接进本用例', source: 'docs/手册参数抽取插件.md', evidence: [] });
      }
    }
  }

  // 3. Schematic review: through the host (default rules mode: every standard rule, no model), then the engine's standard mode directly.
  const netlistText = JSON.stringify(board);
  const { host, project } = await ctx.startHost({
    seed: { 'project.md': ctx.fixturePath('fixtures/design.md'), 'hardware/board.enet': content(netlistText), ...Object.fromEntries(Object.entries(pack.files).map(([n, d]) => [`hardware/mfg/${n}`, content(d)])) },
    pin: [REVIEW, MFG],
  });
  const review = await host.callPlugin(REVIEW, 'schreview_run', { netlist: posix(path.join(project, 'hardware/board.enet')) });
  const reviewOut = review.structuredContent ?? {};
  checks.push(row('c1-review-host', `审图（经宿主，默认 rules 模式，${origin}）：没有 P0/P1`, 'P0 0、P1 0', review.isError ? `调用失败：${JSON.stringify(review.content).slice(0, 120)}` : `P0 ${reviewOut.counts?.P0}，P1 ${reviewOut.counts?.P1}，共 ${reviewOut.findings} 条`, !review.isError && reviewOut.counts?.P0 === 0 && reviewOut.counts?.P1 === 0, `${REVIEW} schreview_run`, [ctx.writeEvidence('review-host.json', reviewOut)]));
  const base = pathToFileURL(path.join(ctx.repoRoot, 'plugins/review-schematic/scripts/')).href;
  const { buildModel } = await import(`${base}parse-netlist.mjs`);
  const { lintModel } = await import(`${base}lint.mjs`);
  const standard = lintModel(buildModel(board), { mode: 'standard' }).findings;
  const blocking = standard.filter(f => f.severity === 'P0' || f.severity === 'P1');
  checks.push(row('c1-review-engine', `审图（引擎直接调用，标准模式，${origin}）：没有 P0/P1`, '0 个 P0/P1（R048 CC 电阻、R009 上拉、R008 去耦等都在内）', `${blocking.length} 个：${blocking.map(f => `${f.ruleId} ${f.location?.designators?.join('/')}`).join('；')}`, blocking.length === 0, 'plugins/review-schematic/scripts/lint.mjs 标准模式；与经宿主的默认 rules 模式是同一规则集（#317）'));

  // 4. Manufacturing cross-check.
  const mfgBase = posix(path.join(project, 'hardware/mfg'));
  const mfg = await host.callPlugin(MFG, 'mfg_cross_check', { gerberDir: mfgBase, bomCsv: `${mfgBase}/bom.csv`, cplCsv: `${mfgBase}/positions.csv`, boardSnapshot: pack.snapshot });
  const mfgOut = mfg.structuredContent ?? {};
  checks.push(row('c1-mfg', `制造文件对账（${origin}）：通过且零发现`, 'status pass，0 条发现，无被跳过的检查', mfg.isError ? `调用失败：${JSON.stringify(mfg.content).slice(0, 120)}` : `status ${mfgOut.status}，${mfgOut.findingCount} 条发现，${mfgOut.skippedChecks?.length} 项被跳过`, !mfg.isError && mfgOut.status === 'pass' && mfgOut.findingCount === 0 && mfgOut.skippedChecks?.length === 0, `${MFG} mfg_cross_check`, [ctx.writeEvidence('mfg.json', mfgOut)]));

  // 5. The drawing step: interface left for the EDA lane.
  checks.push(unverified('c1-draw', '通过官方 CLI 画原理图与双层 PCB（每次写入回读核对）', '工程由 Agent 画出，导出 board.enet 与制造文件后，上面的审图与对账改用真实导出', '等 EDA 那一路的画图工具：出来后把导出放到一个目录（board.enet、mfg/…，见 README），设 NEXTEDA_CASE1_EXPORT 即可换掉合成板', 'issue #255、用例 1 规格'));
  // 6. Requirements and traceability. A pass in the table stays a pass only while the checks it names
  // passed in this run, so the table cannot claim what the run did not show. Listed first.
  const ids = requirementIds(ctx.readFixture('fixtures/design.md'));
  const trace = ctx.readFixtureJson('fixtures/trace.json');
  const problems = traceProblems(ids, trace.rows, checks.map(c => c.id));
  const results = traceResults(trace.rows, Object.fromEntries(checks.map(c => [c.id, c.status])));
  const by = r => results.filter(x => x.result === r);
  const summary = `${ids.length} 条都有；通过 ${by('pass').map(x => x.req).join('、') || '无'}；失败 ${by('fail').map(x => `${x.req}（${x.reason}）`).join('、') || '无'}；未验证 ${by('unverified').map(x => `${x.req}（${x.reason}）`).join('、') || '无'}`;
  checks.unshift(row('c1-trace', '需求追溯：每条需求都有结果，没有静默漏项，缺数据不标通过', `${ids.length} 条需求各有一行，pass 都带本次运行里通过的工具或手册检查`, problems.length ? problems.join('；') : summary, problems.length === 0 && by('fail').length === 0, 'docs/决策记录 D17、D39；fixtures/design.md、fixtures/trace.json', [ctx.writeEvidence('trace.json', results)]));
  return checks;
}
