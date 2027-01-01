// Draws a board from its manufacturing files as SVG: one picture in the editor's layer colours, and
// the bare board as it will look from each side. The Gerber and drill files are the source, because
// they are what gets made; the board's own data only says which part sits where and what the editor's
// colours are.
//
// All pictures share one coordinate system: millimetres, origin at the board's top left corner seen
// from the top, y down. The picture of the bottom is mirrored left to right, as you see it when you
// turn the board over. The format is described in docs/制造文件独立对账插件.md.
import path from 'node:path';
import { CopperUnsupported, readLayer } from './copper.mjs';
import { finiteNumber, parseSnapshotOutline, snapshotPads, toMm } from './crosscheck.mjs';
import { normalizeSide } from './table.mjs';

export const DRAW_SCHEMA_VERSION = 1;

/** The files cannot be drawn; the message says why. */
export class DrawUnsupported extends Error {}

// JLCEDA's own layer ids and default colours (read from 4.1.128); a snapshot brings the project's.
const LAYERS = [
  { key: 'bottom-paste', role: 'bottom_paste', id: 8, color: '#800000', side: 'bottom', shown: false },
  { key: 'bottom-mask', role: 'bottom_soldermask', id: 6, color: '#aa00ff', side: 'bottom', shown: false, opacity: 0.7 },
  { key: 'bottom-silk', role: 'bottom_silkscreen', id: 4, color: '#66cc33', side: 'bottom', shown: true },
  { key: 'bottom-copper', role: 'bottom_copper', id: 2, color: '#0000ff', side: 'bottom', shown: true },
  // Inner layers go here, the lowest first; a file may count them from 1 or from 2.
  { key: 'top-copper', role: 'top_copper', id: 1, color: '#ff0000', side: 'top', shown: true },
  { key: 'pads', role: 'pads', id: 12, color: '#c0c0c0', side: 'both', shown: true },
  { key: 'holes', role: 'holes', id: 47, color: '#222222', side: 'both', shown: true },
  { key: 'top-mask', role: 'top_soldermask', id: 5, color: '#800080', side: 'top', shown: false, opacity: 0.7 },
  { key: 'top-paste', role: 'top_paste', id: 7, color: '#808080', side: 'top', shown: false },
  { key: 'top-silk', role: 'top_silkscreen', id: 3, color: '#ffcc00', side: 'top', shown: true },
  { key: 'outline', role: 'board_outline', id: 11, color: '#ff00ff', side: 'both', shown: true },
];
const INNER_COLORS = ['#999966', '#008000', '#00ff00', '#bc8e00', '#70dbfa', '#00cc66', '#9966ff', '#800080', '#008080', '#15935f'];
const FIRST_INNER_ID = 15;
const BACKGROUND = '#000000';

/** Solder mask colours JLCPCB makes, in the shades of the editor's 3D view, with the silkscreen each comes with. */
export const MASK_COLORS = {
  green: { mask: '#1a6f34', silk: '#ffffff' },
  blue: { mask: '#092557', silk: '#ffffff' },
  red: { mask: '#e31716', silk: '#ffffff' },
  yellow: { mask: '#b0c000', silk: '#ffffff' },
  black: { mask: '#000000', silk: '#ffffff' },
  white: { mask: '#ffffff', silk: '#000000' },
  purple: { mask: '#640c72', silk: '#ffffff' },
};
export const FINISH_COLORS = { gold: '#d6b25e', silver: '#c9ccd1' };
const MASK_OPACITY = 0.82;
const LAMINATE = '#7d6b3f';
const HOLE = '#1b1b1b';

const SAME_PLACE_MM = 0.01;
const JOIN_MM = 0.01;
const VIEW_MARGIN_MM = 1;

const um = v => Math.round(v * 1000);
const mm = v => Math.round(v * 1000) / 1000;

