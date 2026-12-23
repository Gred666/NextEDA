// The copper rebuilt from Gerber and drill text: areas against hand-worked values, and what is joined.
import test from 'node:test';
import assert from 'node:assert/strict';
import { parseGerber } from '../lib/gerber.mjs';
import { parseExcellon } from '../lib/excellon.mjs';
import { CopperUnsupported, checkCopper, drawCopper, padCopper } from '../lib/copper.mjs';

const gerber = (body, { apertures = '%ADD10C,1*%', unit = 'MM' } = {}) => `%FSLAX46Y46*%\n%MO${unit}*%\n${apertures}\nG75*\n${body}\nM02*\n`;
const at = (x, y, op) => `X${Math.round(x * 1e6)}Y${Math.round(y * 1e6)}D0${op}*`;
const line = (...points) => points.map(([x, y], i) => at(x, y, i ? 1 : 2)).join('');
const drill = (holes, file = 'Drill_PTH_Through.DRL') => parseExcellon(`M48\nMETRIC,TZ,0000.00000\nT01C0.30000\n%\nT01\n${holes.map(h => (h.length === 4 ? `X${h[0]}.0Y${h[1]}.0G85X${h[2]}.0Y${h[3]}.0` : `X${h[0]}.0Y${h[1]}.0`)).join('\n')}\nM30\n`, file);

/** A pack of a top and, when given, a bottom layer. */
function pack(top, bottom = null, drills = []) {
  const files = [['Gerber_TopLayer.GTL', top], ...(bottom ? [['Gerber_BottomLayer.GBL', bottom]] : [])];
  return { copperSources: files.map(([file, text]) => ({ file, text, role: parseGerber(text, file).role })), drills };
}
const area = text => {
  const { grid, layers } = drawCopper(pack(text));
  return layers[0].image.reduce((n, v) => n + v, 0) * grid.cell ** 2;
};
const pad = (name, net, x, y, layer = 'TOP') => ({ name, net, layer, xMm: x, yMm: y });
const check = (p, pads) => checkCopper(drawCopper(p), pads, { minGapMm: 0.1 });

test('every way of drawing copper covers the area it should', () => {
  const flash = at(5, 5, 3);
  const cases = [
    ['circle', gerber(`D10*${flash}`), Math.PI / 4],
    ['circle with a hole', gerber(`D10*${flash}`, { apertures: '%ADD10C,1X0.5*%' }), (Math.PI / 4) * 0.75],
    ['rectangle', gerber(`D10*${flash}`, { apertures: '%ADD10R,2X0.5*%' }), 1],
    ['obround', gerber(`D10*${flash}`, { apertures: '%ADD10O,3X1*%' }), 2 + Math.PI / 4],
    ['hexagon', gerber(`D10*${flash}`, { apertures: '%ADD10P,2X6X15*%' }), (3 * Math.sqrt(3)) / 2],
    ['stroke', gerber(`D10*${line([2, 5], [6, 5])}`), 4 + Math.PI / 4],
    ['inches', gerber(`D10*${at(0.2, 0.2, 3)}`, { apertures: '%ADD10R,0.1X0.05*%', unit: 'IN' }), 2.54 * 1.27],
    ['region', gerber(`G36*${line([1, 1], [4, 1], [4, 3], [1, 3], [1, 1])}G37*`), 6],
    // One contour inside the other: each is filled by itself, so nothing is cut out.
    ['two contours in one region', gerber(`G36*${line([1, 1], [5, 1], [5, 5], [1, 5], [1, 1])}${line([2, 2], [4, 2], [4, 4], [2, 4], [2, 2])}G37*`), 16],
    // A hole is cut in along a seam, the way JLCEDA writes poured copper.
    ['region with a hole', gerber(`G36*${line([0, 0], [6, 0], [6, 6], [0, 6], [0, 2], [2, 2], [2, 4], [4, 4], [4, 2], [0, 2], [0, 0])}G37*`), 32],
    ['disc drawn as one arc', gerber(`G36*${at(6, 5, 2)}G03X6000000Y5000000I-1000000J0D01*G37*`), Math.PI],
    ['clockwise quarter', gerber(`G36*${at(1, 1, 2)}G01${at(1, 3, 1)}G02X3000000Y1000000I0J-2000000D01*G01${at(1, 1, 1)}G37*`), Math.PI],
    // Signs of I and J do not count here; the one quarter around (1, 1) is meant.
    ['single quadrant arc', gerber(`G74*G36*${at(1, 1, 2)}G01${at(1, 3, 1)}G02X3000000Y1000000I0J2000000D01*G01${at(1, 1, 1)}G37*`), Math.PI],
    ['single quadrant arc, the other way', gerber(`G74*G36*${at(3, 3, 2)}G01${at(1, 3, 1)}G03X3000000Y1000000I2000000J0D01*G01${at(3, 3, 1)}G37*`), Math.PI],
    // Two centres fit these numbers; the one that makes a quarter turn is meant.
    ['single quadrant arc with a mirrored centre', gerber(`G74*G36*${at(1, 1, 2)}G02X3000000Y1000000I1000000J1000000D01*G01${at(1, 1, 1)}G37*`), Math.PI / 2 - 1],
    ['erased by clear polarity', gerber(`G36*${line([1, 1], [5, 1], [5, 5], [1, 5], [1, 1])}G37*%LPC*%D10*${at(3, 3, 3)}%LPD*%`), 16 - Math.PI / 4],
    ['drawn again after clear', gerber(`G36*${line([1, 1], [5, 1], [5, 5], [1, 5], [1, 1])}G37*%LPC*%D10*${at(3, 3, 3)}%LPD*%${at(3, 3, 3)}`), 16],
  ];
  for (const [name, text, expected] of cases) {
    const got = area(text);
    assert.ok(Math.abs(got - expected) < 0.02 + 0.02 * expected, `${name}: ${got.toFixed(3)} mm2, expected ${expected.toFixed(3)}`);
  }
});

