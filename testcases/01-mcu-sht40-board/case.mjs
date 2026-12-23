// Case 1 (offline part): fixed inputs, fixed criteria for traceability, datasheet pages, the drawn
// schematic and its review, and the manufacturing cross-check once there is a board. See README.md.
import fs from 'node:fs';
import path from 'node:path';
import { DATASHEETS, checkDatasheets } from '../lib/datasheet.mjs';
import { ccResistorProblems, drawnNetlist, exportProblems, loadExport } from './board.mjs';
import { selectionChecks } from './selection.mjs';
import { requirementIds, traceProblems, traceResults } from './trace.mjs';

export const id = '01-mcu-sht40-board';
export const title = '用例 1：MCU 温湿度小板（离线部分）';

const SPEC = 'testcases/01-mcu-sht40-board/README.md';
const REVIEW = 'nexteda.review-schematic';
const MFG = 'nexteda.mfg-check';
const IMPEDANCE = 'nexteda.impedance-check';
// Device names and pins captured from the real library, shared with the drawing tool's tests.
const LIBRARY = 'plugins/eda-jlceda/tests/fixtures/case1-library.json';
const posix = p => p.replaceAll('\\', '/');
const content = value => ({ content: value });

const row = (cid, title, expected, actual, ok, source, evidence = []) => ({ id: cid, title, expected, actual, status: ok ? 'pass' : 'fail', source, evidence });
const unverified = (cid, title, expected, reason, source) => ({ id: cid, title, expected, actual: '没有运行', status: 'unverified', reason, source, evidence: [] });

