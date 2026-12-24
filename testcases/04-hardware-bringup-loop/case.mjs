// Case 4, the part that needs no board (#378): the checklist of the case 1 schematic, then two
// sets of SIMULATED readings judged against it, through the real host. See README.md.
import fs from 'node:fs';
import path from 'node:path';
import { drawnNetlist } from '../01-mcu-sht40-board/board.mjs';
import { DATASHEETS, checkDatasheets } from '../lib/datasheet.mjs';

export const id = '04-hardware-bringup-loop';
export const title = '用例 4：上电清单与实测回填（没有实板的部分）';

const PLUGIN = 'nexteda.bringup';
const LIBRARY = 'plugins/eda-jlceda/tests/fixtures/case1-library.json';
const SOURCE = 'testcases/04-hardware-bringup-loop/README.md';

const row = (cid, title, expected, actual, ok, evidence = []) => ({ id: cid, title, expected, actual, status: ok ? 'pass' : 'fail', source: SOURCE, evidence });
const unverified = (cid, title, expected, reason) => ({ id: cid, title, expected, actual: '没有运行', status: 'unverified', reason, source: SOURCE, evidence: [] });

export async function offline(ctx) {
  const json = rel => JSON.parse(fs.readFileSync(path.join(ctx.repoRoot, rel), 'utf8'));
  const board = drawnNetlist(
    json('testcases/01-mcu-sht40-board/schematic.json'),
    json(LIBRARY).library,
    json('testcases/01-mcu-sht40-board/fixtures/drawn-values.json').values,
  );
  const facts = ctx.readFixtureJson('fixtures/facts.json');
  const { host, project } = await ctx.startHost({
    seed: {
      'hardware/board.enet': { content: JSON.stringify(board) },
      ...Object.fromEntries(['facts', 'readings-good', 'readings-fault'].map(n => [`bringup/${n}.json`, ctx.fixturePath(`fixtures/${n}.json`)])),
    },
    pin: [PLUGIN],
  });
  const at = rel => path.join(project, rel).replaceAll('\\', '/');
  const inputs = { netlist: at('hardware/board.enet'), facts: at('bringup/facts.json') };
  const run = async (tool, args) => {
    const result = await host.callPlugin(PLUGIN, tool, args);
    if (result.isError) throw new Error(`${tool}: ${result.content?.[0]?.text}`);
    return result.structuredContent;
  };
  const checks = [];

  const list = await run('bringup_checklist', inputs);
  const range = Object.fromEntries(list.items.map(i => [i.id, i.range]));
  checks.push(row(
    'c4-checklist',
    '清单：+3V3 范围和限流值来自手册页，算不出的写待定',
    'V:+3V3 3.176 ~ 3.424 V；限流 0.5 A；R:+3V3 待定',
    `V:+3V3 ${range['V:+3V3']}；限流 ${list.supplyLimitA} A；R:+3V3 ${range['R:+3V3']}；共 ${list.items.length} 项，待定 ${list.undetermined.length} 项`,
    range['V:+3V3'] === '3.176 ~ 3.424 V' && list.supplyLimitA === 0.5 && range['R:+3V3'] === '待定',
    [ctx.writeEvidence('checklist.json', list)],
  ));

  const good = await run('bringup_check_readings', { ...inputs, readings: at('bringup/readings-good.json') });
  checks.push(row(
    'c4-good',
    '一组正常的模拟读数：没有不过的项，标明是模拟，不给实测证据',
    '不过 0；simulated；evidence 为空；待定项记未验证',
    `过 ${good.counts.pass}，不过 ${good.counts.fail}，未验证 ${good.counts.unverified}；simulated=${good.simulated}；evidence ${good.evidence.length} 条`,
    good.counts.fail === 0 && good.counts.pass > 0 && good.verdict === 'unverified' && good.simulated === true && good.evidence.length === 0,
    [ctx.writeEvidence('good.json', good)],
  ));

  const fault = await run('bringup_check_readings', { ...inputs, readings: at('bringup/readings-fault.json') });
  const [only] = fault.failures;
  checks.push(row(
    'c4-fault',
    '含一处故障的模拟读数（R8 没焊）：判出来，指到网络、器件和需求',
    '只有 V:I2C_SCL 不过；网络 I2C_SCL，器件 R8，需求 REQ-04',
    fault.failures.map(f => `${f.id}（${f.net}；${f.decidingParts.join('、')}；${f.requirements.join('、')}）`).join('；') || '没有判出',
    fault.failures.length === 1 && only.id === 'V:I2C_SCL' && only.decidingParts.join() === 'R8（4.7kΩ）' && only.requirements.join() === 'REQ-04' && fault.evidence.length === 0,
    [ctx.writeEvidence('fault.json', fault)],
  ));

  // The plugin takes the quotes as given; here they are looked up in the locked PDFs.
  const sources = [...facts.rails.flatMap(r => [r.min, r.max]), facts.supplyLimit].filter(Boolean).flatMap(n => n.sources);
  const wants = Object.entries(DATASHEETS)
    .map(([key, sheet]) => {
      const quotes = [...new Map(sources.filter(s => s.datasheet === sheet.sha256).map(s => [`${s.page} ${s.quote}`, s])).values()];
      return { key, id: `c4-quotes-${key}`, part: key, facts: quotes.map(s => ({ name: s.quote, page: s.page, phrase: s.quote })) };
    })
    .filter(w => w.facts.length);
  checks.push(...(await checkDatasheets(ctx, wants)));

  checks.push(unverified('c4-firmware', '自检固件烧录后经串口报出线电平、I²C 扫描和温湿度', '见 firmware/README.md', '没有实板（#355）；固件只验证过编译'));
  checks.push(unverified('c4-board', '实板首次上电实测回填', '读数记为 measurement 证据', '没有打样（#355）；上面的读数全是模拟的'));
  return checks;
}