test('aperture macros: primitives, variables, rotation and erasing inside the macro only', () => {
  const macro = (body, params = '') => gerber(`D10*${at(5, 5, 3)}`, { apertures: `%AMM1*${body}%\n%ADD10M1${params}*%` });
  const cases = [
    ['circle', macro('1,1,2,0,0*'), Math.PI],
    ['outline', macro('4,1,4,-1,-1,1,-1,1,1,-1,1,-1,-1,30*'), 4],
    ['turned outline', gerber(`D10*${at(5, 5, 3)}%LPC*%D11*${at(5, 5, 3)}`, { apertures: '%AMM1*4,1,4,-2,-0.5,2,-0.5,2,0.5,-2,0.5,-2,-0.5,90*%\n%ADD10M1*%\n%ADD11R,4X1*%' }), 3],
    ['polygon', macro('5,1,6,0,0,2,0*'), (3 * Math.sqrt(3)) / 2],
    ['vector line', macro('20,1,0.5,-1,0,1,0,45*'), 1],
    ['centre line', macro('21,1,2,0.5,0,0,90*'), 1],
    // KiCad's rounded rectangle: four corners' outline, circles and edges from parameters.
    ['parameters', macro('0 comment*$3=$1x2+$2*21,1,$3,$1,0,0,0*', ',0.5X1'), 1],
    ['ring', macro('1,1,2,0,0*1,0,1,0,0*'), Math.PI * 0.75],
  ];
  for (const [name, text, expected] of cases) {
    const got = area(text);
    assert.ok(Math.abs(got - expected) < 0.02 + 0.02 * expected, `${name}: ${got.toFixed(3)} mm2, expected ${expected.toFixed(3)}`);
  }
  // The ring's own hole leaves copper under it alone.
  const over = gerber(`D11*${at(5, 5, 3)}D10*${at(5, 5, 3)}`, { apertures: '%AMM1*1,1,2,0,0*1,0,1,0,0*%\n%ADD10M1*%\n%ADD11C,1.2*%' });
  assert.ok(Math.abs(area(over) - Math.PI) < 0.05);
});

test('syntax that would change the picture is refused, not ignored', () => {
  const flash = `D10*${at(5, 5, 3)}`;
  for (const [text, what] of [
    [gerber(`%SRX2Y1I5J0*%${flash}`), /SRX2Y1/],
    [gerber(flash, { apertures: '%AMM1*7,0,0,2,1,0.2,0*%\n%ADD10M1*%' }), /primitive 7/],
    [gerber(flash, { apertures: '%AMM1*1,1,$1#2,0,0*%\n%ADD10M1,1*%' }), /expression/],
    [gerber(`D10*${line([1, 1], [4, 1])}`, { apertures: '%ADD10R,1X1*%' }), /line drawn with a R aperture/],
    [gerber(`D12*${at(5, 5, 3)}`), /without an aperture/],
    [gerber(`%LR45*%${flash}`), /LR45/],
  ]) assert.throws(() => drawCopper(pack(text)), err => err instanceof CopperUnsupported && what.test(err.message), String(what));
  const noTool = parseExcellon('M48\nMETRIC,TZ,0000.00000\n%\nX5.0Y5.0\nM30\n', 'Drill_PTH_Through.DRL');
  assert.throws(() => drawCopper(pack(gerber(flash), null, [noTool])), err => err instanceof CopperUnsupported && /tool size/.test(err.message));
  // Commands that change nothing are fine.
  drawCopper(pack(gerber(`%SRX1Y1I0J0*%%LR0*%%LS1*%%LPD*%${flash}`)));
});

