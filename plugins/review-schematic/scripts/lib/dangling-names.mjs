// NextEDA (not an upstream file): names that lead nowhere. A label, port or power symbol joins what carries the
// same name, on this page or another; a name that only one connected piece of the drawing carries joins nothing.
// The netlist cannot show it: a label on a wire that already runs from pin to pin looks like any other net name.
//
// `wiring` is wiring.json as jlceda_export_schematic writes it, coordinates in the units of the drawing:
//   { schemaVersion: 1, pages: [{ name,
//       wires: [{ id, net, line: [x1, y1, x2, y2, ...] }],           four numbers per segment
//       names: [{ id, kind: 'netflag' | 'netport', net, points }],   power symbols and ports
//       links: [{ id, points }],                                     short symbols: their points are one net
//       pins: [{ uid, designator, number, point }],
//       other: [{ id, kind }] }] }                                   symbols whose connections are not in the file

/** Room around the marked wire, so a horizontal one still makes a box and the text next to it shows. */
const MARGIN = 10;
/** Symbols that connect nothing; any other unknown symbol could join names in a way the file does not show. */
const NOT_ELECTRICAL = new Set(['nonElectrical_symbol', 'diffPairsFlag']);

const cornersOf = line => line.flatMap((x, i) => (i % 2 ? [] : [[x, line[i + 1]]]));
const at = ([x, y]) => `${x}/${y}`;

/**
 * The connected pieces of one page: a wire, what is on it, and the wires short symbols join to it. The editor
 * connects a pin or a symbol only where a wire has an end or a corner. Its canvas API merges wires that touch and
 * cuts them at each connection; its source API does not, so what a program drew can look connected and not be:
 * wires that meet end to end stay apart, a pin or symbol on the middle of a segment is not on the wire, and where
 * several wires meet it is on the first of them (measured on 4.1.128 against the netlist, docs/PITFALLS/eda.md).
 */
function piecesOf(page, n) {
  const pieces = [];
  const add = onWire => {
    const piece = { page: n, onWire, names: new Map(), pins: [] };
    pieces.push(piece);
    return piece;
  };
  const parent = page.wires.map((_, i) => i);
  const root = i => (parent[i] === i ? i : root(parent[i]));
  const corners = page.wires.map(w => cornersOf(w.line));
  const wireAt = new Map();
  corners.forEach((points, i) => points.forEach(p => { if (!wireAt.has(at(p))) wireAt.set(at(p), i); }));
  for (const { points } of page.links) {
    const [first, ...others] = points.map(p => wireAt.get(at(p))).filter(i => i !== undefined);
    for (const i of others) parent[root(i)] = root(first);
  }

  const byWire = new Map();
  const pieceOf = i => {
    const key = root(i);
    if (!byWire.has(key)) byWire.set(key, add(true));
    return byWire.get(key);
  };
  const pieceAt = p => (wireAt.has(at(p)) ? pieceOf(wireAt.get(at(p))) : add(false));
  const call = (piece, name, kind, marks) => {
    const own = piece.names.get(name) ?? { kind: 'label', marks: [] };
    if (kind !== 'label') own.kind = kind;
    own.marks.push(...marks);
    piece.names.set(name, own);
  };
  page.wires.forEach((w, i) => { if (w.net) call(pieceOf(i), w.net, 'label', corners[i]); });
  for (const s of page.names) for (const p of s.points) if (s.net) call(pieceAt(p), s.net, s.kind, [p]);
  for (const p of page.pins) pieceAt(p.point).pins.push(p);
  return pieces;
}

/** Why the drawing cannot be what the netlist was made from, or null. */
function disagreement(pieces, model) {
  const netOf = new Map(model.components.flatMap(c => c.pins.map(p => [`${c.uid}/${p.number}`, p.net || ''])));
  let compared = 0;
  for (const piece of pieces) {
    const nets = new Set();
    for (const p of piece.pins) {
      const net = netOf.get(`${p.uid}/${p.number}`);
      if (net === undefined) continue;
      compared++;
      nets.add(net);
      const drawn = [...piece.names.keys()];
      if (piece.onWire ? drawn.length && !drawn.includes(net) : net) {
        return `${p.designator}.${p.number} is on ${net || 'no net'} in the netlist and on ${drawn.join(' / ') || 'no wire'} in the drawing`;
      }
    }
    if (nets.size > 1) return `pins drawn on one wire are on ${[...nets].map(n => n || 'no net').join(' and ')} in the netlist`;
  }
  if (!compared && netOf.size) return 'none of the parts in the netlist is in the drawing';
  return null;
}

/**
 * Names that only one connected piece of the schematic carries: `{ names: [{ name, kind, page, pins, bbox }] }`,
 * `page` being the index in `wiring.pages`. `{ reason }` instead when the drawing cannot answer: judging a part
 * of it would call names dangling whose other end was only not read.
 */
export function danglingNames(wiring, model) {
  if (!wiring) return { reason: 'wiring unavailable' };
  if (wiring.schemaVersion !== 1) return { reason: `wiring format ${wiring.schemaVersion} is not supported` };
  const unknown = [...new Set(wiring.pages.flatMap(p => p.other.map(o => o.kind)).filter(k => !NOT_ELECTRICAL.has(k)))];
  if (unknown.length) return { reason: `the drawing has symbols whose connections are not exported: ${unknown.join(', ')}` };
  const pieces = wiring.pages.flatMap(piecesOf);
  const differs = disagreement(pieces, model);
  if (differs) return { reason: `the drawing and the netlist differ: ${differs}` };

  const carriers = new Map();
  for (const piece of pieces) {
    for (const name of piece.names.keys()) carriers.set(name, [...(carriers.get(name) ?? []), piece]);
  }
  const names = [];
  for (const [name, [piece, ...more]] of carriers) {
    if (more.length) continue;
    const here = new Set(piece.pins.map(p => `${p.uid}/${p.number}`));
    const elsewhere = model.nets.find(n => n.name === name)?.pins.find(p => !here.has(`${p.uid}/${p.pin}`));
    if (elsewhere) {
      return { reason: `the drawing and the netlist differ: ${elsewhere.designator}.${elsewhere.pin} is on ${name} in the netlist and not in the drawing` };
    }
    const { kind, marks } = piece.names.get(name);
    const xs = marks.map(m => m[0]);
    const ys = marks.map(m => m[1]);
    names.push({
      name, kind, page: piece.page, pins: piece.pins,
      bbox: { minX: Math.min(...xs) - MARGIN, minY: Math.min(...ys) - MARGIN, maxX: Math.max(...xs) + MARGIN, maxY: Math.max(...ys) + MARGIN },
    });
  }
  return { names };
}
