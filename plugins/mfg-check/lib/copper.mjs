// Rebuilds the copper from the Gerber and drill files alone: what is joined to what, how close
// different nets come, and how much copper a pad sits on. The board's own data is only used to name the
// pads, so a fault in the editor's netlist, router or export shows up here.
//
// Every layer is drawn on a grid of cells `cellMm` wide; a cell is copper when its centre is. Copper
// closer than one cell may therefore read as joined, and a gap is reported as the distance between cell
// centres, which is never less than the real gap.
import { parseGerber } from './gerber.mjs';

const CELL_MM = 0.02;
const MAX_CELLS = 24e6;
const MAX_CELL_MM = 0.05; // above this, a 0.1 mm gap is no longer safely separate
const MARGIN_MM = 0.5;

/** The board cannot be checked this way; the message says why. */
export class CopperUnsupported extends Error {}

/** Evaluate a macro expression: numbers, $n, + - x / and parentheses. */
function evalMacro(src, vars) {
  const tokens = src.match(/\$\d+|\d+\.?\d*|\.\d+|[-+xX/()]/g) ?? [];
  if (tokens.join('') !== src.replace(/\s+/g, '')) throw new CopperUnsupported(`aperture macro expression ${JSON.stringify(src)}`);
  let i = 0;
  const atom = () => {
    const t = tokens[i++];
    if (t === '-') return -atom();
    if (t === '+') return atom();
    if (t === '(') { const v = sum(); if (tokens[i++] !== ')') throw new CopperUnsupported(`aperture macro expression ${JSON.stringify(src)}`); return v; }
    if (t === undefined || /^[xX/)]$/.test(t)) throw new CopperUnsupported(`aperture macro expression ${JSON.stringify(src)}`);
    return t[0] === '$' ? vars.get(Number(t.slice(1))) ?? 0 : Number(t);
  };
  const product = () => { let v = atom(); while (/^[xX/]$/.test(tokens[i] ?? '')) v = tokens[i++] === '/' ? v / atom() : v * atom(); return v; };
  const sum = () => { let v = product(); while (/^[-+]$/.test(tokens[i] ?? '')) v = tokens[i++] === '-' ? v - product() : v + product(); return v; };
  const v = sum();
  if (i !== tokens.length || !Number.isFinite(v)) throw new CopperUnsupported(`aperture macro expression ${JSON.stringify(src)}`);
  return v;
}

const turn = (x, y, deg) => {
  const a = (deg * Math.PI) / 180;
  return [x * Math.cos(a) - y * Math.sin(a), x * Math.sin(a) + y * Math.cos(a)];
};
const regular = (cx, cy, d, n, deg) => Array.from({ length: n }, (_, k) => {
  const [x, y] = turn(d / 2, 0, deg + (360 * k) / n);
  return [cx + x, cy + y];
});
const box = (x0, y0, x1, y1) => [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];