const spelled = new Map();
/** A whole number of micrometres as the shortest millimetres SVG reads. */
function short(v) {
  let s = spelled.get(v);
  if (s === undefined) {
    s = String(v / 1000).replace(/^(-?)0\./, '$1.');
    if (spelled.size < 50000) spelled.set(v, s);
  }
  return s;
}
const pair = (x, y) => (y < 0 ? `${short(x)}${short(y)}` : `${short(x)} ${short(y)}`);

/** Builds one path. Every point is rounded to a micrometre before the step to it is, so steps do not drift. */
class PathText {
  text = [];
  x = NaN;
  y = NaN;

  constructor(place) { this.place = place; }

  /** `close` for an area; a line that starts where the last one ended goes on. */
  add(points, close) {
    const at = points.map(this.place);
    if (close || at[0][0] !== this.x || at[0][1] !== this.y) this.text.push(`M${pair(...at[0])}`);
    [this.x, this.y] = at[0];
    let moved = false;
    for (const [x, y] of at.slice(1)) {
      if (x === this.x && y === this.y) continue;
      this.text.push(`l${pair(x - this.x, y - this.y)}`);
      [this.x, this.y] = [x, y];
      moved = true;
    }
    if (close) { this.text.push('z'); this.x = NaN; } else if (!moved) this.text.push('h0'); // a round dot
  }

  toString() { return this.text.join(''); }
}

function area(points) {
  let sum = 0;
  for (let i = 0; i < points.length; i++) {
    const [ax, ay] = points[i];
    const [bx, by] = points[(i + 1) % points.length];
    sum += ax * by - bx * ay;
  }
  return sum / 2;
}

/** The outline of a disc or a round-ended stroke, for the places where a line of that width will not do. */
function outlineOf({ from, to, r }) {
  const lean = Math.atan2(to[1] - from[1], to[0] - from[0]);
  const steps = Math.max(6, Math.ceil(Math.PI / (2 * Math.acos(Math.max(0, 1 - 0.002 / r)))));
  const half = (c, start) => Array.from({ length: steps + 1 }, (_, k) => {
    const a = start + (Math.PI * k) / steps;
    return [c[0] + r * Math.cos(a), c[1] + r * Math.sin(a)];
  });
  return [...half(to, lean - Math.PI / 2), ...half(from, lean + Math.PI / 2)];
}

const boxOfPart = p => {
  const pts = p.poly ?? [p.from, p.to];
  const r = p.r ?? 0;
  return pts.reduce((b, [x, y]) => [Math.min(b[0], x - r), Math.min(b[1], y - r), Math.max(b[2], x + r), Math.max(b[3], y + r)], [Infinity, Infinity, -Infinity, -Infinity]);
};
const join = (a, b) => [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])];
const boxOfAll = parts => parts.map(boxOfPart).reduce(join, [Infinity, Infinity, -Infinity, -Infinity]);
const meet = (a, b) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];

/** Writes shapes as SVG for one viewing side. Masks it needs are collected in `defs`. */
class Pen {
  defs = [];

  constructor(place, frame) { this.place = place; this.frame = frame; }

  mask(inner, base) {
    const id = `m${this.defs.length + 1}`;
    this.defs.push(`<mask id="${id}" maskUnits="userSpaceOnUse" ${this.frame}>${base ?? `<rect ${this.frame} fill="#fff"/>`}${inner}</mask>`);
    return id;
  }