test('nets are what the copper and the plated holes join', () => {
  // A on the top left, B on the top right; a track from A dives to the bottom at x = 5 and returns at x = 9.
  const top = gerber(`D11*${at(2, 2, 3)}${at(12, 2, 3)}${at(5, 2, 3)}${at(9, 2, 3)}D10*${line([2, 2], [5, 2])}${line([9, 2], [12, 2])}`, { apertures: '%ADD10C,0.2*%\n%ADD11C,1*%' });
  const bottom = gerber(`D11*${at(5, 2, 3)}${at(9, 2, 3)}D10*${line([5, 2], [9, 2])}`, { apertures: '%ADD10C,0.2*%\n%ADD11C,1*%' });
  const pads = [pad('R1.1', 'A', 2, 2), pad('R2.1', 'A', 12, 2)];
  const good = check(pack(top, bottom, [drill([[5, 2], [9, 2]])]), pads);
  assert.deepEqual([good.shorts, good.opens, good.bare, good.padsChecked], [[], [], [], 2]);

  const twice = check(pack(top, bottom, [drill([[5, 2], [9, 2]]), drill([[5, 2], [9, 2]], 'Drill_PTH_Through_Via.DRL')]), pads);
  assert.deepEqual([good.platedHoles, twice.platedHoles], [2, 2]);
  const lost = check(pack(top, bottom, [drill([[5, 2]])]), pads);
  assert.deepEqual(lost.opens, [{ net: 'A', pieces: [['R1.1'], ['R2.1']] }], 'a missing drill hit leaves the net open');
  const unplated = check(pack(top, bottom, [drill([[5, 2], [9, 2]], 'Drill_NPTH_Through.DRL')]), pads);
  assert.equal(unplated.opens.length, 1, 'an unplated hole joins nothing');

  const wrong = check(pack(top, bottom, [drill([[5, 2], [9, 2]])]), [pads[0], pad('R2.1', 'B', 12, 2)]);
  assert.deepEqual(wrong.shorts, [{ nets: ['A', 'B'], pads: ['R1.1', 'R2.1'] }]);
  const touched = check(pack(top, bottom, [drill([[5, 2], [9, 2]])]), [pads[0], pad('U1.7', null, 12, 2)]);
  assert.deepEqual(touched.shorts[0].nets, ['A', 'U1.7 (unconnected)'], 'a pad that must stay unconnected is not');

  const bare = check(pack(top, bottom, [drill([[5, 2], [9, 2]])]), [...pads, pad('C1.1', 'A', 7, 8)]);
  assert.deepEqual([bare.bare, bare.opens], [['C1.1'], []]);
});

test('a hole through another layer joins it only where copper reaches the wall', () => {
  // The bottom plane has a 1 mm clearance hole around the via; without it the via shorts.
  const top = gerber(`D11*${at(5, 5, 3)}`, { apertures: '%ADD10C,1*%\n%ADD11C,0.6*%' });
  const plane = `G36*${line([0, 0], [10, 0], [10, 10], [0, 10], [0, 0])}G37*`;
  const pads = [pad('U1.1', 'A', 5, 5), pad('U1.2', 'GND', 1, 1, 'BOTTOM')];
  assert.equal(check(pack(top, gerber(`${plane}%LPC*%D10*${at(5, 5, 3)}`), [drill([[5, 5]])]), pads).shorts.length, 0);
  assert.equal(check(pack(top, gerber(plane), [drill([[5, 5]])]), pads).shorts.length, 1);
  // 0.1 mm around a 0.3 mm hole is a small gap, not contact.
  const tight = check(pack(gerber(`D10*${at(5, 5, 3)}`, { apertures: '%ADD10C,0.6*%' }), gerber(`${plane}%LPC*%D10*${at(5, 5, 3)}`, { apertures: '%ADD10C,0.5*%' }), [drill([[5, 5]])]), pads);
  assert.equal(tight.shorts.length, 0);
  // Copper that stops inside the drilled hole but touches its wall is joined as well.
  const near = gerber(`${plane}%LPC*%D10*${at(5, 5, 3)}%LPD*%G36*${line([5.1, 4.9], [6, 4.9], [6, 5.1], [5.1, 5.1], [5.1, 4.9])}G37*`);
  assert.equal(check(pack(top, near, [drill([[5, 5]])]), pads).shorts.length, 1);
  // A plated slot joins along its length; an unplated hole takes the copper in it away.
  const strip = gerber(`D10*${line([2, 5], [8, 5])}`, { apertures: '%ADD10C,0.25*%' });
  assert.equal(check(pack(strip, gerber(plane), [drill([[4, 5, 6, 5]])]), [pad('J1.1', 'A', 2, 5), pads[1]]).shorts.length, 1);
  const far = gerber(`G36*${line([5.8, 4], [9, 4], [9, 6], [5.8, 6], [5.8, 4])}G37*`);
  assert.equal(check(pack(strip, far, [drill([[4, 5, 6, 5]])]), [pad('J1.1', 'A', 2, 5), pad('U1.2', 'GND', 8, 5, 'BOTTOM')]).shorts.length, 1, 'the far end of a slot counts');
  const cut = check(pack(strip, null, [drill([[5, 5]], 'Drill_NPTH_Through.DRL')]), [pad('J1.1', 'A', 2, 5), pad('J1.2', 'A', 8, 5)]);
  assert.equal(cut.opens.length, 1, 'a track narrower than an unplated hole through it is cut');
});