/** An aperture as shapes around its origin: `{ poly }` or `{ from, to, r }`, `dark: false` erases. */
function apertureShapes(def, macros) {
  const k = def.scale;
  const [a, b, c, d] = def.raw;
  const hole = v => (v > 0 ? [{ from: [0, 0], to: [0, 0], r: (v * k) / 2, dark: false }] : []);
  if (def.type === 'C') return [{ from: [0, 0], to: [0, 0], r: (a * k) / 2 }, ...hole(b)];
  if (def.type === 'R') return [{ poly: box((-a * k) / 2, (-b * k) / 2, (a * k) / 2, (b * k) / 2) }, ...hole(c)];
  if (def.type === 'O') {
    const r = (Math.min(a, b) * k) / 2;
    const u = [(a * k) / 2 - r, (b * k) / 2 - r];
    return [{ from: [-u[0], -u[1]], to: u, r }, ...hole(c)];
  }
  if (def.type === 'P') return [{ poly: regular(0, 0, a * k, b, c ?? 0) }, ...hole(d)];
  const body = macros.get(def.type);
  if (body === undefined) throw new CopperUnsupported(`aperture type ${def.type}`);
  const vars = new Map(def.raw.map((v, i) => [i + 1, v]));
  const shapes = [];
  for (const line of body.split('*').map(s => s.trim()).filter(Boolean)) {
    const set = line.match(/^\$(\d+)=(.+)$/);
    if (set) { vars.set(Number(set[1]), evalMacro(set[2], vars)); continue; }
    if (/^0(\s|$)/.test(line)) continue; // comment
    const n = line.split(',').map(s => evalMacro(s, vars));
    const dark = n[1] !== 0;
    if (n[0] === 1) {
      const p = turn(n[3] * k, n[4] * k, n[5] ?? 0);
      shapes.push({ from: p, to: p, r: (n[2] * k) / 2, dark });
    } else if (n[0] === 4) {
      const poly = [];
      for (let i = 0; i < n[2]; i++) poly.push(turn(n[3 + 2 * i] * k, n[4 + 2 * i] * k, n[5 + 2 * n[2]] ?? 0));
      shapes.push({ poly, dark });
    } else if (n[0] === 5) {
      const [x, y] = [n[3] * k, n[4] * k];
      shapes.push({ poly: regular(x, y, n[5] * k, n[2], 0).map(p => turn(...p, n[6] ?? 0)), dark });
    } else if (n[0] === 20) {
      const [x0, y0, x1, y1] = [n[3], n[4], n[5], n[6]].map(v => v * k);
      const len = Math.hypot(x1 - x0, y1 - y0) || 1;
      const [ox, oy] = [(-(y1 - y0) / len) * n[2] * k * 0.5, ((x1 - x0) / len) * n[2] * k * 0.5];
      shapes.push({ poly: [[x0 + ox, y0 + oy], [x1 + ox, y1 + oy], [x1 - ox, y1 - oy], [x0 - ox, y0 - oy]].map(p => turn(...p, n[7] ?? 0)), dark });
    } else if (n[0] === 21) {
      const [w, h, x, y] = [n[2], n[3], n[4], n[5]].map(v => v * k);
      shapes.push({ poly: box(x - w / 2, y - h / 2, x + w / 2, y + h / 2).map(p => turn(...p, n[6] ?? 0)), dark });
    } else {
      throw new CopperUnsupported(`aperture macro primitive ${n[0]}`);
    }
  }
  return shapes;
}

/** Points along an arc after its start, ending exactly at (x, y). */
function arcPoints({ x0, y0, x, y, i, j, clockwise, multiQuadrant }) {
  let best = null;
  for (const [cx, cy] of multiQuadrant ? [[x0 + i, y0 + j]] : [[1, 1], [1, -1], [-1, 1], [-1, -1]].map(([p, q]) => [x0 + p * Math.abs(i), y0 + q * Math.abs(j)])) {
    const r = Math.hypot(x0 - cx, y0 - cy);
    const a = Math.atan2(y0 - cy, x0 - cx);
    let sweep = Math.atan2(y - cy, x - cx) - a;
    if (clockwise) sweep = -sweep;
    while (sweep < 1e-9) sweep += 2 * Math.PI;
    // Same start and end: a full circle in multi quadrant mode, nothing in single quadrant mode.
    if (!multiQuadrant && sweep > Math.PI / 2 + 1e-3) continue;
    const miss = Math.abs(Math.hypot(x - cx, y - cy) - r);
    if (!best || miss < best.miss) best = { cx, cy, r, a, sweep, miss };
  }
  if (!best || !(best.r > 0)) return [[x, y]];
  const { cx, cy, r, a, sweep } = best;
  // Chords stay within 2 µm of the arc.
  const n = Math.max(1, Math.ceil(sweep / (2 * Math.acos(Math.max(0, 1 - 0.002 / r)))));
  const out = [];
  for (let s = 1; s < n; s++) {
    const t = a + ((clockwise ? -1 : 1) * sweep * s) / n;
    out.push([cx + r * Math.cos(t), cy + r * Math.sin(t)]);
  }
  out.push([x, y]);
  return out;
}