  /** Plain shapes in the colour of the group around them: areas in one path, lines in one path per width. */
  shapes(drawn) {
    const areas = new PathText(this.place);
    const lines = new Map();
    const own = [];
    const fill = (points, hole) => areas.add(area(points) > 0 === !hole ? points : [...points].reverse(), true);
    for (const { parts } of drawn) {
      const solid = parts.filter(p => p.dark !== false);
      if (solid.length === parts.length) {
        for (const p of parts) {
          if (p.poly) fill(p.poly, false);
          else if (p.r > 0) {
            const width = um(2 * p.r);
            if (!lines.has(width)) lines.set(width, new PathText(this.place));
            lines.get(width).add([p.from, p.to], false);
          }
        }
      } else if (solid.length === 1) {
        // Turning the other way, the inner area takes back what this flash added and nothing under it.
        for (const p of parts) fill(p.poly ?? outlineOf(p), p.dark === false);
      } else {
        const cut = this.mask(`<g fill="#000" stroke="#000" stroke-linecap="round" stroke-linejoin="round">${this.shapes([{ parts: parts.filter(p => p.dark === false).map(p => ({ ...p, dark: true })) }])}</g>`);
        own.push(`<g mask="url(#${cut})">${this.shapes([{ parts: solid }])}</g>`);
      }
    }
    const out = [];
    const d = areas.toString();
    if (d) out.push(`<path stroke="none" d="${d}"/>`);
    for (const [width, path] of [...lines].sort((a, b) => a[0] - b[0])) out.push(`<path fill="none" stroke-width="${short(width)}" d="${path}"/>`);
    return out.join('') + own.join('');
  }

  /** A layer in its drawing order: what is drawn clear takes away what was drawn before it. */
  layer(drawn) {
    let base = '';
    let dark = [];
    let clear = [];
    const render = () => {
      const body = base + this.shapes(dark);
      if (!clear.length) return body;
      const cut = this.mask(`<g fill="#000" stroke="#000" stroke-linecap="round" stroke-linejoin="round">${this.shapes(clear)}</g>`);
      return `<g mask="url(#${cut})">${body}</g>`;
    };
    for (const shape of drawn) {
      const box = boxOfAll(shape.parts);
      if (!shape.dark) { clear.push({ ...shape, box }); continue; }
      // Only what is drawn over a cleared place has to wait for the cut: one mask then serves many clears.
      if (clear.some(c => meet(c.box, box))) { base = render(); dark = []; clear = []; }
      dark.push(shape);
    }
    return render();
  }
}

/** The outline's lines joined end to end: `{ loops, open }`, `open` counting the chains that do not close. */
function chain(segments) {
  const key = (x, y) => `${Math.floor(x / JOIN_MM)},${Math.floor(y / JOIN_MM)}`;
  const ends = new Map();
  segments.forEach((s, i) => [s.from, s.to].forEach((p, e) => {
    const k = key(...p);
    if (!ends.has(k)) ends.set(k, []);
    ends.get(k).push([i, e, p]);
  }));
  const used = new Uint8Array(segments.length);
  const next = p => {
    const [cx, cy] = [Math.floor(p[0] / JOIN_MM), Math.floor(p[1] / JOIN_MM)];
    let best = null;
    for (let dx = -1; dx <= 1; dx++) for (let dy = -1; dy <= 1; dy++) {
      for (const [i, e, q] of ends.get(`${cx + dx},${cy + dy}`) ?? []) {
        const d = Math.hypot(q[0] - p[0], q[1] - p[1]);
        if (!used[i] && d <= JOIN_MM && (!best || d < best.d)) best = { i, e, d };
      }
    }
    return best;
  };
  const loops = [];
  let open = 0;
  for (let i = 0; i < segments.length; i++) {
    if (used[i]) continue;
    used[i] = 1;
    const points = [segments[i].from, segments[i].to];
    const closed = () => points.length > 3 && Math.hypot(points[0][0] - points.at(-1)[0], points[0][1] - points.at(-1)[1]) <= JOIN_MM;
    while (!closed()) {
      const hit = next(points.at(-1));
      if (!hit) break;
      used[hit.i] = 1;
      points.push(hit.e === 0 ? segments[hit.i].to : segments[hit.i].from);
    }
    if (closed()) loops.push(points.slice(0, -1)); else open++;
  }
  return { loops, open };
}

function inside([x, y], loop) {
  let odd = false;
  for (let i = 0, j = loop.length - 1; i < loop.length; j = i++) {
    const [ax, ay] = loop[i];
    const [bx, by] = loop[j];
    if (ay > y !== by > y && x < ((bx - ax) * (y - ay)) / (by - ay) + ax) odd = !odd;
  }
  return odd;
}

