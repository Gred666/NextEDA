// MFG-029: decoupling capacitor distance.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { checkDecoupling, readLimits } from '../lib/decoupling.mjs';

/** Sizes default to a point, so that edge and centre distances agree in the tests that are not about them. */
const pad = (name, net, xMm, yMm = 0, layer = 'TOP', size = [0.0001, 0.0001, 0]) => ({ name, ref: name.split('.')[0], net, xMm, yMm, layer, widthMm: size[0], heightMm: size[1], rotation: size[2] });
/** U1.1 is the pin under test at the origin; C1 joins its net to ground `mm` away. */
const board = (mm, { net = '3V3', ground = 'GND' } = {}) => [pad('U1.1', net, 0), pad('U1.2', 'GND', 1), pad('C1.1', net, mm), pad('C1.2', ground, mm + 1)];
const part = (pinName, subPart) => ({ U1: { subPart, pins: [{ pinNumber: '1', pinName }, { pinNumber: '2', pinName: 'GND' }] } });
const run = (mm, { name = 'VDD', subPart = 'PIC32MX170F256B.1', limits, ...rest } = {}) => checkDecoupling({ pads: board(mm, rest), parts: part(name, subPart), limits });

test('a pin of a listed part over its datasheet limit is a P1 with both positions and the page', () => {
  const out = run(6.01);
  assert.equal(out.findings.length, 1);
  const [f] = out.findings;
  assert.equal(f.severity, 'P1');
  assert.equal(f.provisional, false);
  assert.deepEqual(f.designators, ['U1', 'C1']);
  assert.match(f.observation, /U1\.1 \(VDD\) on 3V3 at \(0, 0\) mm.*C1\.1 at \(6\.01, 0\) mm, is 6\.01 mm away from pad edge.*limit is 6 mm \(Microchip DS60001168L.*page 27/);
  assert.equal(out.pins[0].basis, 'datasheet');
});

test('a pin at the limit passes and keeps its measurement', () => {
  const out = run(6);
  assert.deepEqual(out.findings, []);
  assert.equal(out.pins[0].distanceMm, 6);
  assert.equal(out.pins[0].over, false);
});

test('a part with no limit on file is only warned about, as provisional', () => {
  for (const subPart of ['AP2112K-3.3TRG1.1', 'PIC32MX270F256H.1', 'PIC32MX570F512L.1']) {
    const [f] = run(9, { subPart }).findings;
    assert.equal(f.severity, 'P2', subPart);
    assert.equal(f.provisional, true);
    assert.match(f.title, /provisional/);
    assert.match(f.observation, /no limit on file/);
  }
});

test('every listed limit names a document, section, page and address', () => {
  const { parts } = JSON.parse(fs.readFileSync(new URL('../lib/decoupling-limits.json', import.meta.url), 'utf8'));
  assert.ok(parts.length > 0);
  for (const p of parts) {
    assert.ok(p.maxMm > 0 && p.source.document && p.source.section && Number.isInteger(p.source.page) && p.source.url.startsWith('https://') && p.source.says, p.match);
  }
});

test("a caller's limit binds, and the tightest of the sourced limits wins", () => {
  const limit = maxMm => [{ pin: 'U1.1', maxMm, source: 'project rule p. 3' }];
  const tight = run(3, { subPart: 'X', limits: limit(2) });
  assert.equal(tight.findings[0].severity, 'P1');
  assert.equal(tight.pins[0].basis, 'caller');
  // A looser limit from the caller does not lift the datasheet's.
  const loose = run(7, { limits: limit(20) });
  assert.equal(loose.findings[0].severity, 'P1');
  assert.equal(loose.pins[0].limitMm, 6);
  // For a part with nothing on file the caller's looser number replaces the provisional one.
  assert.deepEqual(run(9, { subPart: 'X', limits: limit(10) }).findings, []);
  // part: covers every power pin of the IC.
  assert.equal(run(3, { subPart: 'X', limits: [{ part: 'U1', maxMm: 2, source: 's' }] }).findings.length, 1);
});

test('supply pins are told by their names; other pins on the same net are left alone', () => {
  const measured = (name, net) => run(9, { name, net }).pins.map(p => p.pin);
  for (const name of ['VDD', 'VCC', 'AVDD', 'IOVDD', 'VDDA', 'VDD3P3_CPU', 'VBAT', 'VIN', 'VOUT', '3V3', 'VS']) assert.deepEqual(measured(name, '3V3'), ['U1.1'], name);
  for (const name of ['EN', 'FB', 'BOOT', 'PA0', 'VREF', 'VCAP', 'GND']) assert.deepEqual(measured(name, '3V3'), [], name);
  assert.deepEqual(measured('OUT', '3V3'), ['U1.1']);
  assert.deepEqual(measured('OUT', 'AUDIO_L'), []);
});

test("a regulator's output pin and tab are one output; two supply pins of one name are two", () => {
  const two = name => ({
    pads: [pad('U1.1', '3V3', 0), pad('U1.2', '3V3', 20), pad('C1.1', '3V3', 2), pad('C1.2', 'GND', 3)],
    parts: { U1: { subPart: 'X', pins: [{ pinNumber: '1', pinName: name }, { pinNumber: '2', pinName: name }] } },
  });
  const tab = checkDecoupling(two('VOUT'));
  assert.deepEqual([tab.pins.map(p => p.pin), tab.findings.length], [['U1.1'], 0]);
  const supply = checkDecoupling(two('VDD'));
  assert.deepEqual([supply.pins.map(p => p.pin), supply.findings.length], [['U1.1', 'U1.2'], 1]);
});

test('a capacitor counts only when its other side is on ground', () => {
  assert.equal(run(2, { ground: 'AGND' }).pins[0].capacitor, 'C1.1');
  const series = run(2, { ground: 'SDA' });
  assert.equal(series.pins[0].capacitor, null);
  assert.match(series.findings[0].observation, /no capacitor joins 3V3 to ground/);
  assert.equal(series.findings[0].severity, 'P1');
  assert.deepEqual(series.findings[0].designators, ['U1']);
});

test('the nearest capacitor is measured, and another layer is said', () => {
  const pads = [...board(9), pad('C2.1', '3V3', 0, 4, 'BOTTOM'), pad('C2.2', 'GND', 1, 4, 'BOTTOM')];
  const out = checkDecoupling({ pads, parts: part('VDD', 'PIC32MX170F256B') });
  assert.equal(out.pins[0].capacitor, 'C2.1');
  assert.equal(out.pins[0].distanceMm, 4);
  assert.equal(out.pins[0].sameLayer, false);
  assert.deepEqual(out.findings, []);
});

test('pins that cannot be told apart and limits that match nothing are reported as not checked', () => {
  const unnamed = checkDecoupling({ pads: board(2), parts: {} });
  assert.deepEqual(unnamed.pins, []);
  assert.deepEqual(unnamed.skipped.map(s => s.checkId), ['MFG-029:pins']);
  // Declaring the pin is enough to measure it without a name.
  assert.equal(checkDecoupling({ pads: board(2), parts: {}, limits: [{ pin: 'U1.1', maxMm: 1, source: 's' }] }).findings[0].severity, 'P1');
  // A signal pin without a name, on a net with no capacitor, is not a supply.
  assert.deepEqual(checkDecoupling({ pads: [pad('U1.1', 'SDA', 0)], parts: {} }).skipped, []);
  const typo = run(2, { limits: [{ pin: 'U9.1', maxMm: 3, source: 's' }, { part: 'U7', maxMm: 3, source: 's' }] });
  assert.deepEqual(typo.skipped.map(s => s.checkId), ['MFG-029:U9.1', 'MFG-029:U7']);
});

test('a limit that cannot be read is refused', () => {
  const ok = { pin: 'U1.1', maxMm: 3, source: 'p. 4' };
  assert.equal(readLimits([ok]).length, 1);
  for (const [bad, why] of [
    [{}, /must be an array/],
    [[null], /must be an object/],
    [[{ ...ok, extra: 1 }], /unknown field extra/],
    [[{ ...ok, part: 'U1' }], /either pin.*or part/],
    [[{ maxMm: 3, source: 's' }], /either pin.*or part/],
    [[{ ...ok, maxMm: 0 }], /above 0/],
    [[{ ...ok, maxMm: '3' }], /above 0/],
    [[{ ...ok, maxMm: Infinity }], /above 0/],
    [[{ ...ok, source: '  ' }], /source must say/],
    [[{ pin: 'U1.1', maxMm: 3 }], /source must say/],
  ]) assert.throws(() => readLimits(bad), why);
});

/** U1.1 is a SOIC pad 2 mm long, C1.1 a 1 x 1 mm pad, their centres `mm` apart along the long axis. */
const sized = (mm, { pin = [2, 0.6, 0], cap = [1, 1, 0] } = {}) => checkDecoupling({
  pads: [pad('U1.1', '3V3', 0, 0, 'TOP', pin), pad('C1.1', '3V3', mm, 0, 'TOP', cap), pad('C1.2', 'GND', mm + 2)],
  parts: part('VDD', 'PIC32MX170F256B'),
});

test('the distance judged is between pad outlines: centres over the limit alone do not block', () => {
  const near = sized(6.5);
  assert.deepEqual([near.pins[0].edgeMm, near.pins[0].centreMm, near.pins[0].distanceMm, near.pins[0].measured], [5, 6.5, 5, 'edge']);
  assert.deepEqual(near.findings, []);
  const far = sized(7.6);
  assert.equal(far.pins[0].edgeMm, 6.1);
  assert.deepEqual(far.findings.map(f => f.severity), ['P1']);
  assert.match(far.findings[0].observation, /6\.1 mm away from pad edge to pad edge \(7\.6 mm between centres\)/);
});

test('a turned pad is measured as it lies', () => {
  // Turned 90 degrees the pin pad reaches only 0.3 mm towards the capacitor, not 1 mm.
  assert.equal(sized(7.5, { pin: [2, 0.6, 90] }).pins[0].edgeMm, 6.7);
  assert.equal(sized(7.5, { pin: [2, 0.6, 0] }).pins[0].edgeMm, 6);
  assert.equal(sized(7.5, { cap: [3, 1, -90] }).pins[0].edgeMm, 6);
  // Diagonal: a corner is the closest point.
  assert.ok(Math.abs(sized(5, { pin: [2, 2, 45] }).pins[0].edgeMm - (5 - Math.SQRT2 - 0.5)) < 0.01);
  assert.equal(sized(0.5).pins[0].edgeMm, 0);
  // One outline wholly inside the other, and two crossed bars with no corner inside either.
  assert.equal(sized(0, { pin: [2, 2, 0], cap: [0.2, 0.2, 0] }).pins[0].edgeMm, 0);
  assert.equal(sized(0, { pin: [4, 0.2, 0], cap: [0.2, 4, 0] }).pins[0].edgeMm, 0);
});

test('without the sizes of both pads a pin over its limit is only warned about', () => {
  for (const missing of [{ pin: [] }, { cap: [] }, { cap: [1, 1, undefined] }]) {
    const out = sized(7, missing);
    assert.deepEqual([out.pins[0].measured, out.pins[0].edgeMm, out.pins[0].distanceMm], ['centre', null, 7]);
    assert.deepEqual(out.findings.map(f => [f.severity, f.provisional]), [['P2', true]]);
    assert.match(out.findings[0].title, /pad sizes unknown/);
    assert.match(out.findings[0].observation, /the trace could be shorter/);
  }
  assert.deepEqual(sized(5, { cap: [] }).findings, []);
  // A second capacitor without a size, farther by centres, may still be the closer one.
  const pads = [pad('U1.1', '3V3', 0), pad('C1.1', '3V3', 7), pad('C1.2', 'GND', 8), pad('C2.1', '3V3', 7.2, 0, 'TOP', []), pad('C2.2', 'GND', 9)];
  const out = checkDecoupling({ pads, parts: part('VDD', 'PIC32MX170F256B') });
  assert.deepEqual(out.findings.map(f => f.severity), ['P2']);
});
