// Readings off a prototype against its checklist. A simulated set is judged the same way, is
// labelled as such everywhere, and never becomes measurement evidence.
import { InputError, rangeText, unitOf } from './checklist.mjs';

const SCALE = { resistance: { Ω: 1, ohm: 1, kΩ: 1000, kohm: 1000, MΩ: 1e6, Mohm: 1e6 }, voltage: { V: 1, mV: 0.001 } };

const need = (ok, message) => {
  if (!ok) throw new InputError(message);
};

function judge(item, reading) {
  if (!reading) return ['unverified', '没有读数'];
  const { value, unit } = reading;
  if (value === 'open' || value === 'short') {
    need(item.kind === 'resistance', `${item.id}: ${value} is a resistance reading`);
    if (value === 'short') return ['fail', '对地短路'];
    return item.nominal === null ? ['unverified', '开路；这一项没有可比的值'] : ['fail', `开路，应为 ${item.nominal} Ω 左右`];
  }
  need(Number.isFinite(value), `${item.id}: value must be a number, "open" or "short"`);
  const scale = SCALE[item.kind][unit];
  need(scale, `${item.id}: unit ${JSON.stringify(unit)} is not one of ${Object.keys(SCALE[item.kind]).join(', ')}`);
  const x = Number((value * scale).toPrecision(12));
  const measured = `${x} ${unitOf(item.kind)}`;
  if (item.min === null && item.max === null) return ['unverified', `${measured}；合格范围${rangeText(item)}`];
  const inside = (item.min === null || x >= item.min) && (item.max === null || x <= item.max);
  return [inside ? 'pass' : 'fail', `${measured}，应 ${rangeText(item)}`];
}

export function checkReadings(list, data) {
  need(typeof data?.simulated === 'boolean', 'readings.simulated must say true or false: simulated values are never measurements');
  need(/^[^:\s]+$/.test(data.prototype ?? ''), 'readings.prototype: name the board that was measured, without spaces or colons');
  need(data.simulated || data.instrument?.model, 'readings.instrument.model: say what measured it');
  need(Array.isArray(data.readings), 'readings.readings must be a list');
  const byItem = new Map();
  for (const reading of data.readings) {
    need(list.items.some(i => i.id === reading?.item), `no checklist item ${JSON.stringify(reading?.item)}`);
    need(!byItem.has(reading.item), `${reading.item} is read twice`);
    byItem.set(reading.item, reading);
  }
  const results = list.items.map(item => {
    const reading = byItem.get(item.id);
    const [verdict, detail] = judge(item, reading);
    return { ...item, reading: reading ?? null, verdict, detail };
  });
  const counts = Object.fromEntries(['pass', 'fail', 'unverified'].map(v => [v, results.filter(r => r.verdict === v).length]));
  return {
    simulated: data.simulated,
    prototype: data.prototype,
    instrument: data.instrument ?? null,
    verdict: counts.fail ? 'fail' : counts.unverified ? 'unverified' : 'pass',
    counts,
    results,
  };
}

/** The most conclusions one `workspace_record_evidence` call takes: the top one and `also`. */
export const MAX_PER_CALL = 50;

// A single reading is the plain case; min, max or an average is worth saying on the card.
const readingText = ({ value, unit, statistic }) =>
  [value === 'open' ? '开路' : value === 'short' ? '对地短路' : `${value} ${unit}`, statistic !== 'single' && statistic].filter(Boolean).join('，');

/**
 * The calls to `workspace_record_evidence` for the judged readings of a real board: each entry is one
 * whole call (the caller only adds `files`), so a session of readings is one card for the person.
 */
export function evidenceOf(report, reference) {
  if (report.simulated) return [];
  const { model, serial, firmware } = report.instrument;
  const instrument = [model, serial, firmware].filter(Boolean).join(' / ');
  const judged = report.results
    .filter(r => r.reading && r.verdict !== 'unverified')
    .map(r => ({
      subject: `${report.prototype} ${r.id} @ ${r.testPoint}：${r.detail}`,
      verdict: r.verdict,
      reading: readingText(r.reading),
      dependsOn: [`unit:${report.prototype}:${r.testPoint}`],
    }));
  const calls = [];
  for (let i = 0; i < judged.length; i += MAX_PER_CALL) {
    const [first, ...also] = judged.slice(i, i + MAX_PER_CALL);
    calls.push({ source: 'measurement', instrument, reference, ...first, ...(also.length && { also }) });
  }
  return calls;
}

const VERDICT = { pass: '过', fail: '不过', unverified: '未验证' };

export function renderReport(report) {
  const { model, serial, firmware } = report.instrument ?? {};
  return [
    `# 上电实测比对${report.simulated ? '【模拟数据，不是实测】' : ''}`,
    '',
    `样机 ${report.prototype}；仪器 ${[model, serial, firmware].filter(Boolean).join(' / ') || '未填'}。`,
    `结论：${VERDICT[report.verdict]}（过 ${report.counts.pass}，不过 ${report.counts.fail}，未验证 ${report.counts.unverified}）。`,
    '',
    '| 编号 | 测点 | 结论 | 说明 |',
    '| --- | --- | --- | --- |',
    ...report.results.map(r => `| ${r.id} | ${r.testPoint} | ${VERDICT[r.verdict]} | ${r.detail} |`),
    '',
    ...report.results
      .filter(r => r.verdict === 'fail')
      .flatMap(r => [
        `## ${r.id} 不过`,
        '',
        `- 网络 ${r.net}，上面的引脚：${r.pins.join('、')}`,
        ...(r.decidingParts.length ? [`- 直接决定这个读数的器件：${r.decidingParts.join('、')}`] : []),
        `- 相关需求：${r.requirements.join('、') || '清单输入里没写'}`,
        '',
      ]),
  ].join('\n');
}