/** Cells of a board: `at(x, y)` is the index of the cell a point falls in, or -1 outside. */
function makeGrid(bounds) {
  const w = bounds.maxX - bounds.minX + 2 * MARGIN_MM;
  const h = bounds.maxY - bounds.minY + 2 * MARGIN_MM;
  const cell = Math.max(CELL_MM, Math.sqrt((w * h) / MAX_CELLS));
  if (cell > MAX_CELL_MM) throw new CopperUnsupported(`board of ${w.toFixed(0)} x ${h.toFixed(0)} mm is too large for a ${MAX_CELL_MM} mm grid`);
  const x0 = bounds.minX - MARGIN_MM;
  const y0 = bounds.minY - MARGIN_MM;
  const nx = Math.ceil(w / cell) + 1;
  const ny = Math.ceil(h / cell) + 1;
  return {
    cell, x0, y0, nx, ny,
    at(x, y) {
      const i = Math.round((x - x0) / cell);
      const j = Math.round((y - y0) / cell);
      return i < 0 || j < 0 || i >= nx || j >= ny ? -1 : j * nx + i;
    },
  };
}

function fillPolygon(grid, image, points, value) {
  const { cell, x0, y0, nx, ny } = grid;
  let low = Infinity;
  let high = -Infinity;
  for (const [, y] of points) { low = Math.min(low, y); high = Math.max(high, y); }
  const xs = [];
  for (let j = Math.max(0, Math.ceil((low - y0) / cell)); j <= Math.min(ny - 1, Math.floor((high - y0) / cell)); j++) {
    const y = y0 + j * cell + 1e-7; // off the coordinates' own grid, so no vertex is ever hit exactly
    xs.length = 0;
    for (let k = 0; k < points.length; k++) {
      const [ax, ay] = points[k];
      const [bx, by] = points[(k + 1) % points.length];
      if (ay <= y !== by <= y) xs.push(ax + ((y - ay) * (bx - ax)) / (by - ay));
    }
    xs.sort((p, q) => p - q);
    for (let k = 0; k + 1 < xs.length; k += 2) {
      // Half open, so an edge on the grid counts once and two shapes sharing an edge still touch.
      const from = Math.max(0, Math.ceil((xs[k] - x0) / cell - 1e-6));
      const to = Math.min(nx, Math.ceil((xs[k + 1] - x0) / cell - 1e-6));
      if (from < to) image.fill(value, j * nx + from, j * nx + to);
    }
  }
}

/** Everything within `r` of the segment from `a` to `b`: a round stroke, or a disc when they coincide. */
function fillStroke(grid, image, a, b, r, value) {
  const { cell, x0, y0, nx, ny } = grid;
  const dx = b[0] - a[0];
  const dy = b[1] - a[1];
  const len2 = dx * dx + dy * dy;
  const iFrom = Math.max(0, Math.ceil((Math.min(a[0], b[0]) - r - x0) / cell));
  const iTo = Math.min(nx - 1, Math.floor((Math.max(a[0], b[0]) + r - x0) / cell));
  const jTo = Math.min(ny - 1, Math.floor((Math.max(a[1], b[1]) + r - y0) / cell));
  for (let j = Math.max(0, Math.ceil((Math.min(a[1], b[1]) - r - y0) / cell)); j <= jTo; j++) {
    const y = y0 + j * cell - a[1];
    for (let i = iFrom; i <= iTo; i++) {
      const x = x0 + i * cell - a[0];
      const t = len2 ? Math.max(0, Math.min(1, (x * dx + y * dy) / len2)) : 0;
      if ((x - t * dx) ** 2 + (y - t * dy) ** 2 <= r * r) image[j * nx + i] = value;
    }
  }
}

