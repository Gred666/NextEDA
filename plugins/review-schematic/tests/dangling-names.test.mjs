// NextEDA: names that lead nowhere (R064 labels and ports, R065 power symbols), judged from the drawing. The cases
// follow the rules in the README of easyeda/eext-signal-absence-detection; no code of it is used.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildModel } from '../scripts/parse-netlist.mjs';
import { lintModel } from '../scripts/lint.mjs';
import { captureScreenshots } from '../scripts/capture-screenshots.mjs';
import { mergeFindings } from '../scripts/merge-findings.mjs';
import { writeJson, readJson } from '../scripts/lib/util.mjs';
import { comp, drawn, findingsOf, lintOf, netlist } from './helpers.mjs';

/** Parts whose pins 1, 2, ... are on the given nets. */
const parts = nets => Object.fromEntries(Object.entries(nets).map(([designator, pins]) =>
  [designator, comp(designator, designator, {}, pins.map((net, i) => [String(i + 1), String(i + 1), net]))]));
const lint = (pages, nets, options = {}) => lintOf(parts(nets), { wiring: drawn(pages), ...options });
/**
 * "R064 P2 EN R1.1 @P1" per dangling name, and "R066 A (R1.1) / B (R2.1)" for a name that ends at a false join
 * (false-joins.test.mjs); fails when the rules were skipped, which would look like a clean pass.
 */
const dangling = (pages, nets, options) => {
  const out = lint(pages, nets, options);
  assert.deepEqual(out.coverage.skippedRules.filter(r => /R06[456]/.test(r.ruleId)), []);
  return [
    ...['R064', 'R065'].flatMap(id => findingsOf(out, id))
      .map(f => `${f.ruleId} ${f.severity} ${f.location.nets} ${f.evidence[0].pins.join('+') || '-'} @${f.location.pages}`),
    ...findingsOf(out, 'R066').map(f => `R066 ${f.params.sides}`),
  ];
};
/** Why the rules did not run. */
const skipped = (wiring, nets) => {
  const out = lintOf(parts(nets), { wiring });
  assert.deepEqual(['R064', 'R065', 'R066'].flatMap(id => findingsOf(out, id)), []);
  const reasons = out.coverage.skippedRules.filter(r => /R06[456]/.test(r.ruleId));
  assert.deepEqual(reasons.map(r => r.ruleId), ['R064', 'R065', 'R066']);
  assert.equal(new Set(reasons.map(r => r.reason)).size, 1);
  return reasons[0].reason;
};

test('a label with nothing at the other end is reported once, as a missing connection', () => {
  const pages = { P1: [['pin', 'U1.1', 0, 0], ['wire', 'OSC_IN', 0, 0, 50, 0]] };
  const out = lint(pages, { U1: ['OSC_IN'] });
  assert.deepEqual(dangling(pages, { U1: ['OSC_IN'] }), ['R064 P2 OSC_IN U1.1 @P1']);
  // The same net seen as a single-pin net is one problem, not two.
  assert.deepEqual(findingsOf(out, 'R001'), []);
  assert.equal(out.coverage.suppressedFindings, 1);
});

test('the official dangling-net check and these rules report one net once', () => {
  const drc = [{ rule: 'SHOWDANDLING', primitives: [{ name: 'OSC_IN', primitiveId: 'w' }] }];
  const model = buildModel(netlist(parts({ U1: ['OSC_IN'] })), { drc, drcProvided: true });
  const wiring = drawn({ P1: [['pin', 'U1.1', 0, 0], ['wire', 'OSC_IN', 0, 0, 50, 0]] });
  const onNet = options => lintModel(model, { mode: 'standard', ...options }).findings.filter(f => f.location.nets.includes('OSC_IN')).map(f => f.ruleId);
  assert.deepEqual(onNet({ wiring }), ['R064']);
  assert.deepEqual(onNet({}), ['R005']);
});

test('a label on a wire that already joins two pins is only a remark', () => {
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'LED_A', 0, 0, 50, 0], ['pin', 'R2.1', 50, 0]] }, { R1: ['LED_A'], R2: ['LED_A'] }),
    ['R064 P3 LED_A R1.1+R2.1 @P1'],
  );
});

test('a name works when a second piece carries it, on the page, on another page or through a port', () => {
  const nets = { R1: ['SDA'], R2: ['SDA'] };
  const left = [['pin', 'R1.1', 0, 0], ['wire', 'SDA', 0, 0, 50, 0]];
  const right = [['pin', 'R2.1', 200, 0], ['wire', 'SDA', 200, 0, 150, 0]];
  assert.deepEqual(dangling({ P1: [...left, ...right] }, nets), []);
  assert.deepEqual(dangling({ P1: left, P2: right }, nets), []);
  assert.deepEqual(dangling({ P1: left, P2: [['pin', 'R2.1', 200, 0], ['wire', '', 200, 0, 200, 0], ['port', 'SDA', 200, 0]] }, nets), []);
  assert.deepEqual(dangling({ P1: left, P2: [['pin', 'R2.1', 200, 0], ['wire', '', 200, 0, 200, 0], ['flag', 'SDA', 200, 0]] }, nets), []);
});

