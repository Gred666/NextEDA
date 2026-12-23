// Run each selection record of the case through datasheet_check_selection on the real host, and report the
// five gates of each. The records are docs/器件选型.md's format; the library readback is the capture the
// drawing tool's tests use, which has pins and part names but no maker or package.
import fs from 'node:fs';
import path from 'node:path';
import { DATASHEETS, locate } from '../lib/datasheet.mjs';
import { sha256File } from '../lib/host.mjs';

const PLUGIN = 'nexteda.datasheet-extract';
export const RECORDS = ['ams1117', 'esp32c3', 'sht4x', 'tpd4e05u06', 'usbc'];
/** Gates known to fail, with why the board still carries the part. Anything else failing fails the case. */
export const KNOWN_FAILURES = {
  tpd4e05u06: { supply: 'C125795 缺货；用户 2026-12-23 决定先不打样，下单前必须换料' },
};
const GATES = { identity: '料号', parameters: '手册参数', worstCase: '最坏情况', fit: '装得上', supply: '买得到', comparison: '候选比较' };
const STATUS = { pass: '过', unverified: '未验证', fail: '不过' };

/** A check so named computes the highest ambient temperature, in ℃. */
const AMBIENT = '环境温度上限';
export const libraryReadback = library =>
  Object.fromEntries(Object.entries(library).map(([lcsc, d]) => [lcsc, { mpn: d.name.replace(new RegExp(`_${lcsc}$`), ''), pins: d.pins.map(p => ({ pinNumber: p.pinNumber, pinName: p.pinName })) }]));

/** One report of the plugin as a case verdict. */
export function judgeReport(key, report) {
  const gates = [...report.gates, report.comparison];
  const known = KNOWN_FAILURES[key] ?? {};
  // How hot the board may run is the conclusion about a regulator, and a what-if that comes up short
  // is the first thing to read; neither belongs only in the evidence file.
  const limits = (report.margins ?? []).filter(m => !m.advisory && m.name.startsWith(AMBIENT))
    .map(m => `${m.name.split('，对比')[0]}约 ${Math.floor(Number(/ = (-?[\d.]+) ≥/.exec(m.formula)?.[1]))} ℃`);
  const short = (report.margins ?? []).filter(m => m.advisory && m.margin < 0);
  const actual = gates.map(g => `${GATES[g.gate]}${STATUS[g.status]}`).join('，')
    + (limits.length ? `。估算（输入未全部核实）：${limits.join('，')}` : '')
    + (short.length ? `。注意，按假设条件算不够：${short.map(m => `${m.name}：${m.formula}`).join('；')}` : '');
  const why = g => `${GATES[g.gate]}：${g.reasons.join('、')}`;
  const unexpected = gates.filter(g => g.status === 'fail' && !known[g.gate]);
  if (unexpected.length) return { status: 'fail', actual: `${actual}。${unexpected.map(why).join('；')}` };
  const open = gates.filter(g => g.status !== 'pass');
  if (!open.length) return { status: 'pass', actual };
  return { status: 'unverified', actual, reason: open.map(g => known[g.gate] ?? why(g)).join('；') };
}

export async function selectionChecks(ctx, library) {
  const records = RECORDS.map(key => ({ key, record: ctx.readFixtureJson(`fixtures/selections/${key}.json`) }));
  const shared = { expected: '五关逐项写过 / 未验证 / 不过；已知缺口以外没有不过', source: 'docs/器件选型.md', evidence: [] };
  const head = ({ key, record }) => ({ id: `c1-selection-${key}`, title: `${record.part.mpn}（${record.part.lcsc}）选型记录过五关` });
  const binary = path.join(path.dirname(ctx.hostBinary), process.platform === 'win32' ? 'nexteda-datasheet.exe' : 'nexteda-datasheet');
  if (!fs.existsSync(binary)) {
    return records.map(r => ({ ...head(r), ...shared, actual: '没有运行', status: 'unverified', reason: '缺抽取插件的构建产物：cargo build --locked -p nexteda-datasheet -p nexteda-host' }));
  }
  const seed = {
    'selections/library.json': { content: JSON.stringify(libraryReadback(library)) },
    'selections/supply.json': ctx.fixturePath('fixtures/supply.json'),
  };
  for (const { key } of records) seed[`selections/${key}.json`] = ctx.fixturePath(`fixtures/selections/${key}.json`);
  // Only the locked bytes go in: the plugin reports a sheet that is not cached as unverified.
  for (const sheet of Object.values(DATASHEETS)) {
    const file = locate(ctx, sheet);
    if (file && fs.existsSync(file) && sha256File(file) === sheet.sha256) seed[`datasheets/${sheet.sha256}.pdf`] = file;
  }
  seed['datasheets/README.txt'] = { content: '<sha256>.pdf\n' };
  const { host, project } = await ctx.startHost({ seed, pin: [PLUGIN] });
  const at = rel => path.join(project, rel).split(path.sep).join('/');
  const checks = [];
  for (const entry of records) {
    const result = await host.callPlugin(PLUGIN, 'datasheet_check_selection', {
      recordPath: at(`selections/${entry.key}.json`),
      datasheetDir: at('datasheets'),
      libraryPath: at('selections/library.json'),
      supplyPath: at('selections/supply.json'),
    });
    const report = result.structuredContent;
    if (result.isError || !report?.gates) {
      checks.push({ ...head(entry), ...shared, status: 'fail', actual: `调用失败：${JSON.stringify(result.content).slice(0, 200)}` });
      continue;
    }
    checks.push({ ...head(entry), ...shared, ...judgeReport(entry.key, report), evidence: [ctx.writeEvidence(`selection-${entry.key}.json`, report)] });
  }
  return checks;
}
