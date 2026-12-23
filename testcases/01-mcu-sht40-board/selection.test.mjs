import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { DATASHEETS } from '../lib/datasheet.mjs';
import { judgeReport, libraryReadback, RECORDS } from './selection.mjs';

const read = rel => JSON.parse(fs.readFileSync(new URL(rel, import.meta.url), 'utf8'));
const gate = (name, status, reasons = []) => ({ gate: name, status, reasons });
const report = (...gates) => ({ gates, comparison: gate('comparison', 'pass') });

test('the records name the parts of the selection table and their locked datasheets', () => {
  const table = read('./fixtures/selection.json').parts;
  assert.deepEqual(RECORDS.toSorted(), table.map(p => p.key).toSorted());
  for (const { key, lcsc } of table) {
    const record = read(`./fixtures/selections/${key}.json`);
    assert.equal(record.part.lcsc, lcsc);
    assert.equal(record.datasheet, DATASHEETS[key].sha256);
    const known = new Set(Object.values(DATASHEETS).map(s => s.sha256));
    for (const input of Object.values(record.inputs)) assert.ok(!input.datasheet || known.has(input.datasheet));
  }
});

test('the library readback keeps pins and drops the LCSC suffix of a part name', () => {
  const out = libraryReadback({ C1: { name: 'AB_C1', pins: [{ pinNumber: '1', pinName: 'A', x: 3 }] } });
  assert.deepEqual(out, { C1: { mpn: 'AB', pins: [{ pinNumber: '1', pinName: 'A' }] } });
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