test('the gap between nets is measured and floating copper listed', () => {
  const two = gap => gerber(`D10*${line([2, 2], [8, 2])}${line([2, 2.2 + gap], [8, 2.2 + gap])}${at(5, 8, 3)}`, { apertures: '%ADD10C,0.2*%' });
  const pads = gap => [pad('R1.1', 'A', 2, 2), pad('R2.1', 'B', 8, 2.2 + gap)];
  for (const gap of [0.06, 0.1, 0.15]) {
    const out = check(pack(two(gap)), pads(gap));
    assert.equal(out.shorts.length, 0);
    const found = out.gaps[0];
    assert.deepEqual(found.nets, ['A', 'B']);
    // Never below the real gap, and less than two cells above it.
    assert.ok(found.gapMm >= gap - 1e-3 && found.gapMm < gap + 0.041, `${found.gapMm} for ${gap}`);
  }
  // The closest place counts, not the first one met: corners 0.08 mm apart each way (0.11 mm), sides 0.10 mm.
  const corner = gerber(`D11*${at(2, 2, 3)}${at(2, 6, 3)}${at(3.08, 3.08, 3)}${at(3.1, 6, 3)}D10*${line([1.7, 2], [1.7, 6])}${line([3.4, 3.08], [3.4, 6])}`, { apertures: '%ADD10C,0.2*%\n%ADD11R,1X1*%' });
  const closest = check(pack(corner), [pad('R1.1', 'A', 2, 2), pad('R2.1', 'B', 3.1, 6)]).gaps[0];
  assert.ok(closest.gapMm < 0.121 && closest.yMm > 5, JSON.stringify(closest));
  const wide = check(pack(two(0.5)), pads(0.5));
  assert.deepEqual(wide.gaps, []);
  assert.deepEqual(wide.floating.map(f => [f.layer, f.areaMm2]), [['Gerber_TopLayer.GTL', 0.03]]);
});

test('the copper around a pad stops at vias, gaps and the radius', () => {
  const plane = (x0, x1) => `G36*${line([x0, 0], [x1, 0], [x1, 10], [x0, 10], [x0, 0])}G37*`;
  const drawn = drawCopper(pack(gerber(`${plane(0, 10)}${plane(11, 20)}`), gerber(plane(0, 20)), [drill([[5, 5], [15, 5]])]));
  const tab = pad('U2.4', 'OUT', 5, 5);
  assert.equal(padCopper(drawn, pad('U3.1', 'IN', 15, 5, 'BOTTOM'), 100).layer, 'Gerber_BottomLayer.GBL');
  const wide = padCopper(drawn, tab, 100);
  assert.ok(Math.abs(wide.joinedMm2 - 100) < 1 && Math.abs(wide.otherLayers[0].copperMm2 - 200) < 1, JSON.stringify(wide));
  const near = padCopper(drawn, tab, 3);
  assert.ok(Math.abs(near.otherLayers[0].copperMm2 - 9 * Math.PI) < 0.3, JSON.stringify(near));
  assert.ok(Math.abs(near.joinedMm2 - 9 * Math.PI) < 0.3 && Math.abs(near.joinedTotalMm2 - 100) < 1, JSON.stringify(near));
  assert.equal(padCopper(drawn, pad('U2.9', 'OUT', 10.5, 5), 3).joinedMm2, 0);
});

test('a board too large for the grid is refused', () => {
  const far = gerber(`D10*${at(1, 1, 3)}${at(400, 400, 3)}`);
  assert.throws(() => drawCopper(pack(far)), err => err instanceof CopperUnsupported && /too large/.test(err.message));
});