test('a port has another end to reach, however many pins its own wire joins', () => {
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'TX', 0, 0, 50, 0], ['pin', 'R2.1', 50, 0], ['port', 'TX', 50, 0]] }, { R1: ['TX'], R2: ['TX'] }),
    ['R064 P2 TX R1.1+R2.1 @P1'],
  );
});

test('a misspelt power name is reported with the pins it leaves without power', () => {
  const pages = {
    P1: [
      ['flag', '+3V3', 0, 0], ['wire', '', 0, 0, 0, 50], ['pin', 'U1.1', 0, 50],
      // Drawn right on the pin: the editor puts a wire of no length there.
      ['flag', '+3V3', 100, 0], ['wire', '', 100, 0, 100, 0], ['pin', 'C1.1', 100, 0],
      ['flag', 'MCU_3V3123', 200, 0], ['wire', '', 200, 0, 225, 0, 225, 0, 250, 0, 225, 0, 225, 50], ['pin', 'U2.1', 250, 0], ['pin', 'C2.1', 225, 50],
    ],
  };
  assert.deepEqual(dangling(pages, { U1: ['+3V3'], C1: ['+3V3'], U2: ['MCU_3V3123'], C2: ['MCU_3V3123'] }), ['R065 P2 MCU_3V3123 U2.1+C2.1 @P1']);
});

test('an empty schematic and a power symbol without a name have nothing to report', () => {
  assert.deepEqual(dangling({ P1: [] }, {}), []);
  assert.deepEqual(dangling({ P1: [['pin', 'R1.1', 0, 0], ['flag', '', 0, 0]] }, { R1: [''] }), []);
});

test('a name on nothing at all is reported without pins', () => {
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0]], P2: [['wire', 'ONLY', 0, 0, 50, 0], ['flag', 'VX', 100, 100]] }, { R1: [''] }),
    ['R064 P2 ONLY - @P2', 'R065 P2 VX - @P2'],
  );
});

test('one wire is one piece, whatever is on its corners', () => {
  const nets = { R1: ['EN'], R2: ['EN'] };
  // A wire has a corner at each connection: a branch, then a pin that the wire runs across.
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'EN', 0, 0, 50, 0, 50, 0, 100, 0, 50, 0, 50, 80], ['pin', 'R2.1', 50, 80]] }, nets),
    ['R064 P3 EN R1.1+R2.1 @P1'],
  );
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'EN', 0, 0, 60, 0, 60, 0, 100, 0], ['pin', 'R2.1', 60, 0]] }, nets),
    ['R064 P3 EN R1.1+R2.1 @P1'],
  );
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'EN', 0, 0, 60, 0, 60, 0, 100, 0], ['port', 'EN', 60, 0], ['pin', 'R2.1', 100, 0]] }, nets),
    ['R064 P2 EN R1.1+R2.1 @P1'],
  );
});

// What programs draw through sch_SourcePrimitiveWire.add; nets as the netlist of 4.1.128 had them.
test('wires that only meet or cross are two pieces, so a name on both joins them and one on each does not', () => {
  const meet = (left, right) => ({ P1: [['pin', 'R1.1', 0, 0], ['wire', left, 0, 0, 50, 0], ['wire', right, 50, 0, 100, 0], ['pin', 'R2.1', 100, 0]] });
  assert.deepEqual(dangling(meet('EN', 'EN'), { R1: ['EN'], R2: ['EN'] }), []);
  assert.deepEqual(dangling(meet('', ''), { R1: ['$1N1'], R2: ['$1N2'] }), ['R066 $1N1 (R1.1) / $1N2 (R2.1)']);
  assert.deepEqual(dangling(meet('A', 'B'), { R1: ['A'], R2: ['B'] }), ['R066 A (R1.1) / B (R2.1)']);
  const cross = net => ({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'A', 0, 0, 100, 0], ['wire', net, 50, -50, 50, 50], ['pin', 'R2.1', 50, 50]] });
  assert.deepEqual(dangling(cross('A'), { R1: ['A'], R2: ['A'] }), []);
  assert.deepEqual(dangling(cross('B'), { R1: ['A'], R2: ['B'] }), ['R064 P2 A R1.1 @P1', 'R064 P2 B R2.1 @P1']);
});

