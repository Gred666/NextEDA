// NextEDA: USB-C CC terminations (R048, R061-R063). Values from USB Type-C R1.2 Tables 4-15 and 4-16.
import test from 'node:test';
import assert from 'node:assert/strict';
import { netlist, comp, lintOf } from './helpers.mjs';

const resistor = (designator, value, a, b, extra = {}) =>
  comp(designator, designator, value == null ? extra : { Value: value, ...extra }, [['1', '1', a], ['2', '2', b]]);
const port = (designator, cc1, cc2, numbers = ['A5', 'B5']) =>
  comp(designator, designator, {}, [[numbers[0], 'CC1', cc1], [numbers[1], 'CC2', cc2], ['A9', 'VBUS', '+5V']]);
const usb = port('J1', 'CC1', 'CC2');
const sink = (v1 = '5.1k', v2 = '5.1k') => ({ usb, r1: resistor('R1', v1, 'CC1', 'GND'), r2: resistor('R2', v2, 'CC2', 'GND') });
const source = (value, rail) => ({ usb, r1: resistor('R1', value, 'CC1', rail), r2: resistor('R2', value, 'CC2', rail) });
const judge = components => {
  const lint = lintOf({ v: comp('v', 'U9', {}, [['1', 'VBUS', '+5V']]), ...components });
  return {
    found: lint.findings.filter(f => /^R0(48|6[123])$/.test(f.ruleId)).map(f => `${f.ruleId} ${f.severity} ${f.location.designators} ${f.location.nets}`),
    asked: lint.openQuestions.filter(q => /CC[12]/.test(q.question)).map(q => q.question),
  };
};
const rules = components => judge(components).found.map(f => f.split(' ')[0]);
const quiet = components => assert.deepEqual(judge(components), { found: [], asked: [] });

test('5.1 kΩ is accepted however it is written', () => {
  for (const value of ['5.1k', '5.1K', '5K1', '5.1kΩ', '5.1 kΩ', '5.1kOhm', '5100', '5.1k 1%', '5.1kΩ ±1%', '5.1k\u2126']) quiet(sink(value, value));
});

test('CC1 and CC2 on one net is reported, with one resistor or two', () => {
  const tied = port('J1', 'CC', 'CC');
  assert.deepEqual(judge({ usb: tied, r1: resistor('R1', '5.1k', 'CC', 'GND') }).found, ['R061 P1 J1 CC']);
  assert.deepEqual(rules({ usb: tied, r1: resistor('R1', '5.1k', 'CC', 'GND'), r2: resistor('R2', '5.1k', 'CC', 'GND') }), ['R061']);
  assert.deepEqual(rules({ usb: tied }).sort(), ['R048', 'R048', 'R061']);
});

test('a pull-down outside 5.1 kΩ ±20 % is reported, between 10 % and 20 % it is a question', () => {
  for (const value of ['56k', '10k', '6.2k', '4k', '0R', '0']) assert.deepEqual(judge(sink('5.1k', value)).found, ['R062 P1 J1 CC2'], value);
  for (const value of ['4.7k', '5.6k', '4.59k', '5.61k']) quiet(sink(value, value));
  for (const value of ['4.3k', '6k']) {
    const result = judge(sink('5.1k', value));
    assert.deepEqual(result.found, [], value);
    assert.match(result.asked[0], /超过 10%/);
  }
});

test('parallel pull-downs are judged together', () => {
  quiet({ ...sink('10k'), r1b: resistor('R3', '10k', 'CC1', 'GND') });
  assert.deepEqual(rules({ ...sink(), r1b: resistor('R3', '5.1k', 'CC1', 'GND') }), ['R062']);
  quiet({ ...sink(), r1b: resistor('R3', '56k', 'CC1', 'GND', { DNP: 'yes' }) });
});

test('a value that cannot be read is a question, not a finding', () => {
  for (const value of [null, '', '0603', '0603WAF5101T5E']) {
    const result = judge(sink('5.1k', value));
    assert.deepEqual(result.found, [], String(value));
    assert.match(result.asked[0], /认不出来/, String(value));
  }
  // A resistor marked not fitted is no termination at all.
  assert.deepEqual(rules({ ...sink(), r2: resistor('R2', '5.1k', 'CC2', 'GND', { DNP: 'yes' }) }), ['R048']);
  const array = comp('rn', 'RN1', { Value: '5.1k' }, [['1', '1', 'CC1'], ['2', '2', 'GND'], ['3', '3', 'CC2'], ['4', '4', 'GND']]);
  const result = judge({ usb, rn: array });
  assert.deepEqual(result.found, []);
  assert.equal(result.asked.length, 2);
});

test('pull-ups are judged against the rail they go to', () => {
  for (const value of ['56k', '22k', '10k', '50k']) quiet(source(value, '+5V'));
  for (const value of ['36k', '12k', '4.7k']) quiet(source(value, '+3V3'));
  quiet(source('56k', 'VBUS'));
  for (const [value, rail] of [['5.1k', '+5V'], ['12k', '+5V'], ['56k', '+3V3'], ['24k', '+5V'], ['56k', '+12V']]) {
    assert.deepEqual(rules(source(value, rail)), ['R063', 'R063'], `${value} to ${rail}`);
  }
  const unknown = judge(source('56k', 'VCC'));
  assert.deepEqual(unknown.found, []);
  assert.match(unknown.asked[0], /电源电压是多少/);
});

test('both a pull-up and a pull-down on one CC pin is a question (dual role)', () => {
  const result = judge({ ...sink(), up: resistor('R3', '56k', 'CC1', '+5V') });
  assert.deepEqual(result.found, []);
  assert.match(result.asked[0], /双角色/);
});

test('a controller with CC pins provides the terminations', () => {
  const pd = comp('pd', 'U1', {}, [['10', 'CC1', 'CC1'], ['11', 'CC2', 'CC2'], ['1', 'VDD', '+3V3']]);
  const result = judge({ usb, pd });
  assert.deepEqual(result.found, []);
  assert.equal(result.asked.length, 2);
  assert.match(result.asked[0], /U1/);
  const mcu = comp('mcu', 'U2', {}, [['1', 'PB6/UCPD1_CC1', 'CC1'], ['2', 'PB4/UCPD1_CC2', 'CC2']]);
  assert.deepEqual(rules({ usb, mcu }), []);
  // A supply pin called VCC is not a CC pin.
  const other = comp('o', 'U3', {}, [['1', 'VCC', 'CC1']]);
  assert.deepEqual(rules({ usb, other }), ['R048', 'R048']);
});

test('a 0 Ω link is followed to the controller', () => {
  const pd = comp('pd', 'U1', {}, [['10', 'CC1', 'PD_CC1'], ['11', 'CC2', 'PD_CC2']]);
  const links = { l1: resistor('R1', '0R', 'CC1', 'PD_CC1'), l2: resistor('R2', '0R', 'CC2', 'PD_CC2') };
  assert.deepEqual(rules({ usb, pd, ...links }), []);
});

test('a plug with one CC pin, and a receptacle numbered A5/B5 whatever its designator', () => {
  quiet({ plug: comp('p', 'J2', {}, [['A5', 'CC', 'CC'], ['B5', 'VCONN', 'VCONN']]) });
  assert.deepEqual(rules({ usb: port('U5', 'CC1', 'CC2') }), ['R048', 'R048']);
});
