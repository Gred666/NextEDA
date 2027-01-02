// NextEDA: regression tests for which LEDs R013 reports, asks about or accepts (calibration choice, not proposed upstream).
import test from 'node:test';
import assert from 'node:assert/strict';
import { comp, ledPins, lintOf, findingsOf } from './helpers.mjs';

const ic = (pins, props = {}) => comp('u', 'U2', { 'Manufacturer Part': 'XYZ9000', ...props }, [['90', 'GND', 'GND'], ['91', 'VDD', '5V'], ...pins]);
const resistor = (designator, a, b) => comp(designator, designator, { Value: '330' }, [['1', '1', a], ['2', '2', b]]);
const led = (designator, anode, cathode) => comp(designator, designator, {}, ledPins(anode, cathode));
const reported = lint => findingsOf(lint, 'R013').map(f => f.params.designator).sort();
const asked = lint => lint.openQuestions.filter(q => /LED/.test(q.question));

/** Each case: what is drawn, the LEDs R013 reports, and how many LED questions it asks. */
const check = (name, parts, p1, questions) => test(`R013: ${name}`, () => {
  const lint = lintOf(Object.fromEntries(parts.map(c => [c.props['Unique ID'], c])));
  assert.deepEqual(reported(lint), p1);
  assert.equal(asked(lint).length, questions);
});

test('R013: LEDs on an unknown IC are asked about once, whatever the part is called', () => {
  const lint = lintOf({
    u: ic([['2', 'COM0/AD', 'ROW0'], ['3', 'ROW15/K13/INT', 'COL0']]),
    ...Object.fromEntries([1, 2, 3, 4].map(i => [`l${i}`, led(`LED${i}`, 'COL0', 'ROW0')])),
  });
  assert.deepEqual(reported(lint), []);
  const [q, ...rest] = asked(lint);
  assert.equal(rest.length, 0);
  assert.match(q.question, /^4 颗 LED（LED1、LED2、LED3…）接在 U2（XYZ9000）/);
  assert.deepEqual(q.related, ['U2', 'LED1', 'LED2', 'LED3']);
});