test('where several wires meet, a pin or a symbol is on the first one only', () => {
  const wires = [['pin', 'R1.1', 0, 0], ['wire', '', 0, 0, 50, 0], ['wire', '', 50, 0, 100, 0], ['pin', 'R2.1', 100, 0]];
  assert.deepEqual(dangling({ P1: [...wires, ['pin', 'R3.1', 50, 0]] }, { R1: ['$1N1'], R2: ['$1N2'], R3: ['$1N1'] }), ['R066 $1N1 (R1.1, R3.1) / $1N2 (R2.1)']);
  assert.deepEqual(dangling({ P1: [...wires, ['flag', 'VX', 50, 0]] }, { R1: ['VX'], R2: ['$1N2'] }), ['R066 VX (R1.1) / $1N2 (R2.1)']);
});

test('a pin or a symbol on the middle of a segment, or a symbol right on a pin, is not connected', () => {
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'EN', 0, 0, 100, 0], ['pin', 'R2.1', 60, 0]] }, { R1: ['EN'], R2: [''] }),
    ['R066 EN (R1.1) / R2.1'],
  );
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', '', 0, 0, 100, 0], ['flag', 'VX', 60, 0], ['pin', 'R2.1', 100, 0]] }, { R1: ['$1N1'], R2: ['$1N1'] }),
    ['R066 $1N1 (R1.1, R2.1) / VX'],
  );
  assert.deepEqual(dangling({ P1: [['pin', 'R1.1', 0, 0], ['flag', 'VX', 0, 0]] }, { R1: [''] }), ['R066 VX / R1.1']);
});

test('the same place on two pages is two places', () => {
  assert.deepEqual(
    dangling({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'A', 0, 0, 50, 0]], P2: [['pin', 'R2.1', 0, 0], ['wire', 'B', 0, 0, 50, 0]] }, { R1: ['A'], R2: ['B'] }),
    ['R064 P2 A R1.1 @P1', 'R064 P2 B R2.1 @P2'],
  );
});

test('a short symbol joins what is on its two ends', () => {
  const joined = [['pin', 'R1.1', 0, 0], ['wire', 'PA9', 0, 0, 50, 0], ['link', 50, 0, 70, 0], ['wire', 'RXD', 70, 0, 120, 0], ['pin', 'R2.1', 120, 0]];
  // RXD goes on elsewhere, PA9 does not.
  assert.deepEqual(
    dangling({ P1: [...joined, ['wire', 'RXD', 300, 0, 350, 0], ['pin', 'R3.1', 350, 0]] }, { R1: ['RXD'], R2: ['RXD'], R3: ['RXD'] }),
    ['R064 P3 PA9 R1.1+R2.1 @P1'],
  );
  // Two symbols in a row join three wires; a symbol with one end in the air joins nothing.
  const row = [['pin', 'R1.1', 0, 0], ['wire', '', 0, 0, 50, 0], ['link', 50, 0, 70, 0], ['wire', 'EN', 70, 0, 90, 0], ['link', 110, 0, 90, 0], ['wire', '', 110, 0, 150, 0], ['pin', 'R2.1', 150, 0]];
  assert.deepEqual(dangling({ P1: row }, { R1: ['EN'], R2: ['EN'] }), ['R064 P3 EN R1.1+R2.1 @P1']);
  // A second symbol across the same two wires changes nothing.
  assert.deepEqual(dangling({ P1: [...row, ['link', 70, 0, 50, 0]] }, { R1: ['EN'], R2: ['EN'] }), ['R064 P3 EN R1.1+R2.1 @P1']);
  const loose = [['link', 0, 20, 0, 0], ['wire', 'B', 300, 0, 350, 0], ['pin', 'R3.1', 300, 0], ['link', 300, 20, 300, 0]];
  assert.deepEqual(dangling({ P1: [...row, ...loose] }, { R1: ['EN'], R2: ['EN'], R3: ['B'] }), ['R064 P2 B R3.1 @P1', 'R064 P3 EN R1.1+R2.1 @P1']);
});

test('quick mode runs the rules too', () => {
  assert.deepEqual(dangling({ P1: [['pin', 'U1.1', 0, 0], ['wire', 'X', 0, 0, 50, 0]] }, { U1: ['X'] }, { mode: 'quick' }), ['R064 P2 X U1.1 @P1']);
});

test('symbols that connect nothing do not matter, parts the netlist leaves out neither', () => {
  assert.deepEqual(
    dangling({
      P1: [
        ['symbol', 'nonElectrical_symbol'], ['symbol', 'diffPairsFlag'],
        ['pin', 'R1.1', 0, 0], ['wire', 'A', 0, 0, 50, 0], ['wire', 'A', 90, 0, 120, 0], ['pin', 'H1.1', 120, 0],
      ],
    }, { R1: ['A'] }),
    [],
  );
});

