import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { ccResistorProblems, drawnNetlist, loadExport } from './board.mjs';

const read = rel => JSON.parse(fs.readFileSync(new URL(rel, import.meta.url), 'utf8'));
const schematic = read('schematic.json');
const { library } = read('../../plugins/eda-jlceda/tests/fixtures/case1-library.json');
const { values } = read('fixtures/drawn-values.json');
const draw = (change = () => {}) => {
  const s = structuredClone(schematic);
  change(s);
  return drawnNetlist(s, library, values);
};

test('the drawn netlist carries every part and every net of the drawing', () => {
  const parts = Object.values(draw().components);
  assert.equal(parts.length, schematic.request.parts.length);
  const nets = new Set(parts.flatMap(c => Object.values(c.pinInfoMap).map(p => p.net)).filter(Boolean));
  assert.deepEqual([...nets].sort(), Object.keys(schematic.netlist).sort());
  assert.deepEqual(ccResistorProblems(draw()), []);
});

test('sources that disagree are refused', () => {
  assert.throws(() => draw(s => s.netlist.GND.push('R1.2')), /R1\.2 is on two nets|R1\.2 is on/);
  assert.throws(() => draw(s => s.netlist.GND.push('R99.1')), /no part has: R99\.1/);
  assert.throws(() => draw(s => s.netlist.VBUS.splice(s.netlist.VBUS.indexOf('U2.3'), 1)), /U2\.3 is on no net/);
  assert.throws(() => draw(s => s.request.noConnect.push('U2.3')), /U2\.3 is marked not connected/);
  assert.throws(() => draw(s => s.request.noConnect.push('U2.9')), /marks no pin has: U2\.9/);
  assert.throws(() => draw(s => s.request.parts.push({ designator: 'X1', lcsc: 'C0' })), /no library data for X1/);
});

test('REQ-01 wants one 5.1 kΩ resistor to ground on each CC pin', () => {
  const problems = change => ccResistorProblems(draw(change)).join('；');
  const move = (s, ref, from, to) => {
    s.netlist[from].splice(s.netlist[from].indexOf(ref), 1);
    s.netlist[to].push(ref);
  };
  assert.match(problems(s => move(s, 'R2.1', 'CC2', 'GND')), /CC2：到 GND 的电阻有 0 颗/);
  // One resistor on both pins: R048 stays quiet about this.
  assert.match(
    problems(s => {
      s.netlist.CC1.push(...s.netlist.CC2.splice(s.netlist.CC2.indexOf('J1.B5'), 1));
      move(s, 'R2.1', 'CC2', 'GND');
    }),
    /J1\.CC2：和另一个 CC 脚共用 R1/,
  );
  const value = draw();
  value.components.R2.props.Value = '56kΩ';
  assert.match(ccResistorProblems(value)[0], /CC2：R2 阻值是 56kΩ/);
  const none = draw();
  delete none.components.J1;
  assert.match(ccResistorProblems(none)[0], /没找到带 CC1 引脚的连接器/);
});

test('an export without a board gives a netlist and no manufacturing files', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-case1-'));
  try {
    fs.writeFileSync(path.join(dir, 'board.enet'), '{"components":{}}');
    assert.deepEqual(loadExport(dir), { netlist: { components: {} }, manufacturing: null });
    fs.mkdirSync(path.join(dir, 'mfg'));
    fs.writeFileSync(path.join(dir, 'mfg/bom.csv'), 'a');
    fs.writeFileSync(path.join(dir, 'mfg/snapshot.json'), '{"x":1}');
    const { manufacturing } = loadExport(dir);
    assert.deepEqual(Object.keys(manufacturing.files), ['bom.csv']);
    assert.deepEqual(manufacturing.snapshot, { x: 1 });
    assert.equal(loadExport(''), null);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
