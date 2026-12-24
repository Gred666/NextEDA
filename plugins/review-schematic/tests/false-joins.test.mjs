// NextEDA: R066, what is drawn touching and not connected (docs/PITFALLS/eda.md says what the editor connects).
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
/** The two sides of each false join; fails when the rule was skipped, which would look like a clean pass. */
const joins = (rows, nets, options = {}) => {
  const out = lintOf(parts(nets), { wiring: drawn({ P1: rows }), ...options });
  assert.deepEqual(out.coverage.skippedRules.filter(r => r.ruleId === 'R066'), []);
  return findingsOf(out, 'R066').map(f => f.params.sides);
};
const resistors = (...at) => at.map(([x, y], i) => ['pin', `R${i + 1}.1`, x, y]);

// Three exports of 4.1.128 through jlceda_export_schematic, after drawing with sch_SourcePrimitiveWire.add. Only the
// rows drawn for this are kept, and the parts' uids are replaced by their designators.
test('what the editor exported: every false join of three drawings, and none of the rows that are connected', () => {
  const samples = readJson(new URL('./fixtures/false-joins.json', import.meta.url));
  const sides = ({ wiring, nets }) => {
    const components = Object.fromEntries(Object.entries(nets).map(([designator, pins]) =>
      [designator, comp(designator, designator, {}, Object.entries(pins).map(([number, net]) => [number, number, net]))]));
    const out = lintOf(components, { wiring });
    assert.deepEqual(out.coverage.skippedRules.filter(r => r.ruleId === 'R066'), []);
    return findingsOf(out, 'R066').map(f => f.params.sides);
  };
  // Two wires whose ends meet; the same with one label on both is connected by name.
  assert.deepEqual(sides(samples['meeting-ends']), ['$1N82 (R61.2) / $1N83 (R62.1)']);
  // Also a pin on the middle of a wire. Crossing wires, a branch and a pin on a corner are in there too.
  assert.deepEqual(sides(samples['mid-segment-and-crossing']), [
    '$1N76 (R51.2, R65.1) / $1N77 (R52.1)',
    '$1N80 (R55.2) / $1N81 (R56.1)',
    '$1N82 (R57.2, R58.1) / R67.2',
    '$1N82 (R57.2, R58.1) / R67.1',
  ]);
  // Also power symbols: where two wires meet, right on a pin, on the middle of a wire; two labels that meet.
  assert.deepEqual(sides(samples['labels-and-symbols']), [
    'SEAM_F (R51.2) / $1N77 (R52.1)',
    'SEAM_G (R53.2) / $1N79 (R54.1)',
    'SEAM_K (R60.1, R68.1) / SEAM_L (R59.2)',
    'SEAM_H / R55.2',
    '$1N87 (R63.2, R64.1) / SEAM_M',
    'SEAM_K (R60.1, R68.1) / R68.2',
  ]);
});

test('three ways to look connected, each reported with its two sides', () => {
  const seam = [...resistors([0, 0], [100, 0]), ['wire', '', 0, 0, 50, 0], ['wire', '', 50, 0, 100, 0]];
  assert.deepEqual(joins(seam, { R1: ['$1N1'], R2: ['$1N2'] }), ['$1N1 (R1.1) / $1N2 (R2.1)']);
  const pinOnWire = [...resistors([0, 0], [100, 0], [60, 0]), ['wire', 'EN', 0, 0, 100, 0]];
  assert.deepEqual(joins(pinOnWire, { R1: ['EN'], R2: ['EN'], R3: [''] }), ['EN (R1.1, R2.1) / R3.1']);
  const symbolOnWire = [...resistors([0, 0], [100, 0]), ['wire', '', 0, 0, 100, 0], ['flag', 'GND', 60, 0]];
  assert.deepEqual(joins(symbolOnWire, { R1: ['$1N1'], R2: ['$1N1'] }), ['$1N1 (R1.1, R2.1) / GND']);
});

test('the end of a wire on the middle of another, upright and slanted', () => {
  const nets = { R1: ['$1N1'], R2: ['$1N2'] };
  assert.deepEqual(joins([...resistors([0, 0], [50, 80]), ['wire', '', 0, 0, 100, 0], ['wire', '', 50, 80, 50, 0]], nets), ['$1N1 (R1.1) / $1N2 (R2.1)']);
  assert.deepEqual(joins([...resistors([0, 0], [50, 80]), ['wire', '', 0, 0, 100, 50], ['wire', '', 50, 80, 50, 25]], nets), ['$1N1 (R1.1) / $1N2 (R2.1)']);
  // One unit beside it, before its start and past its end is not on it.
  for (const [x, y] of [[50, 1], [-1, 0], [101, 0]]) {
    assert.deepEqual(joins([...resistors([0, 0], [50, 80]), ['wire', '', 0, 0, 100, 0], ['wire', '', 50, 80, x, y]], nets), [], `${x}/${y}`);
    assert.deepEqual(joins([...resistors([0, 0], [80, 50]), ['wire', '', 0, 0, 0, 100], ['wire', '', 80, 50, y, x]], nets), [], `${y}/${x}`);
  }
  for (const [x, y] of [[50, 24], [50, 26]]) {
    assert.deepEqual(joins([...resistors([0, 0], [50, 80]), ['wire', '', 0, 0, 100, 50], ['wire', '', 50, 80, x, y]], nets), [], `${x}/${y}`);
  }
});

