// NextEDA: recall samples. Each known-bad pattern must still be reported as P1 after the patches,
// and the matching good pattern must stay silent. Small hand-built netlists, no vendor data.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildModel } from '../scripts/parse-netlist.mjs';
import { mergeFindings } from '../scripts/merge-findings.mjs';
import { writeJson, ensureDir } from '../scripts/lib/util.mjs';
import { netlist, comp, ledPins, lintOf, findingsOf } from './helpers.mjs';

const resistor = (designator, value, a, b, extra = {}) => comp(designator, designator, { Value: value, ...extra }, [['1', '1', a], ['2', '2', b]]);
const mcu = comp('mcu', 'U1', { 'Manufacturer Part': 'CH32V203C8T6' },
  [['1', 'VDD', '3V3'], ['2', 'VSS', 'GND'], ['3', 'PA1', 'LED_GPIO'], ['4', 'PB6/SCL', 'SCL'], ['5', 'PB7/SDA', 'SDA']]);
const sensor = comp('sns', 'U2', { 'Manufacturer Part': 'LSM6DS3TR-C' },
  [['1', 'VDD', '3V3'], ['2', 'GND', 'GND'], ['3', 'SCL', 'SCL'], ['4', 'SDA', 'SDA']]);
const usbc = comp('usb', 'USB1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC2'], ['A9', 'VBUS', '+5V']]);
const vbusSink = comp('v', 'U3', {}, [['1', 'VBUS', '+5V']]);

const GOOD = {
  mcu, sensor, usbc, vbusSink,
  led: comp('led', 'LED1', {}, ledPins('N_LED', 'GND')),
  rled: resistor('R1', '330', 'LED_GPIO', 'N_LED'),
  scl: resistor('R2', '4.7k', 'SCL', '3V3'),
  sda: resistor('R3', '4.7k', 'SDA', '3V3'),
  cc1: resistor('R4', '5.1k', 'CC1', 'GND'),
  cc2: resistor('R5', '5.1k', 'CC2', 'GND'),
  a: resistor('R6', '10k', 'N6', 'N7', { 'Supplier Part': 'C25804' }),
  b: resistor('R7', '10k', 'N8', 'N9', { 'Supplier Part': 'C25804' }),
};
const RULES = ['R013', 'R009', 'R048', 'R050', 'R061', 'R062', 'R063'];

function without(components, ...keys) {
  const copy = { ...components };
  for (const k of keys) delete copy[k];
  return copy;
}

test('recall baseline: the good board raises none of the five patterns', () => {
  const lint = lintOf(GOOD);
  for (const id of RULES) assert.deepEqual(findingsOf(lint, id).map(f => f.severity), [], id);
});

const CASES = [
  ['R013', 'LED wired straight across 3V3 and GND', () => ({ ...without(GOOD, 'led', 'rled'), led: comp('led', 'LED1', {}, ledPins('3V3', 'GND')) }), 1],
  ['R013', 'LED driven from a GPIO with no series resistor', () => ({ ...without(GOOD, 'led', 'rled'), led: comp('led', 'LED1', {}, ledPins('LED_GPIO', 'GND')) }), 1],
  ['R009', 'I2C bus without pull-ups', () => without(GOOD, 'scl', 'sda'), 2],
  ['R050', 'one supplier part with two different values', () => ({ ...GOOD, b: resistor('R7', '4.7k', 'N8', 'N9', { 'Supplier Part': 'C25804' }) }), 1],
  ['R048', 'USB-C CC pins without Rd pull-downs', () => without(GOOD, 'cc1', 'cc2'), 2],
  ['R061', 'USB-C CC1 and CC2 on one net', () => ({ ...without(GOOD, 'cc2'), usbc: comp('usb', 'USB1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC1'], ['A9', 'VBUS', '+5V']]) }), 1],
  ['R062', 'USB-C CC pull-down of 56k instead of 5.1k', () => ({ ...GOOD, cc2: resistor('R5', '56k', 'CC2', 'GND') }), 1],
  ['R063', 'USB-C CC pull-up of 5.1k', () => ({ ...GOOD, cc1: resistor('R4', '5.1k', 'CC1', '+5V'), cc2: resistor('R5', '5.1k', 'CC2', '+5V') }), 2],
];

for (const [ruleId, name, build, count] of CASES) {
  test(`recall: ${name} is reported as ${ruleId} P1`, () => {
    const found = findingsOf(lintOf(build()), ruleId);
    assert.equal(found.length, count);
    for (const f of found) assert.equal(f.severity, 'P1');
  });
}

test('merge rejects an AI P1 finding whose evidence does not exist in the netlist and records the rejection', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-recall-'));
  writeJson(path.join(dir, 'model.json'), buildModel(netlist(GOOD)));
  writeJson(path.join(dir, 'lint.json'), { findings: [], openQuestions: [], coverage: {} });
  ensureDir(path.join(dir, 'ai'));
  const noEvidence = { id: 'AI-1', severity: 'P1', confidence: 'high', category: 'component', title: 'claim without evidence', evidence: [], location: { pages: [], designators: [], uids: [], nets: [] } };
  const wrongEvidence = { ...noEvidence, id: 'AI-2', title: 'claim about a part that is not there', evidence: [{ kind: 'pin', uid: 'nope', designator: 'U9', pin: '1', net: '3V3' }] };
  writeJson(path.join(dir, 'ai', 'findings.ai.test.json'), { findings: [noEvidence, wrongEvidence] });
  const result = mergeFindings({ outDir: dir, aiDir: path.join(dir, 'ai'), lang: 'zh', mode: 'standard' });
  assert.equal(result.findings.length, 0);
  assert.equal(result.coverage.aiRejected.length, 2);
  fs.rmSync(dir, { recursive: true, force: true });
});