/** The board's shape: its box, and its edge with the openings turning the other way round. */
function boardShape(layer, copperBox, warnings) {
  const segments = layer.flatMap(s => (s.dark ? s.parts : [])).filter(p => !p.poly && (p.from[0] !== p.to[0] || p.from[1] !== p.to[1]));
  const { loops, open } = chain(segments);
  const around = segments.length ? boxOfAll(segments.map(s => ({ ...s, r: 0 }))) : copperBox;
  const box = boxOfAll(loops.map(poly => ({ poly })));
  if (box.some((v, k) => !(Math.abs(v - around[k]) <= JOIN_MM))) {
    warnings.push({
      code: 'outline-open',
      message: segments.length ? 'the board outline does not close, so the board is drawn as the box around it' : 'the pack has no board outline, so the board is drawn as the box around its copper',
    });
    return { box: around, loops: [[[around[0], around[1]], [around[2], around[1]], [around[2], around[3]], [around[0], around[3]]]] };
  }
  if (open) warnings.push({ code: 'outline-loose', message: `${open} loose line(s) on the outline layer, such as a V-cut, are not drawn as an edge of the board` });
  return {
    box,
    loops: loops.map((loop, i) => {
      const depth = loops.filter((other, k) => k !== i && inside(loop[0], other)).length;
      return area(loop) > 0 === (depth % 2 === 0) ? loop : [...loop].reverse();
    }),
  };
}

const isNumber = v => typeof v === 'number' && Number.isFinite(v);

/** Parts from the board snapshot: the editor's own boxes when it has them, else the box around the pads. */
function snapshotParts(snapshot, padBox) {
  const unit = snapshot.coordUnit;
  const pads = Map.groupBy(snapshotPads(snapshot), p => p.ref);
  const parts = new Map();
  for (const [ref, p] of Object.entries(snapshot.placements ?? {})) {
    const at = [finiteNumber(p?.xMm) ?? toMm(p?.x, unit), finiteNumber(p?.yMm) ?? toMm(p?.y, unit)];
    if (at.includes(null)) continue;
    const own = (pads.get(ref) ?? []).map(q => ({ number: q.name.slice(ref.length + 1), at: [q.xMm, q.yMm], net: q.net ?? null }));
    const box = p.box ? [p.box.minXMm, p.box.minYMm, p.box.maxXMm, p.box.maxYMm] : [];
    const marked = box.length > 0 && box.every(isNumber);
    parts.set(ref, {
      at,
      rotation: finiteNumber(p.rotation),
      side: normalizeSide(p.side ?? p.layer) === 'B' ? 'bottom' : 'top',
      ...(p.footprint ? { footprint: String(p.footprint) } : {}),
      box: marked ? box : padBox(own),
      boxFrom: marked ? 'editor' : 'pads',
      pads: own,
    });
  }
  return parts;
}

