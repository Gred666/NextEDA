// NextEDA: one parser for the voltage a rail's name states (#300). Upstream read +3V3 as 3 V and VCC_3V3 as nothing.
import test from 'node:test';
import assert from 'node:assert/strict';
import { parseRailVoltage } from '../scripts/lint.mjs';
import { comp, findingsOf, lintOf } from './helpers.mjs';

test('rail names give their voltage', () => {
  const cases = {
    '3V3': 3.3, '+3V3': 3.3, 'VCC_3V3': 3.3, 'VCC3V3': 3.3, 'P3V3_EN': 3.3, '3V3A': 3.3, 'VDD_1V8': 1.8,
    '+5V': 5, '5V0': 5, '+5V_USB': 5, 'VDD_5V': 5, 'VCC_5VA': 5, '1.8V': 1.8, '+3.3V': 3.3, '+12V': 12, '12VIN': 12,
    VBUS: 5, VBUS_IN: 5, ' +3V3 ': 3.3,
  };
  for (const [name, volts] of Object.entries(cases)) assert.equal(parseRailVoltage(name), volts, name);
});

test('names that state no voltage give null', () => {
  for (const name of ['VCC', 'VDD', 'GND', '', null, undefined, 'CH1VOUT', 'V3.3', 'NET1']) {
    assert.equal(parseRailVoltage(name), null, String(name));
  }
  assert.equal(parseRailVoltage('CH1VOUT'), null);
});

const led = (anode, ohms) => ({
  led: comp('led', 'LED1', { Category: 'led' }, [['1', 'A', anode], ['2', 'K', 'N1']]),
  r: comp('r', 'R4', { Value: ohms }, [['1', '1', 'N1'], ['2', '2', 'GND']]),
});

test('R056 reads +3V3 as 3.3 V, not 3 V', () => {
  // 2.7 kΩ: about 0.56 mA at 3.3 V (in range), about 0.44 mA at 3 V (reported as too low).
  for (const rail of ['3V3', '+3V3']) assert.deepEqual(findingsOf(lintOf(led(rail, '2.7k')), 'R056'), [], rail);
  assert.equal(findingsOf(lintOf(led('+3V3', '4.7k')), 'R056').length, 1);
});

test('R056 estimates an LED on VCC_3V3, which upstream skipped', () => {
  const [found] = findingsOf(lintOf(led('VCC_3V3', '4.7k')), 'R056');
  assert.equal(found?.params.designator, 'LED1');
  assert.deepEqual(findingsOf(lintOf(led('VCC_3V3', '330R')), 'R056'), []);
});

test('R056 takes a GPIO-driven LED\'s voltage from the driver\'s supply pins, not a signal net naming a voltage', () => {
  // The MCU runs on +3V3; its PA0 only senses a 12 V input through a divider.
  const gpioLed = ohms => ({
    mcu: comp('u1', 'U1', { Category: 'ic' }, [
      ['1', 'PA0', 'VIN_12V_SENSE'], ['2', 'VDD', '+3V3'], ['3', 'PA1', 'IO_LED'], ['4', 'VSS', 'GND'],
    ]),
    led: comp('led', 'LED1', { Category: 'led' }, [['1', 'A', 'IO_LED'], ['2', 'K', 'N1']]),
    r: comp('r', 'R4', { Value: ohms }, [['1', '1', 'N1'], ['2', '2', 'GND']]),
  });
  // 330 Ω: under 5 mA at 3.3 V, but over 20 mA if 12 V were taken.
  assert.deepEqual(findingsOf(lintOf(gpioLed('330')), 'R056'), []);
  // 10 kΩ: about 0.15 mA at 3.3 V, so the supply voltage is still read.
  assert.match(findingsOf(lintOf(gpioLed('10k')), 'R056')[0]?.params.current ?? '', /0\.15mA/);
});

test('R063 judges a CC pull-up on +3V3 against the 3.3 V values', () => {
  const port = comp('J1', 'J1', {}, [['A5', 'CC1', 'CC1'], ['B5', 'CC2', 'CC2'], ['A9', 'VBUS', '+5V']]);
  const pullUps = value => ({
    port,
    v: comp('v', 'U9', {}, [['1', 'VDD', '+3V3']]),
    r1: comp('r1', 'R1', { Value: value }, [['1', '1', 'CC1'], ['2', '2', '+3V3']]),
    r2: comp('r2', 'R2', { Value: value }, [['1', '1', 'CC2'], ['2', '2', '+3V3']]),
  });
  assert.deepEqual(findingsOf(lintOf(pullUps('36k')), 'R063'), []);
  assert.equal(findingsOf(lintOf(pullUps('56k')), 'R063').length, 2);
});