for (const name of ['PA1', 'PC13-TAMPER-RTC', 'PH0/OSC_IN', 'GPIO18', 'IO0', 'GP4', 'RA0/AN0', 'P1.0/TA0CLK', 'P13', 'PTB2', 'MTMS/GPIO4', 'P000']) {
  check(`an LED straight on the general-purpose pin ${name} is P1`, [ic([['2', name, 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);
}
for (const name of ['OUT0', 'SW', 'SEG1/KS1', 'COM0', 'LED0', 'CA1', '1', '', 'P0+']) {
  check(`an LED on the IC pin "${name}" is a question`, [ic([['2', name, 'N1']]), led('LED1', '5V', 'N1')], [], 1);
}

check('an LED across the rails is P1 beside an IC', [ic([['2', 'OUT0', 'N9']]), led('LED1', '5V', 'GND')], ['LED1'], 0);
check('an IC supply pin on the LED net drives nothing', [comp('u', 'U2', {}, [['1', 'GND', 'GND'], ['2', 'VDD', 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('an NC pin on the LED net drives nothing', [ic([['2', 'NC', 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('an unclassified part with more than two pins counts as an IC',
  [comp('m', 'M1', {}, [['1', 'A1', 'N1'], ['2', 'A2', 'N2'], ['3', 'A3', 'N3']]), led('LED1', '5V', 'N1')], [], 1);
check('an unclassified two-pin part does not', [comp('m', 'M1', {}, [['1', '1', 'N1'], ['2', '2', 'GND']]), led('LED1', '5V', 'N1')], ['LED1'], 0);
check('a GPIO on one side does not hide a sink pin on the other', [ic([['2', 'PA1', 'A'], ['3', 'OUT0', 'K']]), led('LED1', 'A', 'K')], [], 1);
check('an LED between two GPIOs is P1', [ic([['2', 'PA1', 'A'], ['3', 'PA2', 'K']]), led('LED1', 'A', 'K')], ['LED1'], 0);

check('a pull-down beside a GPIO-driven LED limits nothing', [ic([['2', 'PA1', 'N1']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N1', 'GND')], ['LED1'], 0);
check('a pull-down to another ground net limits nothing', [led('LED1', 'N1', 'GND'), resistor('R1', 'N1', 'AGND')], ['LED1'], 0);
check('a pull-up beside an LED that returns to power limits nothing', [led('LED1', '5V', 'N1'), resistor('R1', 'N1', '3V3')], ['LED1'], 0);
check('a resistor across the LED limits nothing', [led('LED1', 'A', 'K'), resistor('R1', 'A', 'K')], ['LED1'], 0);
check('a resistor from a GPIO node to another signal is a branch', [ic([['2', 'PA1', 'N1']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N1', 'Q_BASE')], ['LED1'], 0);
check('a pull-up on a GPIO node limits nothing while the pin drives', [ic([['2', 'PA1', 'N1']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N1', '3V3')], ['LED1'], 0);
check('a series resistor from the GPIO counts', [ic([['2', 'PA1', 'DRV']]), resistor('R1', 'DRV', 'N1'), led('LED1', 'N1', 'GND'), resistor('R2', 'N1', 'GND')], [], 0);
check('a series resistor on the far side of a GPIO LED counts', [ic([['2', 'PA1', 'N0']]), led('LED1', 'N0', 'N1'), resistor('R1', 'N1', 'GND')], [], 0);
check('a sense resistor under an IC feedback pin counts', [ic([['2', 'FB', 'SENSE'], ['3', 'SW', 'OUT']]), led('LED1', 'OUT', 'SENSE'), resistor('R1', 'SENSE', 'GND')], [], 0);
check('a resistor array on the node is taken as in series',
  [led('LED1', 'N1', 'GND'), comp('rn', 'RN1', {}, [['1', '1', 'N1'], ['2', '2', 'GND'], ['3', '3', 'X'], ['4', '4', 'Y']])], [], 0);

const string = [led('LED1', 'TOP', 'M1'), led('LED2', 'M1', 'M2'), led('LED3', 'M2', 'BOT')];
check('a string of LEDs on an IC is one question', [ic([['2', 'SW', 'TOP'], ['3', 'FB', 'BOT']]), ...string], [], 1);
check('a string of LEDs with one resistor is accepted', [...string, resistor('R1', 'BOT', 'GND')], [], 0);
check('a string of LEDs across a GPIO and ground is P1', [ic([['2', 'PA1', 'TOP'], ['3', 'OUT0', 'N9']]), ...string, resistor('R1', 'TOP', 'GND')], ['LED1', 'LED2', 'LED3'], 0);
check('parallel LEDs are not a string', [led('LED1', 'N1', 'GND'), led('LED2', 'N1', 'GND')], ['LED1', 'LED2'], 0);
check('a node with a third part on it ends the string',
  [led('LED1', '5V', 'N1'), led('LED2', 'N1', 'GND'), resistor('R1', 'N1', 'GND')], ['LED2'], 0);
check('a rail ends the string even when only two LEDs are on it',
  [led('LED1', '5V', 'N1'), led('LED2', '5V', 'GND'), resistor('R1', 'N1', 'GND')], ['LED2'], 0);

test('R013: a chip described as an LED driver is an IC, not an LED', () => {
  for (const Description of ['LED驱动', '类型:LED恒流驱动', 'LED 矩阵驱动芯片', 'LED Backlight Driver', 'LED控制器']) {
    const lint = lintOf({ u: ic([['2', 'OUT', 'N1']], { Description }), l: led('LED1', '5V', 'N1') });
    assert.deepEqual(reported(lint), [], Description);
    assert.equal(asked(lint).length, 1, Description);
  }
});

test('R013: an LED described with its drive current is still an LED', () => {
  for (const Description of ['LED,红色', 'LED 驱动电流:20mA', 'LED;驱动方式:恒流']) {
    const lint = lintOf({ d: comp('d', 'U5', { Description }, ledPins('5V', 'GND')) });
    assert.deepEqual(reported(lint), ['U5'], Description);
  }
});

test('R056: the current is estimated from the series resistor, not from one beside the LED or on ground', () => {
  const lint = lintOf({
    u: ic([['2', 'OUT0', 'N1']]),
    g: comp('g', 'R3', { Value: '1M' }, [['1', '1', 'GND'], ['2', '2', 'Y']]),
    p: comp('p', 'R2', { Value: '1M' }, [['1', '1', 'N1'], ['2', '2', 'GND']]),
    r: comp('r', 'R1', { Value: '330' }, [['1', '1', 'N1'], ['2', '2', 'X']]),
    l: led('LED1', 'N1', 'GND'),
  });
  assert.deepEqual(findingsOf(lint, 'R056'), []);
});