/**
 * What one layer draws, in order: `{ dark, parts }`, a part being `{ poly }` or `{ from, to, r }`; a flash
 * also has its centre `at`. Parts with `dark: false` erase only within their own flash.
 */
export function readLayer({ text, file }) {
  const drawn = [];
  const apertures = new Map();
  let contour = null;
  const closeContour = dark => { if (contour?.length > 2) drawn.push({ dark, parts: [{ poly: contour }] }); contour = null; };
  const shape = s => {
    const dark = s.polarity !== 'C';
    if (s.op === 'region') { closeContour(dark); return; }
    const path = s.op === 'draw' ? (s.arc ? arcPoints(s) : [[s.x, s.y]]) : [];
    if (s.inRegion) {
      if (s.op === 'move') closeContour(dark);
      contour ??= [s.op === 'move' ? [s.x, s.y] : [s.x0, s.y0]];
      contour.push(...path);
      return;
    }
    if (s.op === 'move') return;
    if (!s.aperture) throw new CopperUnsupported(`${file}: a drawing without an aperture`);
    if (s.op === 'flash') {
      if (!apertures.has(s.aperture)) apertures.set(s.aperture, apertureShapes(s.aperture, s.macros));
      const move = ([x, y]) => [x + s.x, y + s.y];
      drawn.push({ dark, at: [s.x, s.y], parts: apertures.get(s.aperture).map(p => (p.poly ? { ...p, poly: p.poly.map(move) } : { ...p, from: move(p.from), to: move(p.to) })) });
      return;
    }
    if (s.aperture.type !== 'C') throw new CopperUnsupported(`${file}: a line drawn with a ${s.aperture.type} aperture`);
    const r = (s.aperture.raw[0] * s.aperture.scale) / 2;
    let from = [s.x0, s.y0];
    for (const to of path) { drawn.push({ dark, parts: [{ from, to, r }] }); from = to; }
  };
  parseGerber(text, file, { shape, unsupported: what => { throw new CopperUnsupported(`${file}: ${what}`); } });
  return drawn;
}

/** The box around everything drawn on the layers. */
function extent(layers) {
  const b = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity };
  for (const { parts } of layers.flat()) {
    for (const p of parts) {
      const r = p.r ?? 0;
      for (const [x, y] of p.poly ?? [p.from, p.to]) {
        b.minX = Math.min(b.minX, x - r);
        b.minY = Math.min(b.minY, y - r);
        b.maxX = Math.max(b.maxX, x + r);
        b.maxY = Math.max(b.maxY, y + r);
      }
    }
  }
  if (!(b.minX <= b.maxX)) throw new CopperUnsupported('the pack has no copper');
  return b;
}

function drawLayer(grid, drawn) {
  const image = new Uint8Array(grid.nx * grid.ny);
  const paint = (on, p, value) => (p.poly ? fillPolygon(grid, on, p.poly, value) : fillStroke(grid, on, p.from, p.to, p.r, value));
  for (const { dark, parts } of drawn) {
    if (parts.every(p => p.dark !== false)) {
      for (const p of parts) paint(image, p, dark ? 1 : 0);
      continue;
    }
    // A flash that erases inside itself must not erase what lies under it.
    const own = new Uint8Array(image.length);
    for (const p of parts) paint(own, p, p.dark === false ? 0 : 1);
    for (let c = 0; c < own.length; c++) if (own[c]) image[c] = dark ? 1 : 0;
  }
  return image;
}

/** Disjoint sets over 0..n-1. */
function sets(n) {
  const parent = Int32Array.from({ length: n }, (_, i) => i);
  const root = v => { while (parent[v] !== v) v = parent[v] = parent[parent[v]]; return v; };
  return { root, join: (a, b) => { const [p, q] = [root(a), root(b)]; parent[Math.max(p, q)] = Math.min(p, q); } };
}

