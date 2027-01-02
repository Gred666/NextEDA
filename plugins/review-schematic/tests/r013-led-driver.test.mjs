// NextEDA: regression tests for which LEDs R013 reports, asks about or accepts (calibration choice, not proposed upstream).
import test from 'node:test';
import assert from 'node:assert/strict';
import { comp, ledPins, lintOf, findingsOf } from './helpers.mjs';

const ic = (pins, props = {}) => comp('u', 'U2', { 'Manufacturer Part': 'XYZ9000', ...props }, [['90', 'GND', 'GND'], ['91', 'VDD', '5V'], ...pins]);
const two = (designator, a, b, props = {}) => comp(designator, designator, props, [['1', '1', a], ['2', '2', b]]);
const resistor = (designator, a, b, Value = '330') => two(designator, a, b, { Value });
const led = (designator, anode, cathode, props = {}) => comp(designator, designator, props, ledPins(anode, cathode));
const transistor = (designator, gate, drain, source, [g, d, s] = 'GDS') =>
  comp(designator, designator, {}, [['1', g, gate], ['2', s, source], ['3', d, drain]]);
/** An RGB LED with a common anode, as the LCSC symbols draw it. */
const rgb = (designator, anode, r, g, b) => comp(designator, designator, {}, [['1', 'R-', r], ['2', 'COM+', anode], ['3', 'G-', g], ['4', 'B-', b]]);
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