/** Parts from the flying probe file JLCEDA puts into the Gerber ZIP. Null when it is not one. */
function probeParts(text) {
  let doc;
  try { doc = JSON.parse(text); } catch { return null; }
  const scale = doc?.lengthUnit === 'mil' ? 0.0254 : doc?.lengthUnit === 'mm' ? 1 : null;
  const table = t => (Array.isArray(t?.fields) && Array.isArray(t?.rows) ? t.rows.map(r => Object.fromEntries(t.fields.map((f, i) => [f, r[i]]))) : null);
  const [components, pins] = [table(doc?.components), table(doc?.pins)];
  if (!scale || !components || !pins) return null;
  const onNet = new Map();
  for (const p of pins) onNet.set(p.NET_NAME, (onNet.get(p.NET_NAME) ?? 0) + 1);
  const parts = new Map();
  for (const c of components) {
    if (!isNumber(c.X_COORDINATE) || !isNumber(c.Y_COORDINATE)) return null;
    parts.set(c.COMPONENT_NAME, { at: [c.X_COORDINATE * scale, c.Y_COORDINATE * scale], rotation: isNumber(c.ANGLE) ? c.ANGLE : null, side: c.LAYER === 'B' ? 'bottom' : 'top', boxFrom: 'pads', pads: [] });
  }
  for (const p of pins) {
    const cut = String(p.PIN_NAME).lastIndexOf('_');
    const part = parts.get(String(p.PIN_NAME).slice(0, cut));
    if (!part || ![p.PIN_X, p.PIN_Y, p.PAD_SIZEX, p.PAD_SIZEY].every(isNumber)) continue;
    const at = [p.PIN_X * scale, p.PIN_Y * scale];
    // A pad on no net gets a made-up one of its own.
    const loose = /^NET_\d+$/.test(p.NET_NAME) && onNet.get(p.NET_NAME) === 1;
    part.pads.push({ number: String(p.PIN_NAME).slice(cut + 1), at, net: loose ? null : p.NET_NAME || null });
    const turn = ((p.PAD_ANGLE || 0) * Math.PI) / 180;
    const [w, h] = [(p.PAD_SIZEX * scale) / 2, (p.PAD_SIZEY * scale) / 2];
    const [rx, ry] = [Math.abs(w * Math.cos(turn)) + Math.abs(h * Math.sin(turn)), Math.abs(w * Math.sin(turn)) + Math.abs(h * Math.cos(turn))];
    part.box = join(part.box ?? [Infinity, Infinity, -Infinity, -Infinity], [at[0] - rx, at[1] - ry, at[0] + rx, at[1] + ry]);
  }
  return parts;
}

/** Why the snapshot cannot be of the same board version as the pack, or null. */
function mismatch(fromSnapshot, fromPack, snapshot, board) {
  const o = parseSnapshotOutline(snapshot.boardOutline, snapshot.coordUnit);
  if (o) {
    const [w, h] = [board.box[2] - board.box[0], board.box[3] - board.box[1]];
    if (Math.abs(o.widthMm - w) > 0.05 || Math.abs(o.heightMm - h) > 0.05) return `the board is ${mm(w)} x ${mm(h)} mm in the files and ${mm(o.widthMm)} x ${mm(o.heightMm)} mm in the snapshot`;
  }
  if (!fromPack) return null;
  // The probe file leaves out parts without pads, so only the parts it has are compared.
  for (const [ref, p] of fromPack) {
    const q = fromSnapshot.get(ref);
    if (!q) return `${ref} is in the files and not in the snapshot`;
    if (p.side !== q.side || Math.hypot(p.at[0] - q.at[0], p.at[1] - q.at[1]) > 0.05) return `${ref} sits somewhere else in the snapshot`;
  }
  const missing = [...fromSnapshot].find(([ref, p]) => p.pads.length && !fromPack.has(ref));
  return missing ? `${missing[0]} is in the snapshot and not in the files` : null;
}

const escape = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);

/**
 * Draw a pack read by inspectPack. `maskColor` and `finish` are names from the tables above, `sources`
 * is what exportsRead gives for the pack. Returns `{ files: Map<name, text>, board }`, `board` being what board.json holds.
 */