test('wires that cross are drawn that way on purpose', () => {
  assert.deepEqual(
    joins([...resistors([0, 0], [50, 50]), ['wire', 'A', 0, 0, 100, 0], ['wire', 'B', 50, -50, 50, 50]], { R1: ['A'], R2: ['B'] }),
    [],
  );
});

test('what is one net anyway is not a false join', () => {
  const met = net => [...resistors([0, 0], [100, 0]), ['wire', net, 0, 0, 50, 0], ['wire', net, 50, 0, 100, 0]];
  assert.deepEqual(joins(met('EN'), { R1: ['EN'], R2: ['EN'] }), []);
  // A short symbol joins the two wires that also touch.
  assert.deepEqual(joins([...met(''), ['link', 0, 0, 100, 0]], { R1: ['$1N1'], R2: ['$1N1'] }), []);
  // Three meet, two of them the same net: one place, one finding.
  assert.deepEqual(
    joins([...met('EN'), ['wire', '', 50, 0, 50, 40], ['pin', 'R3.1', 50, 40]], { R1: ['EN'], R2: ['EN'], R3: ['$1N3'] }),
    ['EN (R1.1) / EN (R2.1) / $1N3 (R3.1)'],
  );
});

test('wires that run along each other are one finding that covers the stretch', () => {
  const out = lintOf(parts({ R1: ['A'], R2: ['B'] }), {
    wiring: drawn({ P1: [...resistors([0, 0], [150, 0]), ['wire', 'A', 0, 0, 100, 0], ['wire', 'B', 40, 0, 150, 0]] }),
  });
  assert.deepEqual(findingsOf(out, 'R066').map(f => f.evidence[0].bbox), [{ minX: 30, minY: -10, maxX: 110, maxY: 10 }]);
});

test('a wire with nothing on it matters between two nets and nowhere else', () => {
  const nets = { R1: ['A'], R2: ['B'] };
  const ends = [...resistors([0, 0], [100, 0]), ['wire', 'A', 0, 0, 40, 0], ['wire', 'B', 60, 0, 100, 0]];
  assert.deepEqual(joins([...ends, ['wire', '', 40, 0, 60, 0]], nets), ['A (R1.1) / —', 'B (R2.1) / —']);
  // Dead ends: one wire, a chain of two, a star of three, all on the same net.
  assert.deepEqual(joins([...ends, ['wire', '', 40, 0, 40, 30]], nets), []);
  assert.deepEqual(joins([...ends, ['wire', '', 40, 0, 40, 30], ['wire', '', 40, 30, 50, 30]], nets), []);
  assert.deepEqual(joins([...ends, ['wire', '', 40, 0, 40, 30], ['wire', '', 40, 30, 50, 30], ['wire', '', 40, 30, 30, 30]], nets), []);
  // The dead end next to a real one does not hide it.
  assert.deepEqual(joins([...ends, ['wire', '', 40, 0, 60, 0], ['wire', '', 50, 0, 50, 30]], nets), ['A (R1.1) / —', 'B (R2.1) / —']);
});

test('a pin marked as not connected may lie on a wire', () => {
  const pages = { P1: [...resistors([0, 0], [60, 0]), ['wire', 'EN', 0, 0, 100, 0]] };
  const model = buildModel(netlist(parts({ R1: ['EN'], R2: [''] })), {});
  const sides = () => findingsOf(lintModel(model, { mode: 'standard', wiring: drawn(pages) }), 'R066').map(f => f.params.sides);
  assert.deepEqual(sides(), ['EN (R1.1) / R2.1']);
  model.components.find(c => c.designator === 'R2').pins[0].noConnect = true;
  assert.deepEqual(sides(), []);
  // Drawn to the wire from that pin, it is meant to connect after all.
  pages.P1 = [...resistors([0, 0], [60, 50]), ['wire', 'EN', 0, 0, 100, 0], ['wire', '', 60, 50, 60, 0]];
  assert.deepEqual(sides(), ['EN (R1.1) / R2.1']);
});

test('two open pins drawn on each other are not connected either', () => {
  assert.deepEqual(joins(resistors([0, 0], [0, 0], [50, 0]), { R1: [''], R2: [''], R3: [''] }), ['R1.1 / R2.1']);
});

test('the same place on two pages is two places', () => {
  const wiring = drawn({ P1: [['pin', 'R1.1', 0, 0], ['wire', 'A', 0, 0, 50, 0]], P2: [['pin', 'R2.1', 50, 0], ['wire', 'B', 50, 0, 90, 0]] });
  assert.deepEqual(findingsOf(lintOf(parts({ R1: ['A'], R2: ['B'] }), { wiring }), 'R066'), []);
});

