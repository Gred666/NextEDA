// The drawings, looked at point by point: a small reader of our own SVG says what colour a place has.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { drawCopper } from '../lib/copper.mjs';
import { inspectPack } from '../lib/crosscheck.mjs';
import { DrawUnsupported, drawBoard, FINISH_COLORS, MASK_COLORS } from '../lib/draw.mjs';

const CASE_1 = fileURLToPath(new URL('../../../testcases/01-mcu-sht40-board/fixtures/export/mfg', import.meta.url));

/** Only what drawBoard writes is understood; anything else throws. */
function parse(svg) {
  const root = { tag: 'root', attrs: {}, children: [], text: '' };
  const open = [root];
  const ids = new Map();
  let end = 0;
  for (const m of svg.trim().matchAll(/<(\/?)([a-zA-Z]+)((?:\s+[\w:-]+="[^"<>]*")*)(\/?)>/g)) {
    open.at(-1).text += svg.slice(end, m.index);
    end = m.index + m[0].length;
    if (m[1]) { assert.equal(open.pop().tag, m[2]); continue; }
    const node = { tag: m[2], attrs: Object.fromEntries([...m[3].matchAll(/([\w:-]+)="([^"]*)"/g)].map(a => [a[1], a[2]])), children: [], text: '' };
    if (node.attrs.id) { assert.ok(!ids.has(node.attrs.id)); ids.set(node.attrs.id, node); }
    open.at(-1).children.push(node);
    if (!m[4]) open.push(node);
  }
  assert.equal(open.length, 1);
  assert.equal(end, svg.trimEnd().length);
  return { svg: root.children[0], ids };
}

function lines(d) {
  const out = [];
  let [x, y] = [NaN, NaN];
  assert.equal(d.replace(/[Mlhz]|-?(?:\d+(?:\.\d+)?|\.\d+)| /g, ''), '');
  for (const [, op, rest] of d.matchAll(/([Mlhz])([^Mlhz]*)/g)) {
    const n = [...rest.matchAll(/-?(?:\d+(?:\.\d+)?|\.\d+)/g)].map(v => Number(v[0]));
    if (op === 'M') { [x, y] = n; out.push([[x, y]]); }
    else if (op === 'l') { [x, y] = [x + n[0], y + n[1]]; out.at(-1).push([x, y]); }
    else if (op === 'h') { assert.deepEqual(n, [0]); out.at(-1).push([x, y]); }
  }
  return out;
}

const filled = (loops, [x, y]) => loops.reduce((sum, loop) => loop.reduce((n, [ax, ay], i) => {
  const [bx, by] = loop[(i + 1) % loop.length];
  if (ay > y === by > y || x >= ((bx - ax) * (y - ay)) / (by - ay) + ax) return n;
  return n + (by > ay ? 1 : -1);
}, sum), 0) !== 0;
const stroked = (loops, [x, y], width) => loops.some(l => l.slice(1).some(([bx, by], i) => {
  const [ax, ay] = l[i];
  const [dx, dy] = [bx - ax, by - ay];
  const t = dx || dy ? Math.min(1, Math.max(0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy))) : 0;
  return Math.hypot(ax + t * dx - x, ay + t * dy - y) <= width / 2;
}));

/** The colour on top at a place of the drawing, or null. `only` looks at one class and shows it when hidden. */
function look(doc, at, only = null) {
  const visit = (node, from) => {
    const a = { ...from, ...node.attrs, mask: node.attrs.mask, 'clip-path': node.attrs['clip-path'] };
    if (node.attrs.display === 'none' && !only) return null;
    const refer = v => doc.ids.get(v.match(/^url\(#(\w+)\)$/)[1]);
    if (a.mask && inside(refer(a.mask), {}) !== '#fff') return null;
    if (a['clip-path'] && !refer(a['clip-path']).children.some(c => filled(c.loops ??= lines(c.attrs.d), at))) return null;
    if (node.tag === 'path') {
      const loops = (node.loops ??= lines(a.d));
      if (a.stroke && a.stroke !== 'none' && stroked(loops, at, Number(a['stroke-width'] ?? 0))) return a.stroke;
      return a.fill !== 'none' && filled(loops, at) ? a.fill : null;
    }
    if (node.tag === 'rect') {
      const [x, y, w, h] = ['x', 'y', 'width', 'height'].map(k => Number(node.attrs[k]));
      return a.fill !== 'none' && at[0] >= x && at[0] <= x + w && at[1] >= y && at[1] <= y + h ? a.fill : null;
    }
    return inside(node, a);
  };
  const inside = (node, a) => node.children.filter(c => !['defs', 'text'].includes(c.tag)).reduce((top, c) => visit(c, a) ?? top, null);
  const find = node => (node.attrs.class?.split(' ').includes(only) ? node : node.children.map(find).find(Boolean));
  if (!only) return inside(doc.svg, {});
  const group = find(doc.svg);
  return group ? visit(group, { 'stroke-linecap': 'round' }) : null;
}

const gerber = (body, { apertures = '%ADD10C,1*%', unit = 'MM' } = {}) => `%FSLAX46Y46*%\n%MO${unit}*%\n${apertures}\nG75*\n${body}\nM02*\n`;
const at = (x, y, op) => `X${Math.round(x * 1e6)}Y${Math.round(y * 1e6)}D0${op}*`;
const line = (...points) => points.map(([x, y], i) => at(x, y, i ? 1 : 2)).join('');
const box = (x0, y0, x1, y1) => line([x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]);
const region = body => `G36*${body}G37*`;
const flash = (x, y, d = 10) => `D${d}*${at(x, y, 3)}`;
const drill = (d, ...holes) => `M48\nMETRIC,TZ,000.000\nT01C${d.toFixed(3)}\n%\nT01\n${holes.map(([x, y]) => `X${Math.round(x * 1000)}Y${Math.round(y * 1000)}`).join('\n')}\nM30\n`;

/** Read a pack the way the tool does, from files. */
function read(files) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-draw-'));
  try {
    for (const [name, text] of Object.entries(files)) fs.writeFileSync(path.join(dir, name), text);
    return inspectPack({ gerberDir: dir });
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
}
const TOP = 'Gerber_TopLayer.GTL', BOTTOM = 'Gerber_BottomLayer.GBL', EDGE = 'Gerber_BoardOutlineLayer.GKO';
const TOP_MASK = 'Gerber_TopSolderMaskLayer.GTS', BOTTOM_MASK = 'Gerber_BottomSolderMaskLayer.GBS';
const VIAS = 'Drill_PTH_Through_Via.DRL', PLATED = 'Drill_PTH_Through.DRL', UNPLATED = 'Drill_NPTH_Through.DRL';
const thin = { apertures: '%ADD10C,0.1*%' };
const draw = (files, options) => drawBoard(read(files), options);
const see = (out, name) => { const doc = parse(out.files.get(name)); return (x, y, only) => look(doc, [x, y], only); };

/** Both ways of reading the copper must say the same at `count` places, those at an edge left out. */
function sameCopper(pack, out, count) {
  const { grid, layers } = drawCopper(pack);
  const doc = parse(out.files.get('pcb.svg'));
  const { originMm } = out.board;
  const names = { top_copper: 'layer-top-copper', bottom_copper: 'layer-bottom-copper' };
  let seed = 1;
  const random = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
  const seen = { copper: 0, none: 0 };
  for (const layer of layers.filter(l => names[l.role])) {
    for (let k = 0; k < count; k++) {
      const [i, j] = [2 + Math.floor(random() * (grid.nx - 4)), 2 + Math.floor(random() * (grid.ny - 4))];
      const around = [-2, -1, 0, 1, 2].flatMap(dy => [-2, -1, 0, 1, 2].map(dx => layer.image[(j + dy) * grid.nx + i + dx]));
      if (around.some(v => v !== around[0])) continue;
      const [x, y] = [grid.x0 + i * grid.cell, grid.y0 + j * grid.cell];
      const got = look(doc, [x - originMm.x, originMm.y - y], names[layer.role]) !== null;
      if (got !== Boolean(around[0]) && !got) assert.fail(`${layer.role} at ${x.toFixed(3)}, ${y.toFixed(3)}: copper in the files, none in the drawing`);
      if (got !== Boolean(around[0])) {
        // The copper check takes unplated holes out; the drawing puts them on top.
        const hole = pack.drills.filter(d => d.drillRole === 'npth').flatMap(d => d.holes).some(h => Math.hypot(h.xMm - x, h.yMm - y) <= h.diameterMm / 2 + 3 * grid.cell);
        assert.ok(hole, `${layer.role} at ${x.toFixed(3)}, ${y.toFixed(3)}: copper in the drawing, none in the files`);
      }
      seen[got ? 'copper' : 'none']++;
    }
  }
  return seen;
}

test('every way of drawing gives the copper the net check sees', () => {
  const pour = region(box(1, 1, 9, 9));
  const cases = {
    'round, square and oblong pads': gerber(`${flash(2, 2)}${flash(6, 2, 11)}${flash(4, 6, 12)}`, { apertures: '%ADD10C,1*%\n%ADD11R,2X0.5*%\n%ADD12O,3X1*%' }),
    'a line, a dot and a bent line': gerber(`D10*${line([2, 2], [8, 2])}${line([5, 5], [5, 5])}${line([2, 8], [5, 8], [5, 6])}`),
    'an arc': gerber(`D10*${at(3, 5, 2)}G03X7000000Y5000000I2000000J0D01*G01*`),
    'areas drawn both ways round, one over the other': gerber(region(box(1, 1, 6, 6)) + region(line([4, 4], [4, 9], [9, 9], [9, 4], [4, 4]))),
    'an area with its hole cut in along a seam': gerber(region(line([0, 0], [9, 0], [9, 9], [0, 9], [0, 3], [3, 3], [3, 6], [6, 6], [6, 3], [0, 3], [0, 0]))),
    'a pad with a hole over a pour: the pour stays': gerber(`${pour}${flash(5, 5)}`, { apertures: '%ADD10C,3X1.5*%' }),
    'a pad with a hole over nothing': gerber(flash(5, 5), { apertures: '%ADD10C,3X1.5*%' }),
    'a macro that erases inside itself, two shapes': gerber(flash(5, 5), { apertures: '%AMM1*1,1,3,-1.2,0*1,1,3,1.2,0*1,0,1,0,0*%\n%ADD10M1*%' }),
    'taken away, then drawn again': gerber(`${pour}%LPC*%${flash(3, 3)}${flash(7, 7)}%LPD*%${flash(3, 3, 11)}`, { apertures: '%ADD10C,3*%\n%ADD11C,1*%' }),
    'taken away twice in a row at one place': gerber(`${pour}%LPC*%${flash(5, 5)}%LPD*%${flash(5, 5, 11)}%LPC*%${flash(5, 5, 12)}%LPD*%`, { apertures: '%ADD10C,6*%\n%ADD11C,4*%\n%ADD12C,2*%' }),
  };
  for (const [name, top] of Object.entries(cases)) {
    const pack = read({ [TOP]: top, [EDGE]: gerber(`D10*${box(0, 0, 10, 10)}`, thin) });
    const seen = sameCopper(pack, drawBoard(pack), 1500);
    assert.ok(seen.copper > 20 && seen.none > 20, `${name}: ${JSON.stringify(seen)}`);
  }
});

test('the board of case 1: the copper, the parts and both sides', () => {
  const pack = inspectPack({ gerberDir: CASE_1 });
  const out = drawBoard(pack);
  const seen = sameCopper(pack, out, 1200);
  assert.ok(seen.copper > 1000 && seen.none > 60, JSON.stringify(seen));

  const { board } = out;
  assert.deepEqual([board.size, board.copperLayers, board.partsFrom, board.warnings], [{ width: 50.8, height: 34.036 }, 2, 'probe-file', []]);
  assert.equal(Object.keys(board.parts).length, 25);
  assert.deepEqual(board.layers.map(l => l.key), ['bottom-mask', 'bottom-copper', 'top-copper', 'pads', 'holes', 'top-mask', 'top-paste', 'top-silk', 'outline']);

  const c1 = board.parts.C1;
  assert.deepEqual([c1.side, c1.boxFrom, c1.pads.map(p => p.net)], ['top', 'pads', ['VBUS', 'GND']]);
  const top = see(out, 'board-top.svg'), bottom = see(out, 'board-bottom.svg'), pcb = see(out, 'pcb.svg');
  let bare = 0;
  for (const p of Object.values(board.parts)) for (const pad of p.pads) {
    assert.ok(pad.x >= p.box[0] && pad.x <= p.box[0] + p.box[2] && pad.y >= p.box[1] && pad.y <= p.box[1] + p.box[3]);
    if (top(pad.x, pad.y) === FINISH_COLORS.gold) bare++;
    // Seen from below only the pins that go through are bare, at the place mirrored left to right.
    const through = pcb(pad.x, pad.y, 'layer-pads') !== null;
    assert.equal(bottom(board.size.width - pad.x, pad.y) === MASK_COLORS.green.mask, !through, `pad at ${pad.x}, ${pad.y}`);
  }
  assert.ok(bare > 80, `${bare} bare pads`);
  assert.equal((out.files.get('pcb.svg').match(/c_partid="part"/g) ?? []).length, 25);
});

test('the finished board: covered vias, open holes, bare pads and the text on the mask', () => {
  const files = {
    [TOP]: gerber(`${flash(5, 5)}${flash(10, 5)}${flash(15, 5)}`, { apertures: '%ADD10C,2*%' }),
    [BOTTOM]: gerber(flash(5, 5), { apertures: '%ADD10C,2*%' }),
    [EDGE]: gerber(`D10*${box(0, 0, 20, 10)}`, thin),
    [TOP_MASK]: gerber(`${flash(10, 5)}${flash(15, 5)}`, { apertures: '%ADD10C,1.6*%' }),
    'Gerber_TopSilkscreenLayer.GTO': gerber(`D10*${line([2, 8], [18, 8])}${line([14, 5], [18, 5])}`, { apertures: '%ADD10C,0.5*%' }),
    [VIAS]: drill(0.4, [5, 5]),
    [PLATED]: drill(0.4, [5, 5]).replace('T01C0.400', 'T01C0.400\nT02C0.800').replace('M30', 'T02\nX10000Y5000\nM30'),
    [UNPLATED]: drill(1, [2, 2]),
  };
  const out = draw(files);
  const top = see(out, 'board-top.svg');
  assert.equal(top(5, 5), MASK_COLORS.green.mask); // a via under the mask
  assert.equal(top(5, 5, 'vias'), '#1b1b1b');
  assert.equal(top(10, 5), '#1b1b1b');
  assert.equal(top(10.6, 5), FINISH_COLORS.gold);
  assert.equal(top(10.9, 5), MASK_COLORS.green.mask); // the mask reaches over the pad's edge
  assert.equal(top(2, 8), '#1b1b1b'); // y runs down
  assert.equal(top(6, 2), MASK_COLORS.green.silk);
  assert.equal(top(15.5, 5), FINISH_COLORS.gold); // no text on bare copper
  assert.equal(top(17, 5), MASK_COLORS.green.silk);
  assert.deepEqual(out.board.warnings.map(w => w.message), ['the pack has no bottom solder mask file', 'neither the pack nor a snapshot says where the parts are, so none can be pointed at']);
  // Nothing says what the missing mask leaves bare, so none is drawn.
  assert.equal(see(out, 'board-bottom.svg')(15.5, 5), FINISH_COLORS.gold);
  assert.deepEqual([out.board.appearance.maskColor, out.board.appearance.maskColorFrom, out.board.appearance.finishFrom], ['green', 'default', 'default']);

  const white = draw(files, { maskColor: 'white', finish: 'silver' });
  const look = see(white, 'board-top.svg');
  assert.deepEqual([look(5, 5), look(6, 2), look(10.6, 5)], ['#ffffff', '#000000', FINISH_COLORS.silver]);
  assert.deepEqual([white.board.appearance.maskColorFrom, white.board.appearance.finishFrom], ['argument', 'argument']);

  const pcb = see(out, 'pcb.svg');
  assert.deepEqual([pcb(4.3, 5), pcb(5, 5), pcb(15, 4.4), pcb(15, 5), pcb(12, 5)], ['#c0c0c0', '#222222', '#ff0000', '#ffcc00', '#000000']);
  assert.deepEqual(out.board.layers.find(l => l.key === 'top-mask'), { key: 'top-mask', role: 'top_soldermask', side: 'top', color: '#800080', shown: false, file: TOP_MASK });
});

test('the outline: openings, pieces in any order, and one that does not close', () => {
  const copper = gerber(region(box(1, 1, 19, 9)));
  const board = edge => { const out = draw({ [TOP]: copper, [EDGE]: gerber(`D10*${edge}`, thin) }); return { ...out, top: see(out, 'board-top.svg') }; };
  // A slot in the middle, drawn the same way round as the edge, and an island in it.
  const slot = board(box(0, 0, 20, 10) + box(6, 2, 14, 8) + box(9, 4, 11, 6));
  assert.deepEqual([slot.top(3, 5), slot.top(7, 5), slot.top(10, 5)], [FINISH_COLORS.gold, null, FINISH_COLORS.gold]);
  // The dark base lies under the board only: not in the slot, not past the edge.
  const base = see(slot, 'pcb.svg');
  assert.deepEqual([[3, 5], [7, 5], [-0.5, 5]].map(([x, y]) => base(x, y, 'background')), ['#000000', null, null]);
  const pieces = board(`${line([20, 10], [20, 0])}${line([0, 0], [0, 10])}${line([0.004, 0], [20, 0])}${line([0, 10], [20, 10])}`);
  assert.deepEqual([pieces.board.size, pieces.board.warnings.map(w => w.code)], [{ width: 20, height: 10 }, ['layer-missing', 'layer-missing', 'layer-missing', 'parts-unknown']]);
  // A line across a round-cornered board, say a V-cut, is no edge; an open edge with a closed slot in it is.
  const cut = board(line([0, 0], [20, 0], [20, 10], [2, 10], [0, 8], [0, 0]) + line([10, 0.5], [10, 9.5]));
  assert.deepEqual([cut.board.size, cut.board.warnings[0].code, cut.top(0.2, 0.2), cut.top(2, 5)], [{ width: 20, height: 10 }, 'outline-loose', null, FINISH_COLORS.gold]);
  const slotOnly = board(line([0, 0], [20, 0], [20, 10], [0, 10]) + box(6, 2, 14, 8));
  assert.deepEqual([slotOnly.board.size, slotOnly.board.warnings[0].code], [{ width: 20, height: 10 }, 'outline-open']);
  const open = board(line([0, 0], [20, 0], [20, 10], [0, 10]));
  assert.deepEqual([open.board.size, open.board.warnings[0].code], [{ width: 20, height: 10 }, 'outline-open']);
  assert.equal(open.top(2, 5), FINISH_COLORS.gold);
  const none = draw({ [TOP]: copper });
  assert.deepEqual([none.board.size, none.board.warnings[0]], [{ width: 18, height: 8 }, { code: 'outline-open', message: 'the pack has no board outline, so the board is drawn as the box around its copper' }]);
});

const EDGE_20X10 = gerber(`D10*${box(0, 0, 20, 10)}`, thin);
const PARTS = {
  [TOP]: gerber(`${flash(5, 5)}${flash(7, 5)}`, { apertures: '%ADD10R,1X2*%' }),
  [BOTTOM]: gerber(flash(15, 5), { apertures: '%ADD10R,1X2*%' }),
  [EDGE]: EDGE_20X10,
  [TOP_MASK]: gerber(''),
  [BOTTOM_MASK]: gerber(''),
};
const SNAPSHOT = {
  coordUnit: 'mil',
  boardOutline: { widthMm: 20, heightMm: 10 },
  layers: [{ id: 1, name: 'Top Layer', color: '#AB0000' }, { id: 2, name: 'Bottom Layer', color: null }],
  placements: {
    R1: { x: 6 / 0.0254, y: 5 / 0.0254, rotation: 90, layer: 1, footprint: 'R0603', box: { minXMm: 4, minYMm: 3.5, maxXMm: 8, maxYMm: 6.5 },
      pads: [{ padNumber: '1', net: 'A', layer: 'TOP', xMm: 5, yMm: 5 }, { padNumber: '2', net: null, layer: 'TOP', xMm: 7, yMm: 5 }] },
    'C"1': { x: 15 / 0.0254, y: 5 / 0.0254, rotation: -90, layer: 2, box: null, pads: [{ padNumber: '1', net: 'B', layer: 'BOTTOM', xMm: 15, yMm: 5 }] },
  },
};
const probe = rows => JSON.stringify({
  lengthUnit: 'mil',
  components: { fields: ['COMPONENT_ID', 'COMPONENT_NAME', 'LAYER', 'X_COORDINATE', 'Y_COORDINATE', 'ANGLE'], rows: rows.map(([ref, side, x, y], i) => [i, ref, side, x / 0.0254, y / 0.0254, 0]) },
  pins: {
    fields: ['COMPONENT_ID', 'PIN_NAME', 'PIN_X', 'PIN_Y', 'LAYER', 'NET_NAME', 'PAD_SIZEX', 'PAD_SIZEY', 'PAD_ANGLE'],
    rows: rows.map(([ref, side, x, y, net], i) => [i, `${ref}_1`, x / 0.0254, y / 0.0254, side, net, 1 / 0.0254, 2 / 0.0254, 90]),
  },
});

test('parts and colours of the project come from the snapshot', () => {
  const out = draw(PARTS, { snapshot: SNAPSHOT });
  const { board } = out;
  assert.deepEqual([board.partsFrom, board.colorsFrom, board.warnings], ['snapshot', 'project', []]);
  assert.deepEqual(board.parts.R1, {
    side: 'top', x: 6, y: 5, rotation: 90, footprint: 'R0603', box: [4, 3.5, 4, 3], boxFrom: 'editor',
    pads: [{ number: '1', x: 5, y: 5, net: 'A' }, { number: '2', x: 7, y: 5, net: null }],
  });
  // No box from the editor: the one around its pads.
  assert.deepEqual([board.parts['C"1'].box, board.parts['C"1'].boxFrom, board.parts['C"1'].side, board.parts['C"1'].rotation], [[14.5, 4, 1, 2], 'pads', 'bottom', 270]);
  assert.equal(see(out, 'pcb.svg')(5, 5), '#ab0000');
  assert.equal(see(out, 'pcb.svg')(15, 5), '#0000ff');
  const mark = '<g c_partid="part" class="part part-bottom"><text display="none">C&quot;1</text><rect x="';
  assert.ok(out.files.get('pcb.svg').includes(`${mark}14.5" y="4" width="1" height="2" fill="none"/>`));
  assert.ok(out.files.get('board-bottom.svg').includes(`${mark}4.5" y="4" width="1" height="2" fill="none"/>`));
  assert.ok(!out.files.get('board-top.svg').includes('part-bottom'));
});

test('without a snapshot the parts come from the flying probe file', () => {
  const out = draw({ ...PARTS, 'FlyingProbeTesting.json': probe([['U_1', 'T', 5, 5, 'A'], ['R2', 'T', 7, 5, 'NET_7'], ['C1', 'B', 15, 5, 'A']]) });
  assert.equal(out.board.partsFrom, 'probe-file');
  assert.deepEqual(Object.keys(out.board.parts), ['C1', 'R2', 'U_1']);
  assert.deepEqual(out.board.parts.U_1, { side: 'top', x: 5, y: 5, rotation: 0, box: [4, 4.5, 2, 1], boxFrom: 'pads', pads: [{ number: '1', x: 5, y: 5, net: 'A' }] });
  assert.equal(out.board.parts.R2.pads[0].net, null); // the only pad of a made-up net
  for (const text of ['{', '{"lengthUnit":"mil"}', probe([['R2', 'T', 7, 5, 'A']]).replace('"mil"', '"furlong"')]) assert.equal(draw({ ...PARTS, 'FlyingProbeTesting.json': text }).board.partsFrom, null);
});

test('a snapshot of another version of the board is refused, not drawn', () => {
  const same = [['R1', 'T', 6, 5, 'A'], ['C"1', 'B', 15, 5, 'B']];
  const refusal = (files, snapshot = SNAPSHOT) => { try { draw({ ...PARTS, ...files }, { snapshot }); return null; } catch (e) { assert.ok(e instanceof DrawUnsupported, e.stack); return e.message; } };
  assert.equal(refusal({ 'FlyingProbeTesting.json': probe(same) }), null);
  // A printed QR code or logo has no pads, and the flying probe file leaves it out.
  assert.equal(refusal({ 'FlyingProbeTesting.json': probe(same) }, { ...SNAPSHOT, placements: { ...SNAPSHOT.placements, U6: { x: 0, y: 0, rotation: 0, layer: 2, box: null, pads: [] } } }), null);
  assert.match(refusal({}, { ...SNAPSHOT, boardOutline: { widthMm: 20, heightMm: 12 } }), /20 x 10 mm in the files and 20 x 12 mm in the snapshot\. Export both again/);
  assert.match(refusal({ 'FlyingProbeTesting.json': probe([['R1', 'T', 6.2, 5, 'A'], same[1]]) }), /R1 sits somewhere else/);
  assert.match(refusal({ 'FlyingProbeTesting.json': probe([['R1', 'B', 6, 5, 'A'], same[1]]) }), /R1 sits somewhere else/);
  assert.match(refusal({ 'FlyingProbeTesting.json': probe([same[0]]) }), /C"1 is in the snapshot and not in the files/);
  assert.match(refusal({ 'FlyingProbeTesting.json': probe([...same, ['R9', 'T', 1, 1, 'A']]) }), /R9 is in the files and not in the snapshot/);
});

test('files that cannot be drawn say why', () => {
  const refused = (files, why) => assert.throws(() => draw(files), e => e instanceof DrawUnsupported && why.test(e.message));
  refused({ [EDGE]: EDGE_20X10 }, /no copper/);
  refused({ [EDGE]: EDGE_20X10, [TOP]: gerber('') }, /no copper/);
  refused({ ...PARTS, 'board-F_Cu.gbr': PARTS[TOP] }, /two files claim to be the top copper layer/);
  refused({ ...PARTS, [TOP]: gerber(`D10*${line([1, 1], [5, 5])}`, { apertures: '%ADD10R,1X2*%' }) }, /Gerber_TopLayer\.GTL/);
});

test('inner layers keep the order of the stack, whatever they are counted from', () => {
  const inner = x => gerber(flash(x, 5));
  for (const names of [['Gerber_InnerLayer1.G1', 'Gerber_InnerLayer2.G2'], ['board-In2_Cu.g2', 'board-In3_Cu.g3']]) {
    const { board } = draw({ ...PARTS, [names[0]]: inner(3), [names[1]]: inner(9) });
    assert.deepEqual(board.layers.filter(l => l.role === 'inner_copper').map(l => [l.key, l.color, l.file]), [['inner-2', '#008000', names[1]], ['inner-1', '#999966', names[0]]]);
    assert.equal(board.copperLayers, 4);
  }
});