/**
 * Number the joined areas of a layer from `first` on; returns the numbers per cell and the next free one.
 * Works on the runs of copper in each row, joined where they touch a run of the row before.
 */
function label(grid, image, first) {
  const { nx, ny } = grid;
  const from = [];
  const to = [];
  const rowStart = [0];
  for (let j = 0; j < ny; j++) {
    const row = image.subarray(j * nx, (j + 1) * nx);
    for (let c = row.indexOf(1); c >= 0;) {
      const gap = row.indexOf(0, c);
      const stop = gap < 0 ? nx : gap;
      from.push(j * nx + c);
      to.push(j * nx + stop);
      c = row.indexOf(1, stop);
    }
    rowStart.push(from.length);
  }
  const { root, join } = sets(from.length);
  for (let j = 1; j < ny; j++) {
    let above = rowStart[j - 1];
    for (let k = rowStart[j]; k < rowStart[j + 1]; k++) {
      while (above < rowStart[j] && to[above] + nx <= from[k]) above++;
      for (let u = above; u < rowStart[j] && from[u] + nx < to[k]; u++) join(u, k);
    }
  }
  const labels = new Int32Array(image.length);
  const number = new Map();
  for (let k = 0; k < from.length; k++) {
    const r = root(k);
    if (!number.has(r)) number.set(r, first + number.size);
    labels.fill(number.get(r), from[k], to[k]);
  }
  return { labels, next: first + number.size };
}

/** Draw the copper layers of a pack, top first, less what unplated holes take away. */
export function drawCopper(pack) {
  const order = l => (l.role === 'top_copper' ? 0 : l.role === 'bottom_copper' ? 1e6 : l.copperIndex);
  const sources = [...pack.copperSources].sort((a, b) => order(a) - order(b));
  const drawn = sources.map(readLayer);
  const grid = makeGrid(extent(drawn));
  const drills = pack.drills.flatMap(d => [
    ...d.holes.map(h => ({ role: d.drillRole, d: h.diameterMm, a: [h.xMm, h.yMm], b: [h.xMm, h.yMm] })),
    ...d.slots.map(s => ({ role: d.drillRole, d: s.diameterMm, a: [s.x1Mm, s.y1Mm], b: [s.x2Mm, s.y2Mm] })),
  ]);
  if (drills.some(h => !(h.d > 0))) throw new CopperUnsupported('a drill hit without a tool size');
  return {
    grid,
    // JLCEDA lists every via in two files, Drill_PTH_Through and Drill_PTH_Through_Via: one hole each.
    holes: [...new Map(drills.filter(h => h.role !== 'npth').map(h => [[h.d, ...h.a, ...h.b].join(), h])).values()],
    layers: sources.map((l, k) => {
      const image = drawLayer(grid, drawn[k]);
      for (const h of drills) if (h.role === 'npth') fillStroke(grid, image, h.a, h.b, h.d / 2, 0);
      return { file: l.file, role: l.role, image };
    }),
  };
}

/**
 * Closest pairs of cells of different areas, at most `reachMm` apart: every area grows outwards by half
 * that, each empty cell remembering the copper cell nearest to it, and areas are compared where they meet.
 */