export async function offline(ctx) {
  const checks = [];
  const exported = loadExport(ctx.env('NEXTEDA_CASE1_EXPORT'));
  const origin = exported ? '真实导出' : '真机图纸';
  const schematic = ctx.readFixtureJson('schematic.json');
  const library = JSON.parse(fs.readFileSync(path.join(ctx.repoRoot, LIBRARY), 'utf8')).library;
  const board = exported?.netlist ?? drawnNetlist(schematic, library, ctx.readFixtureJson('fixtures/drawn-values.json').values);
  const pack = exported?.manufacturing ?? null;
  const geometry = pack && exported.geometry;

  // 1. Requirements and traceability: judged last (below), against what the other checks of this run found.

  // 2. Selection-table facts with pages, then the same numbers read back from the locked datasheets.
  const selection = ctx.readFixtureJson('fixtures/selection.json');
  for (const part of selection.parts) {
    const { sha256 } = DATASHEETS[part.key];
    const bad = part.pagesRead.filter(p => !Number.isInteger(p) || p < 1 || p > part.pdfPages);
    const unread = part.facts.filter(f => !part.pagesRead.includes(f.page)).map(f => f.name);
    const problems = [bad.length ? `页码越界：${bad.join(',')}` : '', unread.length ? `引了没读过的页：${unread.join('、')}` : ''].filter(Boolean);
    checks.push(row(`c1-pages-${part.key}`, `${part.part}（${part.lcsc}）选型事实带已读页码`, `已读页都在 1..${part.pdfPages} 内，每条事实引的页读过，锁定手册 SHA-256 ${sha256.slice(0, 12)}…`, problems.length ? problems.join('；') : `已读页 ${part.pagesRead.join(',')}；${part.facts.length} 条事实`, problems.length === 0 && part.facts.length > 0, 'docs/手册解析.md 2.2 节'));
  }
  checks.push(...(await checkDatasheets(ctx, selection.parts.map(p => ({ key: p.key, id: `c1-datasheet-${p.key}`, part: p.part, facts: p.facts })))));

  checks.push(...(await selectionChecks(ctx, library)));

  // 3. The board carries the selected parts, and REQ-01's resistors.
  const onBoard = Object.values(board.components).map(c => c.props);
  const absent = selection.parts.filter(p => !onBoard.some(c => c['Supplier Part'] === p.lcsc));
  checks.push(row('c1-parts', `图上用的就是选型表的器件（${origin}）`, selection.parts.map(p => `${p.part} ${p.lcsc}`).join('、'), absent.length ? `图上没有：${absent.map(p => `${p.part} ${p.lcsc}`).join('、')}` : `${selection.parts.length} 个料号都在`, absent.length === 0, 'fixtures/selection.json'));
  const cc = ccResistorProblems(board);
  checks.push(row('c1-cc-resistors', `USB-C 的 CC1、CC2 各有独立 5.1 kΩ 下拉（${origin}）`, '每个 CC 脚一颗到 GND 的 5.1 kΩ，互不共用', cc.length ? cc.join('；') : '两颗独立的 5.1 kΩ', cc.length === 0, 'fixtures/design.md REQ-01'));

  // 4. Schematic review through the host (rules mode: every standard rule, no model).
  const netlistText = JSON.stringify(board);
  const mfgSeed = Object.fromEntries(Object.entries(pack?.files ?? {}).map(([n, d]) => [`hardware/mfg/${n}`, content(d)]));
  const { host, project } = await ctx.startHost({
    seed: { 'project.md': ctx.fixturePath('fixtures/design.md'), 'hardware/board.enet': content(netlistText), ...mfgSeed },
    pin: [REVIEW, ...(pack ? [MFG] : []), ...(geometry ? [IMPEDANCE] : [])],
  });
  const review = await host.callPlugin(REVIEW, 'schreview_run', { netlist: posix(path.join(project, 'hardware/board.enet')), mode: 'rules' });
  const uri = review.content?.find(c => c.type === 'resource_link' && c.uri.endsWith('/findings.final.json'))?.uri;
  const findings = review.isError || !uri ? null : JSON.parse((await host.readResource(uri))[0].text).findings;
  const list = items => items.map(f => `${f.ruleId} ${f.location?.designators?.join('/')}`).join('；');
  const evidence = findings ? [ctx.writeEvidence('review-host.json', { summary: review.structuredContent, findings })] : [];
  const failed = `调用失败：${JSON.stringify(review.content).slice(0, 200)}`;
  // R017 (no footprint) needs footprints, which the drawn schematic's data does not carry: judged apart.
  const blocking = findings?.filter(f => (f.severity === 'P0' || f.severity === 'P1') && f.ruleId !== 'R017');
  checks.push(row('c1-review-host', `审图（经宿主，rules 模式，${origin}）：封装以外没有 P0/P1`, '0 个 P0/P1（R048 CC 电阻、R009 上拉、R008 去耦等都在内）', blocking ? `${blocking.length} 个 P0/P1${blocking.length ? `：${list(blocking)}` : `，共 ${findings.length} 条发现`}` : failed, blocking?.length === 0, `${REVIEW} schreview_run`, evidence));
  const footprintTitle = `审图（${origin}）：每个器件都有封装（R017）`;
  if (!exported) {
    checks.push(unverified('c1-review-footprints', footprintTitle, 'R017 0 条', '图纸回读的数据里没有封装名：要嘉立创导出的 .enet（设 NEXTEDA_CASE1_EXPORT）', `${REVIEW} 规则 R017`));
  } else {
    const missing = findings?.filter(f => f.ruleId === 'R017');
    checks.push(row('c1-review-footprints', footprintTitle, 'R017 0 条', missing ? `${missing.length} 条` : failed, missing?.length === 0, `${REVIEW} 规则 R017`, evidence));
  }

  // 5. The board itself, once there is one: the schematic's nets, the files, heat copper, USB pair.
  const mfgTitle = `制造文件对账（${origin}）：通过且零发现`;
  const mfgExpected = 'status pass，0 条发现，无被跳过的检查';
  const boardChecks = ctx.readFixtureJson('fixtures/board-checks.json');
  const { heatCopper } = boardChecks;
  const pcbTitle = '双层板和原理图逐脚一致，制造文件齐全（真实导出）';
  const pcbExpected = '网表和板上每个引脚的网络都等于 schematic.json；有两层铜、板框、钻孔、BOM、贴片坐标';
  const heatTitle = `${heatCopper.pad} 焊片 ${heatCopper.withinMm} mm 内连着的顶层铜（从 Gerber 量）`;
  const heatExpected = `不少于 ${heatCopper.minJoinedMm2} mm²`;
  const usbTitle = 'USB 差分对：阻抗、回流路径、过孔（真实导出）';
  const usbExpected = '90 Ω ±10%，参考地连续，换层处有地过孔，0 条发现';
  const noBoard = '默认审的是原理图，没有板；用仓库里的真实导出跑：NEXTEDA_CASE1_EXPORT=testcases/01-mcu-sht40-board/fixtures/export';
  if (!pack) {
    checks.push(unverified('c1-pcb', pcbTitle, pcbExpected, noBoard, 'schematic.json'));
    checks.push(unverified('c1-mfg', mfgTitle, mfgExpected, noBoard, `${MFG} mfg_cross_check`));
    checks.push(unverified('c1-heat-copper', heatTitle, heatExpected, noBoard, heatCopper.source));
  } else {
    const wrong = exportProblems(exported, schematic);
    checks.push(row('c1-pcb', pcbTitle, pcbExpected, wrong.length ? wrong.join('；') : `${Object.keys(pack.snapshot.placements).length} 个器件的引脚都一致，${Object.keys(pack.files).length} 个文件`, wrong.length === 0, 'schematic.json'));
    const mfgBase = posix(path.join(project, 'hardware/mfg'));
    const mfg = await host.callPlugin(MFG, 'mfg_cross_check', { gerberDir: mfgBase, bomCsv: `${mfgBase}/bom.csv`, cplCsv: `${mfgBase}/positions.csv`, boardSnapshot: pack.snapshot });
    const mfgOut = mfg.structuredContent ?? {};
    checks.push(row('c1-mfg', mfgTitle, mfgExpected, mfg.isError ? `调用失败：${JSON.stringify(mfg.content).slice(0, 120)}` : `status ${mfgOut.status}，${mfgOut.findingCount} 条发现，${mfgOut.skippedChecks?.length} 项被跳过${mfgOut.skippedChecks?.length ? `：${mfgOut.skippedChecks.map(s => s.checkId).join('、')}` : ''}`, !mfg.isError && mfgOut.status === 'pass' && mfgOut.findingCount === 0 && mfgOut.skippedChecks?.length === 0, `${MFG} mfg_cross_check`, [ctx.writeEvidence('mfg.json', mfgOut)]));
    const heat = await host.callPlugin(MFG, 'mfg_pad_copper', { gerberDir: mfgBase, boardSnapshot: pack.snapshot, pad: heatCopper.pad, withinMm: heatCopper.withinMm });
    const copper = heat.structuredContent ?? {};
    checks.push(row('c1-heat-copper', heatTitle, heatExpected, heat.isError ? `调用失败：${JSON.stringify(heat.content).slice(0, 120)}` : `${copper.joinedMm2} mm²（这块铜共 ${copper.joinedTotalMm2} mm²）`, !heat.isError && copper.joinedMm2 >= heatCopper.minJoinedMm2, heatCopper.source));
  }
  if (!geometry) {
    checks.push(unverified('c1-usb-impedance', usbTitle, usbExpected, pack ? '导出目录里没有 pcb-geometry.json' : noBoard, `${IMPEDANCE} imp_check_board`));
  } else {
    const { stackup, constraints } = boardChecks.impedance;
    const usb = await host.callPlugin(IMPEDANCE, 'imp_check_board', { stackup, mode: 'signoff', constraints, pcbGeometry: geometry });
    const out = usb.structuredContent ?? {};
    const tally = Object.entries(Object.groupBy(out.findings ?? [], f => `${f.ruleId}（${f.severity}）`)).map(([rule, items]) => `${rule} ${items.length} 条`);
    const ohms = (out.impedanceEvaluations ?? []).map(e => `${e.actualOhm} Ω（偏 ${e.errorPct}%）`);
    checks.push(row('c1-usb-impedance', usbTitle, usbExpected, usb.isError ? `调用失败：${JSON.stringify(usb.content).slice(0, 120)}` : `status ${out.status}：${[...ohms, ...tally].join('，')}`, !usb.isError && out.status === 'pass' && ohms.length > 0 && out.findingCount === 0, `${IMPEDANCE} imp_check_board`, [ctx.writeEvidence('usb-impedance.json', out)]));
  }

  checks.push(unverified('c1-draw', '这一次运行里在嘉立创客户端上画原理图并回读核对', '回读网表与 schematic.json 一致', '要本机嘉立创客户端，运行器不驱动它：cargo test --locked -p nexteda-eda-jlceda --test mcp_server live_mcp_draws -- --ignored', 'plugins/eda-jlceda jlceda_apply_schematic'));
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

// The model part (needs a vendor, or --fake-transport).
export { live } from './live.mjs';
