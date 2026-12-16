// NextEDA: regression tests for the R013 LED-driver patch (calibration choice, not proposed upstream).
import test from 'node:test';
import assert from 'node:assert/strict';
import { comp, ledPins, lintOf, findingsOf } from './helpers.mjs';

const ht16k33 = pins => comp('u', 'U2', { 'Manufacturer Part': 'HT16K33A-28SOP', Name: 'HT16K33A-28SOP', Description: '开关频率:-;' }, pins);
const driverQuestions = (lint, designator) => lint.openQuestions.filter(q => q.related.includes(designator));

test('R013: LEDs on a matrix-driver IC are not P1 findings; each driver gets one open question', () => {
  const comps = {
    u: ht16k33([['1', 'VSS', 'GND'], ['2', 'COM0/AD', 'ROW0'], ['10', 'ROW15/K13/INT', 'COL0'], ['28', 'VDD', '5V']]),
    // A resistor on the power rail is not a current-limiting resistor.
    r: comp('r', 'R9', { Value: '10k' }, [['1', '1', '5V'], ['2', '2', 'GND']]),
  };
  for (let i = 0; i < 4; i++) comps[`l${i}`] = comp(`l${i}`, `LED${i + 1}`, {}, ledPins('COL0', 'ROW0'));
  const lint = lintOf(comps);
  assert.equal(findingsOf(lint, 'R013').length, 0);
  const q = driverQuestions(lint, 'U2');
  assert.equal(q.length, 1);
  assert.match(q[0].question, /4 颗 LED/);
});

test('R013: an IC recognised only by its description counts as an LED driver', () => {
  const lint = lintOf({
    u: comp('u', 'U7', { 'Manufacturer Part': 'XYZ9000', Name: 'XYZ9000', Description: '16通道 点阵驱动芯片' },
      [['1', 'VSS', 'GND'], ['2', 'OUT0', 'LEDK'], ['3', 'VDD', '5V']]),
    l: comp('l', 'LED1', {}, ledPins('5V', 'LEDK')),
  });
  assert.equal(findingsOf(lint, 'R013').length, 0);
  assert.equal(driverQuestions(lint, 'U7').length, 1);
});

test('R013: an IC that is not on the driver list does not hide the finding (the list is explicit, not a catch-all)', () => {
  const lint = lintOf({
    u: comp('u', 'U2', { 'Manufacturer Part': 'XYZ9000', Name: 'XYZ9000' }, [['1', 'VSS', 'GND'], ['2', 'P1', 'ROW0'], ['3', 'P2', 'COL0'], ['4', 'VDD', '5V']]),
    l: comp('l', 'LED1', {}, ledPins('COL0', 'ROW0')),
  });
  assert.equal(findingsOf(lint, 'R013').length, 1);
});

test('R013: a driver IC that only shares a power pin with the LED does not hide the finding', () => {
  const lint = lintOf({
    u: ht16k33([['1', 'VSS', 'GND'], ['2', 'COM0/AD', 'ROW0'], ['28', 'VDD', '5V']]),
    l: comp('l', 'LED1', {}, ledPins('5V', 'GND')),
  });
  assert.equal(findingsOf(lint, 'R013').length, 1);
  assert.equal(driverQuestions(lint, 'U2').length, 0);
});

test('R013: a driver-IC LED that also has a series resistor raises neither a finding nor a question', () => {
  const lint = lintOf({
    u: ht16k33([['1', 'VSS', 'GND'], ['2', 'COM0/AD', 'ROW0'], ['28', 'VDD', '5V']]),
    l: comp('l', 'LED1', {}, ledPins('N1', 'ROW0')),
    r: comp('r', 'R1', { Value: '330' }, [['1', '1', '5V'], ['2', '2', 'N1']]),
  });
  assert.equal(findingsOf(lint, 'R013').length, 0);
  assert.equal(driverQuestions(lint, 'U2').length, 0);
});

test('R013: a driver IC supply pin on the LED net is not a driver output and does not hide the finding', () => {
  const lint = lintOf({
    u: ht16k33([['1', 'VSS', 'GND'], ['2', 'VDD', 'N1']]),
    l: comp('l', 'LED1', {}, ledPins('N1', 'GND')),
  });
  assert.equal(findingsOf(lint, 'R013').length, 1);
  assert.equal(driverQuestions(lint, 'U2').length, 0);
});