test('a drawing that cannot answer is skipped with the reason, never judged in part', () => {
  const nets = { R1: ['A'], R2: ['A'] };
  const good = { P1: [['pin', 'R1.1', 0, 0], ['wire', 'A', 0, 0, 50, 0]], P2: [['pin', 'R2.1', 0, 0], ['wire', 'A', 0, 0, 50, 0]] };
  assert.deepEqual(dangling(good, nets), []);
  assert.equal(skipped(undefined, nets), 'wiring unavailable');
  assert.match(skipped({ ...drawn(good), schemaVersion: 2 }, nets), /format 2 is not supported/);
  assert.match(skipped(drawn({ ...good, P3: [['symbol', 'block_symbol'], ['symbol', 'offPageConnector']] }), nets), /not exported: block_symbol, offPageConnector/);
  // The second page is missing from the drawing.
  assert.match(skipped(drawn({ P1: good.P1 }), nets), /R2\.1 is on A in the netlist and not in the drawing/);
  // The drawing changed after the netlist was made.
  assert.match(skipped(drawn(good), { R1: ['A'], R2: ['B'] }), /R2\.1 is on B in the netlist and on A in the drawing/);
  assert.match(skipped(drawn(good), { R1: ['A'], R2: [''] }), /R2\.1 is on no net in the netlist/);
  assert.match(skipped(drawn({ P1: [['pin', 'R1.1', 0, 0], ['wire', '', 0, 0, 50, 0], ['pin', 'R2.1', 50, 0]] }), { R1: ['A'], R2: ['B'] }), /drawn on one wire are on A and B/);
  assert.match(skipped(drawn({ P1: [['pin', 'R1.1', 0, 0]] }), { R1: ['A'] }), /R1\.1 is on A in the netlist and on no wire in the drawing/);
  assert.match(skipped(drawn(good), { U7: ['A'] }), /none of the parts/);
});

test('the report names the page and draws the box around the name, also when two pages have one title', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-names-'));
  const page = n => ({ pageFileKey: `page-${n}`, pageName: 'Power', schematicName: 'Main', svgPath: `page-${n}.svg`, svgViewBox: '0 -200 300 200', components: {}, designatorIndex: {}, drcPrimitives: {} });
  try {
    const geometry = { pages: { 'page-1': page(1), 'page-2': page(2) } };
    geometry.pages['page-1'].components.R1 = { designator: 'R1', bbox: { minX: -8, minY: -4, maxX: 0, maxY: 4 } };
    for (const n of [1, 2]) fs.writeFileSync(path.join(dir, `page-${n}.svg`), `<svg viewBox="0 -200 300 200"><text>drawing ${n}</text></svg>`);
    const model = buildModel(netlist(parts({ R1: ['EN'] })), { geometry });
    writeJson(path.join(dir, 'model.json'), model);
    const wiring = drawn({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'EN', 0, 0, 50, 0]], P2: [['flag', 'VX', 100, 100]] });
    writeJson(path.join(dir, 'lint.json'), lintModel(model, { mode: 'standard', wiring }));
    fs.mkdirSync(path.join(dir, 'ai'));
    mergeFindings({ outDir: dir, aiDir: path.join(dir, 'ai'), lang: 'zh', mode: 'standard' });
    captureScreenshots({ outDir: dir });
    const found = readJson(path.join(dir, 'findings.final.json')).findings;
    const en = found.find(f => f.ruleId === 'R064');
    const vx = found.find(f => f.ruleId === 'R065');
    assert.equal(en.title, '网络名只出现在一处：EN');
    assert.equal(en.observation, 'Main / Power 上标了 EN，整张原理图里没有第二处用这个名字。这一处连着的引脚：R1.1。');
    assert.equal(vx.title, '电源符号只出现在一处：VX');
    assert.equal(vx.observation, 'Main / Power 上的电源符号 VX，整张原理图里没有第二处用这个名字。这一处连着的引脚：—。');
    const shot = f => fs.readFileSync(path.join(dir, f.screenshots[0].file), 'utf8');
    const boxes = f => [...shot(f).matchAll(/<rect x="(\S+)" y="(\S+)" width="(\S+)" height="(\S+)"/g)].map(m => m.slice(1, 5).map(Number));
    // R1's body, and the wire with room around it; y points down in the picture.
    assert.deepEqual(boxes(en), [[-8, -4, 8, 8], [-10, -10, 70, 20]]);
    assert.match(shot(en), /drawing 1/);
    assert.deepEqual(boxes(vx), [[90, -110, 20, 20]]);
    assert.match(shot(vx), /drawing 2/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