export function drawBoard(pack, { snapshot = null, maskColor = null, finish = null, sources = [] } = {}) {
  const warnings = [];
  const read = source => {
    try { return readLayer(source); } catch (err) {
      if (err instanceof CopperUnsupported) throw new DrawUnsupported(`the files could not be drawn: ${err.message}`);
      throw err;
    }
  };
  const byRole = new Map();
  const inner = [];
  for (const source of pack.layerSources) {
    if (source.role === 'inner_copper') { inner.push({ index: source.copperIndex, file: source.file, drawn: read(source) }); continue; }
    if (!LAYERS.some(l => l.role === source.role)) continue;
    if (byRole.has(source.role)) throw new DrawUnsupported(`two files claim to be the ${source.role.replace('_', ' ')} layer: ${byRole.get(source.role).file} and ${source.file}`);
    byRole.set(source.role, { file: source.file, drawn: read(source) });
  }
  inner.sort((a, b) => b.index - a.index);
  const drawnOf = role => byRole.get(role)?.drawn ?? [];
  const copper = [...drawnOf('top_copper'), ...drawnOf('bottom_copper'), ...inner.flatMap(l => l.drawn)];
  if (!copper.length) throw new DrawUnsupported('the pack has no copper, so there is no board to draw');
  const board = boardShape(drawnOf('board_outline'), boxOfAll(copper.flatMap(s => s.parts)), warnings);
  for (const [role, name] of [['top_copper', 'top copper'], ['bottom_copper', 'bottom copper'], ['top_soldermask', 'top solder mask'], ['bottom_soldermask', 'bottom solder mask']]) {
    if (!byRole.has(role)) warnings.push({ code: 'layer-missing', message: `the pack has no ${name} file` });
  }

  // JLCEDA lists every via in two files; one hole each. A hole is a via when a via file lists it.
  const drills = new Map();
  for (const d of pack.drills) {
    for (const h of [...d.holes.map(h => ({ from: [h.xMm, h.yMm], to: [h.xMm, h.yMm], d: h.diameterMm })), ...d.slots.map(s => ({ from: [s.x1Mm, s.y1Mm], to: [s.x2Mm, s.y2Mm], d: s.diameterMm }))]) {
      if (!(h.d > 0)) throw new DrawUnsupported(`${d.file} has a hole without a tool size`);
      const k = [...h.from, ...h.to].map(um).join();
      const known = drills.get(k);
      drills.set(k, { from: h.from, to: h.to, r: Math.max(known?.r ?? 0, h.d / 2), via: known?.via || d.drillRole === 'via' });
    }
  }
  const holes = [...drills.values()];
  const shape = h => ({ dark: true, parts: [{ from: h.from, to: h.to, r: h.r }] });

  // Pads with a hole have a colour of their own in the editor.
  const cell = v => Math.round(v / SAME_PLACE_MM);
  const drilled = new Set(holes.flatMap(h => {
    const [x, y] = [cell((h.from[0] + h.to[0]) / 2), cell((h.from[1] + h.to[1]) / 2)];
    return [-1, 0, 1].flatMap(dx => [-1, 0, 1].map(dy => `${x + dx},${y + dy}`));
  }));
  const padsAround = [...drawnOf('top_copper'), ...drawnOf('bottom_copper')].filter(s => s.dark && s.at && drilled.has(`${cell(s.at[0])},${cell(s.at[1])}`));

  // Parts.
  const flashes = [...drawnOf('top_copper'), ...drawnOf('bottom_copper')].filter(s => s.at);
  const flashAt = new Map(flashes.map(s => [`${cell(s.at[0])},${cell(s.at[1])}`, s]));
  const padBox = pads => {
    if (!pads.length) return null;
    return pads.map(q => {
      const [x, y] = q.at.map(cell);
      for (let dx = -1; dx <= 1; dx++) for (let dy = -1; dy <= 1; dy++) {
        const s = flashAt.get(`${x + dx},${y + dy}`);
        if (s) return boxOfAll(s.parts);
      }
      return [...q.at, ...q.at];
    }).reduce(join);
  };
  const fromPack = pack.probeText ? probeParts(pack.probeText) : null;
  const fromSnapshot = snapshot ? snapshotParts(snapshot, padBox) : null;
  if (fromSnapshot) {
    const why = mismatch(fromSnapshot, fromPack, snapshot, board);
    if (why) throw new DrawUnsupported(`the board snapshot and the Gerber files are of different versions of the board: ${why}. Export both again from the same project`);
  }
  const parts = fromSnapshot ?? fromPack ?? new Map();
  if (!parts.size) warnings.push({ code: 'parts-unknown', message: 'neither the pack nor a snapshot says where the parts are, so none can be pointed at' });

  const [x0, y0, x1, y1] = board.box;
  const [width, height] = [mm(x1 - x0), mm(y1 - y0)];
  const fromTop = ([x, y]) => [um(x - x0), um(y1 - y)];
  const fromBottom = ([x, y]) => [um(x1 - x), um(y1 - y)];
  const boxFromTop = b => [mm(b[0] - x0), mm(y1 - b[3]), mm(b[2] - b[0]), mm(b[3] - b[1])];

  // Layer colours: the project's own when the snapshot has them.
  const projectColor = new Map((Array.isArray(snapshot?.layers) ? snapshot.layers : []).filter(l => /^#[0-9a-f]{6}$/i.test(l?.color)).map(l => [l.id, l.color.toLowerCase()]));
  const at = LAYERS.findIndex(l => l.role === 'top_copper');
  const layers = [
    ...LAYERS.slice(0, at),
    ...inner.map((l, i) => ({ key: `inner-${inner.length - i}`, role: 'inner_copper', id: FIRST_INNER_ID + inner.length - i - 1, color: INNER_COLORS[(inner.length - i - 1) % INNER_COLORS.length], side: 'inner', shown: true, file: l.file, drawn: l.drawn })),
    ...LAYERS.slice(at),
  ].map(l => ({ ...l, color: projectColor.get(l.id) ?? l.color, file: l.file ?? byRole.get(l.role)?.file ?? null, drawn: l.drawn ?? (l.role === 'pads' ? padsAround : l.role === 'holes' ? holes.map(shape) : drawnOf(l.role)) }))
    .filter(l => l.drawn.length);

  // 1. The editor's view. Silkscreen and connectors may reach over the edge, so the picture is as large as they need.
  const all = boxFromTop(layers.flatMap(l => l.drawn).map(s => boxOfAll(s.parts)).reduce(join, board.box));
  const view = [Math.floor(Math.min(0, all[0]) - VIEW_MARGIN_MM), Math.floor(Math.min(0, all[1]) - VIEW_MARGIN_MM)];
  view.push(Math.ceil(Math.max(width, all[0] + all[2]) + VIEW_MARGIN_MM) - view[0], Math.ceil(Math.max(height, all[1] + all[3]) + VIEW_MARGIN_MM) - view[1]);
  const viewFrame = `x="${view[0]}" y="${view[1]}" width="${view[2]}" height="${view[3]}"`;
  const pcbPen = new Pen(fromTop, viewFrame);
  const groups = layers.map(l => `<g class="layer layer-${l.key}" fill="${l.color}" stroke="${l.color}"${l.opacity ? ` opacity="${l.opacity}"` : ''}${l.shown ? '' : ' display="none"'}>${pcbPen.layer(l.drawn)}</g>`);
  const listed = [...parts].sort(([a], [b]) => a.localeCompare(b, 'en', { numeric: true })).map(([ref, p]) => {
    const [x, y] = [mm(p.at[0] - x0), mm(y1 - p.at[1])];
    return [ref, {
      side: p.side, x, y, rotation: p.rotation === null ? null : ((p.rotation % 360) + 360) % 360,
      ...(p.footprint ? { footprint: p.footprint } : {}),
      box: p.box ? boxFromTop(p.box) : null,
      ...(p.box ? { boxFrom: p.boxFrom } : {}),
      pads: p.pads.map(q => ({ number: q.number, x: mm(q.at[0] - x0), y: mm(y1 - q.at[1]), net: q.net })),
    }];
  });
  // Named the way the editor names parts in its schematic SVG, so one viewer finds the parts in both.
  const marks = side => listed.filter(([, p]) => p.box && (!side || p.side === side)).map(([ref, p]) => {
    const x = side === 'bottom' ? mm(width - p.box[0] - p.box[2]) : p.box[0];
    return `<g c_partid="part" class="part part-${p.side}"><text display="none">${escape(ref)}</text><rect x="${x}" y="${p.box[1]}" width="${p.box[2]}" height="${p.box[3]}" fill="none"/></g>`;
  }).join('');
  const svg = (box, w, h, pen, body) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${box}" width="${w}mm" height="${h}mm">${pen.defs.length ? `<defs>${pen.defs.join('')}</defs>` : ''}${body}</svg>\n`;
  const round = 'stroke-linecap="round" stroke-linejoin="round"';
  const files = new Map();
  // Dark where the board is and nowhere else, so a part that reaches over the edge can be seen to.
  const base = new PathText(pcbPen.place);
  for (const loop of board.loops) base.add(loop, true);
  files.set('pcb.svg', svg(view.join(' '), view[2], view[3], pcbPen, `<path class="background" fill="${BACKGROUND}" d="${base}"/><g ${round}>${groups.join('')}</g><g class="parts">${marks(null)}</g>`));

  // 2. The finished bare board: laminate, copper, the holes of covered vias, the mask over them, silkscreen, open holes.
  const chosen = maskColor ?? 'green';
  const plating = finish ?? 'gold';
  const boardFrame = `x="0" y="0" width="${width}" height="${height}"`;
  for (const side of ['top', 'bottom']) {
    const pen = new Pen(side === 'top' ? fromTop : fromBottom, boardFrame);
    const edge = new PathText(pen.place);
    for (const loop of board.loops) edge.add(loop, true);
    const openings = drawnOf(`${side}_soldermask`);
    const group = (cls, color, drawn, more = '') => (drawn.length ? `<g class="${cls}" fill="${color}" stroke="${color}"${more}>${pen.layer(drawn)}</g>` : '');
    const covered = openings.length ? ` mask="url(#${pen.mask(`<g fill="#000" stroke="#000" ${round}>${pen.layer(openings)}</g>`)})"` : '';
    pen.defs.push(`<clipPath id="board"><path d="${edge}"/></clipPath>`);
    // Without a mask file nothing says where the copper is bare: draw no mask rather than a closed one.
    const film = byRole.has(`${side}_soldermask`) ? `<g${covered}><path class="mask" fill="${MASK_COLORS[chosen].mask}" fill-opacity="${MASK_OPACITY}" d="${edge}"/>${group('silk', MASK_COLORS[chosen].silk, drawnOf(`${side}_silkscreen`))}</g>` : group('silk', MASK_COLORS[chosen].silk, drawnOf(`${side}_silkscreen`));
    files.set(`board-${side}.svg`, svg(`0 0 ${width} ${height}`, width, height, pen,
      `<g clip-path="url(#board)" ${round}><path class="laminate" fill="${LAMINATE}" d="${edge}"/>${group('copper', FINISH_COLORS[plating], drawnOf(`${side}_copper`))}${group('vias', HOLE, holes.filter(h => h.via).map(shape))}${film}${group('holes', HOLE, holes.filter(h => !h.via).map(shape))}</g><g class="parts">${marks(side)}</g>`));
  }

  return {
    files,
    board: {
      schemaVersion: DRAW_SCHEMA_VERSION,
      unit: 'mm',
      size: { width, height },
      originMm: { x: mm(x0), y: mm(y1) },
      copperLayers: layers.filter(l => /copper$/.test(l.role)).length,
      views: {
        pcb: { file: 'pcb.svg', viewBox: view, mirrored: false },
        top: { file: 'board-top.svg', viewBox: [0, 0, width, height], mirrored: false },
        bottom: { file: 'board-bottom.svg', viewBox: [0, 0, width, height], mirrored: true },
      },
      background: BACKGROUND,
      layers: layers.map(({ key, role, side, color, shown, file }) => ({ key, role, side, color, shown, file })),
      colorsFrom: projectColor.size ? 'project' : 'default',
      appearance: {
        maskColor: chosen, maskColorFrom: maskColor ? 'argument' : 'default',
        finish: plating, finishFrom: finish ? 'argument' : 'default',
        maskColors: MASK_COLORS, finishColors: FINISH_COLORS,
      },
      partsFrom: !parts.size ? null : fromSnapshot ? 'snapshot' : 'probe-file',
      parts: Object.fromEntries(listed),
      sources: sources.map(s => ({ file: path.basename(s.path), sha256: s.sha256 })),
      warnings,
    },
  };
}
