import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { DATASHEETS } from '../lib/datasheet.mjs';
import { judgeReport, RECORDS } from './selection.mjs';

const read = rel => JSON.parse(fs.readFileSync(new URL(rel, import.meta.url), 'utf8'));
const gate = (name, status, reasons = []) => ({ gate: name, status, reasons });
const report = (...gates) => ({ gates, comparison: gate('comparison', 'pass') });

test('the records name the parts of the selection table and their locked datasheets', () => {
  const table = read('./fixtures/selection.json').parts;
  // A part outside the table has no locked datasheet yet, so its record may not cite one.
  for (const key of RECORDS.filter(k => !table.some(p => p.key === k))) {
    const record = read(`./fixtures/selections/${key}.json`);
    assert.equal(record.datasheet, undefined, key);
    assert.deepEqual([record.inputs, record.checks, record.pins], [{}, [], []], key);
  }
  for (const { key, lcsc } of table) {
    assert.ok(RECORDS.includes(key), `${key} has no record`);
    const record = read(`./fixtures/selections/${key}.json`);
    assert.equal(record.part.lcsc, lcsc);
    assert.equal(record.datasheet, DATASHEETS[key].sha256);
    const known = new Set(Object.values(DATASHEETS).map(s => s.sha256));
    for (const input of Object.values(record.inputs)) assert.ok(!input.datasheet || known.has(input.datasheet));
  }
});

test('every record names its part as the library does', () => {
  const library = read('./fixtures/library-readback.json');
  for (const key of RECORDS) {
    const { part } = read(`./fixtures/selections/${key}.json`);
    const found = library[part.lcsc];
    assert.ok(found, `${key}: ${part.lcsc} was not read from the library`);
    assert.deepEqual([part.mpn, part.package], [found.mpn, found.package], key);
  }
});

test('a failing gate fails the case unless it is a known gap, and a known gap never passes', () => {
  assert.equal(judgeReport('esp32c3', report(gate('supply', 'fail', ['缺货']))).status, 'fail');
  const gap = judgeReport('tpd4e05u06', report(gate('supply', 'fail', ['缺货'])));
  assert.equal(gap.status, 'unverified');
  assert.match(gap.actual, /买得到不过/);
  assert.equal(judgeReport('tpd4e05u06', report(gate('fit', 'fail', ['脚错']))).status, 'fail');
  assert.equal(judgeReport('sht4x', report(gate('fit', 'pass'))).status, 'pass');
  assert.equal(judgeReport('sht4x', report(gate('fit', 'unverified', ['没读回']))).status, 'unverified');
});

test('a what-if that comes up short is named in the result line', () => {
  const margin = (name, value, advisory) => ({ name, margin: value, advisory, formula: `${name} 算式` });
  const out = judgeReport('ams1117', {
    ...report(gate('worstCase', 'unverified', ['缺输入'])),
    margins: [margin('热态', -0.05, true), margin('常温', 0.03, true), margin('压差', -0.1)],
  });
  assert.equal(out.status, 'unverified');
  assert.match(out.actual, /按假设条件算不够：热态：热态 算式$/m);
  assert.doesNotMatch(out.actual.split('按假设条件算不够')[1], /常温|压差/);
});

test('the highest ambient temperature is stated in the result line, rounded down', () => {
  const margins = [{ name: '环境温度上限（90 ℃/W），对比室温', margin: 20.04, formula: 'e = 45.0446 ≥ ta25 = 25.0000（ta25=25 °C）' }];
  const out = judgeReport('ams1117', { ...report(gate('worstCase', 'unverified', ['假设'])), margins });
  assert.match(out.actual, /估算（输入未全部核实）：环境温度上限（90 ℃\/W）约 45 ℃/);
});