// Names taken from LCSC symbols: STM32, ESP32, RP2040, PIC, MSP430, Kinetis, ATmega328P, STM8, Nuvoton, CP2102N, CC2642, CC1310.
for (const name of ['PA1', 'PC13-TAMPER-RTC', 'PH0/OSC_IN', 'GPIO18', 'IO0', 'GP4', 'RA0/AN0', 'RB15', 'P1.0/TA0CLK', 'P13', 'PTB2', 'MTMS/GPIO4', 'P000',
  '(PCINT23/AIN1)PD7', 'TIM1_CH1N/AIN0/(HS) PB0', 'PB.5', 'GPIO.0/TXT', 'DIO5', 'DIO_0', 'PIO0_7']) {
  check(`an LED straight on the general-purpose pin ${name} is P1`, [ic([['2', name, 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);
}
for (const name of ['OUT0', 'SW', 'SEG1/KS1', 'COM0', 'LED0', 'CA1', '1', '', 'P0+', 'PWM1', 'OUT_P1']) {
  check(`an LED on the IC pin "${name}" is a question`, [ic([['2', name, 'N1']]), led('LED1', '5V', 'N1')], [], 1);
}
for (const port of ['P0_0', 'P00', 'IO0_0', 'GPIO7']) {
  check(`a port named ${port} on a chip with I2C pins of its own may be a current sink (AW9523)`,
    [ic([['2', port, 'N1'], ['3', 'SCL', 'SCL'], ['4', 'SDA', 'SDA']]), led('LED1', '5V', 'N1')], [], 1);
}
check('a port that can also be I2C is still a GPIO', [ic([['2', 'PC4(ADC4/SDA/PCINT12)', 'SDA'], ['3', 'PD2', 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);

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
// An open-drain port (8051 P0) lights the LED through its pull-up; a pin that only senses the node (an ADC) drives nothing.
check('a pull-up on a GPIO node may be what lights the LED', [ic([['2', 'P0.0/AD0', 'N1']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N1', '3V3')], [], 1);
check('a resistor under the LED with a GPIO on the node may be sensed by it', [ic([['2', 'PA0', 'N1']]), led('LED1', '5V', 'N1'), resistor('R1', 'N1', 'GND')], [], 1);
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

check('a test point, a capacitor and a TVS on its nodes do not end the string',
  [...string, resistor('R1', 'BOT', 'GND'), comp('tp', 'TP1', {}, [['1', '1', 'M1']]), two('C1', 'M1', 'GND'), two('TVS1', 'M2', 'GND')], [], 0);
check('LEDs with several cathode pins form a string too', [
  ...['LED1', 'LED2'].map((d, i) => comp(d, d, {}, [['1', 'K', `M${i}`], ['2', 'K', `M${i}`], ['3', 'K', `M${i}`], ['4', 'A', i ? 'M0' : '12V']])),
  resistor('R1', 'M1', 'GND')], [], 0);

// What the current passes on its way.
check('a 0 ohm link limits nothing', [resistor('R1', '5V', 'N1', '0R'), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('a 0 ohm link does not hide a GPIO', [ic([['2', 'PA1', 'D']]), resistor('R1', 'D', 'N1', '0'), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('a 0 ohm link leads to the IC behind it', [ic([['2', 'OUT0', 'D']]), resistor('R1', 'D', 'N1', '0Ω'), led('LED1', '5V', 'N1'), led('LED2', '5V', 'N1')], [], 1);
check('a 0 ohm link leads to the resistor behind it', [resistor('R1', '5V', 'D', '0R'), resistor('R2', 'D', 'N1'), resistor('R3', 'N1', 'N2', '0R'), led('LED1', 'N2', 'GND')], [], 0);
check('a 0 ohm link that is not fitted leads nowhere', [
  comp('j', 'R1', { Value: '0R', DNP: 'yes' }, [['1', '1', '5V'], ['2', '2', 'N1']]), resistor('R2', '5V', 'N1'), led('LED1', 'N1', 'GND')], [], 0);
check('a ferrite bead limits nothing', [two('FB1', '5V', 'N1'), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('an inductor leads to the driver behind it', [ic([['2', 'SW', 'SW']]), two('L1', 'SW', 'N1'), two('C1', '12V', 'N1'), led('LED1', '12V', 'N1')], [], 1);
check('a button between the resistor and the LED', [
  resistor('R1', '5V', 'N0'), comp('s', 'SW1', {}, [['1', 'A', 'N0'], ['2', 'B', ''], ['3', 'C', ''], ['4', 'D', 'N1']]), led('LED1', 'N1', 'GND')], [], 0);
check('a jumper between the resistor and the LED', [resistor('R1', '5V', 'N0'), two('J1', 'N0', 'N1'), led('LED1', 'N1', 'GND')], [], 0);
check('a diode between the resistor and the LED', [resistor('R1', '5V', 'N0'), two('D1', 'N0', 'N1'), led('LED1', 'N1', 'GND')], [], 0);
check('a jumper between the GPIO and the LED', [ic([['2', 'PA1', 'N0']]), two('J1', 'N0', 'N1'), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('a connector with other nets on it leads nowhere', [comp('j', 'J1', {}, [['1', '1', 'N1'], ['2', '2', 'N2'], ['3', '3', 'GND']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N2', '5V')], ['LED1'], 0);
check('a transistor to ground limits nothing', [transistor('Q1', 'B', 'N1', 'GND', 'BCE'), led('LED1', '5V', 'N1')], ['LED1'], 0);
check('an emitter resistor carries the LED current', [transistor('Q1', 'B', 'N1', 'E', 'BCE'), led('LED1', '5V', 'N1'), resistor('R1', 'E', 'GND')], [], 0);
check('a base resistor does not', [transistor('Q1', 'B', 'N1', 'GND', 'BCE'), led('LED1', '5V', 'N1'), resistor('R1', 'B', 'DRV')], ['LED1'], 0);
check('a resistor beside a high-side switch is bypassed by it', [transistor('Q1', 'G', 'N1', '5V'), led('LED1', 'N1', 'GND'), resistor('R1', '5V', 'N1')], ['LED1'], 0);
check('a transistor that shorts the LED leaves its resistor in the path', [transistor('Q1', 'G', 'N1', 'GND'), led('LED1', 'N1', 'GND'), resistor('R1', '5V', 'N1')], [], 0);
check('what else hangs on the rail does not matter', [transistor('Q1', 'G', '5V', 'GND'), led('LED1', '5V', 'N1'), resistor('R1', 'N1', '3V3')], ['LED1'], 0);
check('a driver with an external MOSFET and a sense resistor', [
  ic([['2', 'DRV', 'G'], ['3', 'CS', 'CS']]), led('LED1', '12V', 'N1'), two('L1', 'N1', 'SW'), transistor('Q1', 'G', 'SW', 'CS'), resistor('R1', 'CS', 'GND', '0.2')], [], 0);
check('a resistor from an IC pin\'s node to another signal may be a branch', [ic([['2', 'QA', 'N1']]), led('LED1', 'N1', 'GND'), resistor('R1', 'N1', 'B')], [], 1);
check('a feedback divider on a regulator\'s output limits nothing', [
  ic([['2', 'SW', 'SW'], ['3', 'FB', 'FB']]), two('L1', 'SW', 'OUTX'), led('LED1', 'OUTX', 'GND'), resistor('R1', 'OUTX', 'FB'), resistor('R2', 'FB', 'GND')], [], 1);
check('a switch chip whose description names its on-resistance is not a resistor',
  [ic([['2', 'OUT', 'N1']], { Description: '导通电阻(Ron):52mΩ' }), led('LED1', 'N1', 'GND')], [], 1);
check('a chip whose description names its ESD protection drives LEDs as well',
  [ic([['2', 'COL0', 'N1']], { Description: '集成ESD保护的键盘扫描IC' }), led('LED1', '5V', 'N1')], [], 1);
check('a connector that carries power and ground limits nothing',
  [comp('j', 'J1', {}, [['1', 'VCC', '5V'], ['2', 'GND', 'GND'], ['3', 'DATA', 'N1']]), led('LED1', 'N1', 'GND')], ['LED1'], 0);
check('a resistor to a negative rail is in series with an LED on a positive one', [led('LED1', '+12V', 'N1'), resistor('R1', 'N1', '-12V')], [], 0);

// Nets with a power name.
check('PWR_LED behind a resistor is not a rail', [resistor('R1', '3V3', 'PWR_LED'), led('LED1', 'PWR_LED', 'GND')], [], 0);
check('VCC_LED fed by a connector is a rail', [comp('j', 'J1', {}, [['1', '1', 'VCC_LED'], ['2', '2', 'GND'], ['3', '3', 'N9']]), led('LED1', 'VCC_LED', 'GND'), resistor('R1', 'VCC_LED', 'N8')], ['LED1'], 0);
check('a regulator output is a rail', [ic([['2', 'VOUT', 'VCC_LED']]), led('LED1', 'VCC_LED', 'GND'), resistor('R1', 'VCC_LED', 'N8')], ['LED1'], 0);
check('a driver\'s LED pin on a net named VLED is a question', [ic([['2', 'LED', 'VLED']]), led('LED1', 'VLED', 'GND')], [], 1);
check('a GPIO on a net named PWR_LED is still a GPIO', [ic([['2', 'PA1', 'PWR_LED']]), led('LED1', 'PWR_LED', 'GND')], ['LED1'], 0);

// LEDs with more than two nets.
const leds3 = ['r', 'g', 'b'].map((n, i) => resistor(`R${i}`, n, `P${i}`));
check('an RGB LED with a resistor in every channel', [rgb('LED1', '5V', 'r', 'g', 'b'), ...leds3], [], 0);
check('an RGB LED with one resistor at the common pin', [rgb('LED1', 'com', 'r', 'g', 'b'), resistor('R1', 'com', '5V')], [], 0);
check('an RGB LED on a driver', [rgb('LED1', '5V', 'r', 'g', 'b'), ic([['2', 'OUTR', 'r'], ['3', 'OUTG', 'g'], ['4', 'OUTB', 'b']])], [], 1);
check('an RGB LED with one channel on a driver and no resistor', [rgb('LED1', '5V', 'r', 'g', 'b'), ...leds3.slice(1), ic([['2', 'OUTR', 'r']])], [], 1);
check('an RGB LED with one channel on a driver and one on nothing',
  [rgb('LED1', '5V', 'r', 'g', 'b'), leds3[0], ic([['2', 'OUTG', 'g']]), transistor('Q1', 'G', 'b', 'GND')], ['LED1'], 0);
test('R013: a channel that a transistor pulls straight to ground is P1 and named, whether or not the common pin is switched too', () => {
  for (const common of ['5V', 'com']) {
    const parts = [rgb('LED1', common, 'r', 'g', 'b'), ...leds3.slice(0, 2), transistor('Q1', 'G', 'b', 'GND'), transistor('Q2', 'G', 'com', '5V')];
    const found = findingsOf(lintOf(Object.fromEntries(parts.map(c => [c.props['Unique ID'], c]))), 'R013');
    assert.deepEqual(found.map(f => f.location.nets), [common === 'com' ? ['com', 'b'] : ['b']]);
  }
});
check('an RGB LED whose common pin is switched and whose channels have resistors',
  [rgb('LED1', 'com', 'r', 'g', 'b'), transistor('Q1', 'G', 'com', '5V'), ...leds3], [], 0);
check('an RGB LED whose common pin is switched needs a resistor in every channel',
  [rgb('LED1', 'com', 'r', 'g', 'b'), transistor('Q1', 'G', 'com', '5V'), ...leds3.slice(1)], ['LED1'], 0);
check('a resistor between two channels limits neither', [rgb('LED1', '5V', 'r', 'g', 'b'), resistor('R9', 'r', 'g'), leds3[2]], ['LED1'], 0);
check('an RGB LED with a supply pin but no ground has no chip inside', [comp('l', 'LED1', {}, [['1', 'VCC', '5V'], ['2', 'R', 'r'], ['3', 'G', 'g'], ['4', 'B', 'b']])], ['LED1'], 0);
test('R013: the question names the IC whose pin has no resistor, not the one that senses it', () => {
  const lint = lintOf({
    l: rgb('LED1', '5V', 'r', 'g', 'b'), s: comp('s', 'U3', {}, [['1', 'CS', 'r'], ['2', 'GND', 'GND'], ['3', 'VDD', '5V']]), rs: resistor('R1', 'r', 'GND'),
    u: ic([['2', 'OUTG', 'g'], ['3', 'OUTB', 'b']]),
  });
  assert.deepEqual(asked(lint).map(q => q.related), [['U2', 'LED1']]);
});
test('R013: an RGB LED with a channel left without a resistor is P1 and names that channel', () => {
  const lint = lintOf(Object.fromEntries([rgb('LED1', '5V', 'r', 'g', 'b'), ...leds3.slice(0, 2)].map(c => [c.props['Unique ID'], c])));
  assert.deepEqual(findingsOf(lint, 'R013').map(f => f.location.nets), [['b']]);
});
check('a power LED whose thermal pad is on ground', [
  comp('l', 'LED1', {}, [['1', '+', '5V'], ['2', '-', 'N1'], ['3', '3', 'GND']]), resistor('R1', 'N1', 'GND')], [], 0);
check('an LED with its own driver chip (WS2812) needs no resistor', ['LED1', 'LED2'].map((d, i) =>
  comp(d, d, {}, [['1', 'VDD', '5V'], ['2', 'DOUT', `D${i + 1}`], ['3', 'VSS', 'GND'], ['4', 'DIN', `D${i}`]])), [], 0);
check('pins named VCC and GND alone make no driver chip', [comp('l', 'LED1', {}, [['1', 'VCC', '5V'], ['2', 'GND', 'GND']])], ['LED1'], 0);

test('R013: an IC drawn as several symbols is one question and one chip', () => {
  const part = (uid, pins) => comp(uid, 'U1', { 'Group ID': 'g', 'Manufacturer Part': 'AW9523' }, pins);
  const lint = lintOf({
    a: part('a', [['1', 'P0_0', 'N1'], ['2', 'P0_1', 'N2']]), b: part('b', [['3', 'P1_0', 'N3']]),
    c: part('c', [['4', 'VCC', '5V'], ['5', 'GND', 'GND'], ['6', 'SCL', 'SCL'], ['7', 'SDA', 'SDA']]),
    ...Object.fromEntries([1, 2, 3].map(i => [`l${i}`, led(`LED${i}`, '5V', `N${i}`)])),
  });
  assert.deepEqual(reported(lint), []);
  assert.deepEqual(asked(lint).map(q => q.related), [['U1', 'LED1', 'LED2', 'LED3']]);
});

test('R013: quick mode, which leaves the rule out, does not ask either', () => {
  const lint = lintOf({ u: ic([['2', 'OUT0', 'N1']]), l: led('LED1', '5V', 'N1') }, { mode: 'quick' });
  assert.deepEqual(asked(lint), []);
});

// Part names and descriptions as the LCSC library has them.
test('R013: a chip described as an LED driver is an IC, not an LED', () => {
  for (const Description of ['LED驱动', '类型:LED恒流驱动', 'LED 矩阵驱动芯片', 'LED Backlight Driver', 'LED控制器', '开关降压型LED恒流驱动器',
    '采用SOT26封装的线性LED恒流调节器', '具有可编程照明序列的四通道发光二极管（LED）驱动器', 'LED驱动,支持通过PWM信号对LED的亮度进行调节', '发光二极管驱动芯片']) {
    for (const ground of ['GND', 'N8']) { // with and without the supply pins that tell a chip by themselves
      const lint = lintOf({ u: comp('u', 'U2', { Description }, [['1', 'EN', 'EN'], ['2', 'OUT', 'N1'], ['3', 'REXT', 'R'], ['4', ground, 'GND'], ['5', 'VDD', '5V']]), l: led('LED1', '5V', 'N1') });
      assert.deepEqual(reported(lint), [], Description);
      assert.equal(asked(lint).length, 1, Description);
    }
  }
});

test('R013: an LED described with its drive current is still an LED', () => {
  for (const Description of ['LED,红色', 'LED 驱动电流:20mA', 'LED;驱动方式:恒流', '贴片式单色芯片LED', '高速红外发光二极管，940 nm，表面发射技术']) {
    const lint = lintOf({ d: comp('d', 'U5', { Description }, ledPins('5V', 'GND')) });
    assert.deepEqual(reported(lint), ['U5'], Description);
  }
});

test('R056: the current is estimated from the series resistor, not from one beside the LED or on its rail', () => {
  const others = { up: resistor('R2', 'N1', '3V3', '1M'), rail: resistor('R1', '5V', 'Y', '1M') };
  const currents = value => findingsOf(lintOf({ ...others, l: two('LED1', '5V', 'N1'), r: resistor('R3', 'N1', 'GND', value) }), 'R056').map(f => f.params.resistor);
  assert.deepEqual(currents('330'), []);
  assert.deepEqual(currents('10'), ['R3']);
});

test('R056: a sense resistor on an LED driver pin says nothing about the LED current', () => {
  const lint = lintOf({
    u: ic([['2', 'CSN', 'N1'], ['3', 'SW', 'SW'], ['4', 'VIN', '12V']]), r: resistor('R1', '12V', 'N1', '0.1'),
    l: led('LED1', 'N1', 'K'), i: two('L1', 'K', 'SW'),
  });
  assert.deepEqual([findingsOf(lint, 'R056'), reported(lint), asked(lint)], [[], [], []]);
});