function approaches({ nx, ny, cell }, image, areaOf, reachMm) {
  const source = new Int32Array(image.length).fill(-1);
  const waiting = new Uint8Array(image.length);
  const apart = (p, q) => {
    const [px, qx] = [p % nx, q % nx];
    return Math.hypot(px - qx, (p - px - q + qx) / nx) * cell;
  };
  const steps = [-1, 1, -nx, nx, -nx - 1, -nx + 1, nx - 1, nx + 1];
  const best = new Map();
  let edge = [];
  for (let c = 0; c < image.length; c++) {
    if (!image[c]) continue;
    source[c] = c;
    if (!(image[c - 1] && image[c + 1] && image[c - nx] && image[c + nx])) edge.push(c);
  }
  while (edge.length) {
    const grown = [];
    for (const c of edge) {
      const from = source[c];
      const area = areaOf(from);
      const x = c % nx;
      waiting[c] = 0;
      for (const step of steps) {
        const q = c + step;
        if (q < 0 || q >= nx * ny || Math.abs((q % nx) - x) > 1) continue;
        const other = source[q];
        if (other === from) continue;
        if (other >= 0) {
          const area2 = areaOf(other);
          if (area !== area2) {
            const d = apart(from, other);
            const key = Math.min(area, area2) * 0x4000000 + Math.max(area, area2);
            if (d <= reachMm && !(best.get(key)?.d <= d)) best.set(key, { d, a: from, b: other });
          }
          if (image[q]) continue;
        }
        const d = apart(from, q);
        if (d > reachMm / 2 + cell || (other >= 0 && d >= apart(other, q))) continue;
        source[q] = from;
        if (!waiting[q]) { waiting[q] = 1; grown.push(q); }
      }
    }
    edge = grown;
  }
  return best.values();
}

/** Where a plated hole meets copper: just outside its wall, at both ends of a slot. */
function holePoints({ a, b, d }, cell) {
  const out = [];
  for (let k = 0; k < 16; k++) for (const p of [a, b]) out.push([p[0] + (d / 2 + cell) * Math.cos((k * Math.PI) / 8), p[1] + (d / 2 + cell) * Math.sin((k * Math.PI) / 8)]);
  return out;
}

/** Layers a pad sits on: its own side, or all of them for a pad with a hole. */
function padLayers(pad, layers) {
  const side = String(pad.layer ?? '').toUpperCase();
  if (side === 'TOP' || side === 'T' || side === '1') return [0];
  if (side === 'BOTTOM' || side === 'B' || side === '2') return [layers.length - 1];
  return layers.map((_, i) => i);
}

/**
 * Compare the drawn copper with the nets the pads should be on.
 * `pads`: `{ name, net, layer, xMm, yMm }`, `net` null for a pad that must stay unconnected.
 */