test('a false join is reported once, not also as the open pin or the short net it leaves', () => {
  const rows = [...resistors([0, 0], [60, 0]), ['wire', 'EN', 0, 0, 100, 0]];
  const onlyJoin = out => out.findings.filter(f => ['R001', 'R002', 'R005', 'R064', 'R065', 'R066'].includes(f.ruleId)).map(f => f.ruleId);
  const drc = [{ rule: 'SHOWDANDLING', primitives: [{ name: 'EN', primitiveId: 'w' }] }];
  const model = buildModel(netlist(parts({ R1: ['EN'], R2: [''], R3: ['FAR'], R4: [''] })), { drc, drcProvided: true });
  const out = lintModel(model, { mode: 'standard', wiring: drawn({ P1: [...rows, ['pin', 'R3.1', 0, 200], ['wire', 'FAR', 0, 200, 50, 200], ['pin', 'R4.1', 0, 300]] }) });
  // R3 and R4 have problems of their own.
  assert.deepEqual(onlyJoin(out).sort(), ['R002', 'R064', 'R066']);
  assert.deepEqual(findingsOf(out, 'R002').map(f => f.location.designators), [['R4']]);
  assert.deepEqual(findingsOf(out, 'R064').map(f => f.location.nets), [['FAR']]);
  // On EN the open pin, the single-pin net, the official check and the name; on FAR the single-pin net.
  assert.equal(out.coverage.suppressedFindings, 5);
  for (const f of out.findings) assert.deepEqual(Object.keys(f).filter(k => k.startsWith('_')), []);
});

test('a power pin left open by a false join is still a blocking finding of its own', () => {
  const components = { ...parts({ R1: ['+3V3'] }), U1: comp('U1', 'U1', {}, [['1', 'VDD', '']]) };
  const wiring = drawn({ P1: [['pin', 'R1.1', 0, 0], ['wire', '+3V3', 0, 0, 100, 0], ['pin', 'U1.1', 60, 0]] });
  const out = lintOf(components, { wiring });
  assert.deepEqual(findingsOf(out, 'R066').map(f => f.params.sides), ['+3V3 (R1.1) / U1.1']);
  assert.deepEqual(findingsOf(out, 'R006').map(f => f.severity), ['P0']);
});

test('many pins on a side are counted, not listed', () => {
  const at = [0, 10, 20, 30, 40];
  const line = at.slice(1).flatMap((x, i) => [at[i], 0, x, 0]);
  const rows = [...resistors(...at.map(x => [x, 0])), ['wire', 'GND', ...line], ['pin', 'R6.1', 35, 0]];
  assert.deepEqual(joins(rows, { ...Object.fromEntries(at.map((_, i) => [`R${i + 1}`, ['GND']])), R6: [''] }), ['GND (R1.1, R2.1, R3.1, R4.1, … (5)) / R6.1']);
});

test('the report says which two things and boxes the place on its page', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sch-review-joins-'));
  const page = n => ({ pageFileKey: `page-${n}`, pageName: 'Power', schematicName: 'Main', svgPath: `page-${n}.svg`, svgViewBox: '0 -200 300 200', components: {}, designatorIndex: {}, drcPrimitives: {} });
  try {
    for (const n of [1, 2]) fs.writeFileSync(path.join(dir, `page-${n}.svg`), `<svg viewBox="0 -200 300 200"><text>drawing ${n}</text></svg>`);
    const geometry = { pages: { 'page-1': page(1), 'page-2': page(2) } };
    for (const [designator, x] of [['R1', 0], ['R2', 80]]) geometry.pages['page-2'].components[designator] = { designator, bbox: { minX: x, minY: 104, maxX: x + 20, maxY: 112 } };
    const model = buildModel(netlist(parts({ R1: ['EN'], R2: [''] })), { geometry });
    writeJson(path.join(dir, 'model.json'), model);
    const wiring = drawn({ P1: [], P2: [['pin', 'R1.1', 20, 100], ['wire', 'EN', 20, 100, 120, 100], ['pin', 'R2.1', 80, 100]] });
    writeJson(path.join(dir, 'lint.json'), lintModel(model, { mode: 'standard', wiring }));
    fs.mkdirSync(path.join(dir, 'ai'));
    mergeFindings({ outDir: dir, aiDir: path.join(dir, 'ai'), lang: 'zh', mode: 'standard' });
    captureScreenshots({ outDir: dir });
    const join = readJson(path.join(dir, 'findings.final.json')).findings.find(f => f.ruleId === 'R066');
    assert.equal(join.severity, 'P1');
    assert.equal(join.evidence[0].pageFileKey, 'page-2');
    assert.deepEqual(join.evidence.slice(1), [{ kind: 'pin', uid: 'R2', designator: 'R2', pin: '1', net: '' }]);
    assert.equal(join.title, '画着相接，实际没连上：EN (R1.1) / R2.1');
    assert.match(join.observation, /^Main \/ Power 上这几处画在一起，网表里却不在同一个网络：EN \(R1\.1\) \/ R2\.1/);
    const shot = fs.readFileSync(path.join(dir, join.screenshots[0].file), 'utf8');
    assert.match(shot, /drawing 2/);
    // Around (80, 100); y points down in the picture.
    assert.match(shot, /<rect x="70" y="-110" width="20" height="20"/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
