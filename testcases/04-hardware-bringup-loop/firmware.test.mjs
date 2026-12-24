// The firmware's pin table against the case 1 schematic. No ESP-IDF needed.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

const read = rel => fs.readFileSync(new URL(rel, import.meta.url), 'utf8');
const { netlist, request } = JSON.parse(read('../01-mcu-sht40-board/schematic.json'));
const source = read('firmware/main/main.c');
const { library } = JSON.parse(read('../../plugins/eda-jlceda/tests/fixtures/case1-library.json'));
const mcu = library[request.parts.find(p => p.designator === 'U1').lcsc];

/** The GPIO number the firmware uses for a signal. */
const pin = name => Number(source.match(new RegExp(`#define PIN_${name} GPIO_NUM_(\\d+)`))?.[1]);

/** The net on the module pin named IOn. */
function netOfGpio(gpio) {
  const found = mcu.pins.find(p => p.pinName === `IO${gpio}`);
  assert.ok(found, `U1 has no pin IO${gpio}`);
  return Object.keys(netlist).find(net => netlist[net].includes(`U1.${found.pinNumber}`));
}

test('every signal the firmware reads is on the pin the schematic wires it to', () => {
  const wired = { SDA: 'I2C_SDA', SCL: 'I2C_SCL', IO2: 'IO2', IO8: 'IO8', BOOT: 'BOOT' };
  for (const [signal, net] of Object.entries(wired)) assert.equal(netOfGpio(pin(signal)), net, `PIN_${signal}`);
});

test('the board still has no LED a program could drive', () => {
  const gpioNets = new Set(mcu.pins.filter(p => /^IO\d+$/.test(p.pinName)).map(p => netOfGpio(p.pinName.slice(2))));
  assert.ok(!gpioNets.has('LED_A'), 'LED1 is now on a GPIO: add the blink the README says the board cannot do');
});