export function checkCopper(drawn, pads, { minGapMm }) {
  const { grid, layers, holes } = drawn;
  const holeLabels = holes.map(() => new Set());
  const padLabels = pads.map(() => new Set());
  let next = 1;
  const starts = [];
  const layerOf = [];
  layers.forEach(({ image }, l) => {
    starts.push(next);
    const out = label(grid, image, next);
    const read = ([x, y]) => { const c = grid.at(x, y); return c < 0 ? 0 : out.labels[c]; };
    holes.forEach((h, k) => { for (const p of holePoints(h, grid.cell)) { const v = read(p); if (v) holeLabels[k].add(v); } });
    pads.forEach((p, k) => { if (padLayers(p, layers).includes(l)) { const v = read([p.xMm, p.yMm]); if (v) padLabels[k].add(v); } });
    for (let v = next; v < out.next; v++) layerOf[v] = l;
    next = out.next;
  });

  const { root, join } = sets(next);
  for (const [first, ...rest] of holeLabels) for (const v of rest) join(first, v);

  // Areas of copper by the pads on them.
  const bare = [];
  const areas = new Map(); // root -> pads
  pads.forEach((p, k) => {
    if (padLabels[k].size === 0) { bare.push(p.name); return; }
    // A pad on several layers joins them through its own plated hole, which the drill file must supply;
    // it is counted on each area it touches so a missing hole shows as an open net.
    for (const r of new Set([...padLabels[k]].map(root))) areas.set(r, [...(areas.get(r) ?? []), p]);
  });
  const nets = new Map(); // net -> areas
  const shorts = [];
  for (const [r, on] of areas) {
    const names = new Set(on.map(p => p.net ?? `${p.name} (unconnected)`));
    if (names.size > 1) shorts.push({ nets: [...names].sort(), pads: [...names].map(n => on.find(p => (p.net ?? `${p.name} (unconnected)`) === n).name) });
    for (const p of on) if (p.net !== null) nets.set(p.net, (nets.get(p.net) ?? new Set()).add(r));
  }
  const opens = [...nets].filter(([, set]) => set.size > 1)
    .map(([net, set]) => ({ net, pieces: [...set].map(r => areas.get(r).filter(p => p.net === net).map(p => p.name)) }));

  // Closest approach of areas that are not joined.
  const named = r => { const on = areas.get(r); return on ? [...new Set(on.map(p => p.net ?? `${p.name} (unconnected)`))].sort().join('+') : null; };
  const reachMm = 2 * minGapMm; // twice the limit, so the report can show what came close
  const gaps = new Map();
  const cells = new Map(); // root -> cells, for copper no pad is on
  layers.forEach(({ file, image }, l) => {
    const { labels } = label(grid, image, starts[l]);
    const size = new Map(); // number -> cells
    for (let c = 0; c < labels.length; c++) if (labels[c]) size.set(labels[c], (size.get(labels[c]) ?? 0) + 1);
    for (const [v, n] of size) if (!areas.has(root(v))) cells.set(root(v), (cells.get(root(v)) ?? 0) + n);
    for (const { d, a, b } of approaches(grid, image, c => root(labels[c]), reachMm)) {
      const pair = [a, b].map(c => named(root(labels[c])) ?? `no net #${root(labels[c])}`).sort();
      const key = `${l}|${pair.join('|')}`;
      if (gaps.get(key)?.gapMm <= d) continue;
      gaps.set(key, { gapMm: d, nets: pair, file, xMm: grid.x0 + (a % grid.nx) * grid.cell, yMm: grid.y0 + Math.floor(a / grid.nx) * grid.cell });
    }
  });
  const round = (v, n) => Number(v.toFixed(n));
  return {
    cellMm: round(grid.cell, 4),
    padsChecked: pads.length - bare.length,
    platedHoles: holes.length,
    shorts,
    opens,
    bare,
    // Copper with neither a pad nor a net: floating islands, logos.
    floating: [...cells].map(([r, n]) => ({ layer: layers[layerOf[r]].file, areaMm2: round(n * grid.cell ** 2, 2) })).sort((a, b) => b.areaMm2 - a.areaMm2),
    gaps: [...gaps.values()].map(g => ({ ...g, gapMm: round(g.gapMm, 3), xMm: round(g.xMm, 2), yMm: round(g.yMm, 2) })).sort((a, b) => a.gapMm - b.gapMm),
  };
}

/**
 * Copper joined to a pad on the pad's own layer without passing a via, and the copper of every other
 * layer beside it, all within `withinMm` of the pad's centre.
 */
export function padCopper(drawn, pad, withinMm) {
  const { grid, layers } = drawn;
  const own = padLayers(pad, layers)[0];
  const { labels } = label(grid, layers[own].image, 1);
  const c = grid.at(pad.xMm, pad.yMm);
  const id = c < 0 ? 0 : labels[c];
  const near = (k, r) => (grid.x0 + (k % grid.nx) * grid.cell - pad.xMm) ** 2 + (grid.y0 + Math.floor(k / grid.nx) * grid.cell - pad.yMm) ** 2 <= r * r;
  const area = test => { let n = 0; for (let k = 0; k < labels.length; k++) if (test(k)) n++; return Number((n * grid.cell ** 2).toFixed(1)); };
  return {
    layer: layers[own].file,
    cellMm: Number(grid.cell.toFixed(4)),
    withinMm,
    joinedMm2: id ? area(k => labels[k] === id && near(k, withinMm)) : 0,
    joinedTotalMm2: id ? area(k => labels[k] === id) : 0,
    otherLayers: layers.filter((_, l) => l !== own).map(l => ({ layer: l.file, copperMm2: area(k => l.image[k] && near(k, withinMm)) })),
  };
}
