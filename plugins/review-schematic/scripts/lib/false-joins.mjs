// NextEDA (not an upstream file): wires, pins and symbols that are drawn touching and that the editor did not
// connect (readDrawing in drawing.mjs says when it does). The picture shows a connection, the netlist has none.
import { boxAround } from './drawing.mjs';

/** Whether (x, y) is on the segment from (x1, y1) to (x2, y2), its ends included. */
function onSegment(x, y, x1, y1, x2, y2) {
  if (x < Math.min(x1, x2) || x > Math.max(x1, x2) || y < Math.min(y1, y2) || y > Math.max(y1, y2)) return false;
  return Math.abs((x - x1) * (y2 - y1) - (y - y1) * (x2 - x1)) <= 1e-6 * Math.max(1, Math.hypot(x2 - x1, y2 - y1));
}
const passes = ({ lines, box }, [x, y]) => x >= box.minX && x <= box.maxX && y >= box.minY && y <= box.maxY && lines.some(line => {
  for (let i = 0; i < line.length; i += 4) if (onSegment(x, y, line[i], line[i + 1], line[i + 2], line[i + 3])) return true;
  return false;
});

const isBare = piece => !piece.pins.length && !piece.names.size;
/** How many different nets the pieces are; one without a name is a net of its own. */
const netsOf = pieces => new Set(pieces.map(piece => piece.net || piece)).size;

/** Groups of pieces that touch each other, directly or through others. */
function groupsOf(places) {
  const groups = new Map();
  for (const { pieces } of places) {
    const merged = new Set(pieces.flatMap(piece => [...(groups.get(piece) ?? [piece])]));
    for (const piece of merged) groups.set(piece, merged);
  }
  return groups;
}

/**
 * Places where pieces touch although the netlist does not join them: `[{ page, sides: [{ net, pins }], bbox }]`,
 * `net` empty for what is on no net. Not reported: two wires that merely cross, which is how unconnected wires are
 * drawn; a pin marked as not connected; a piece of wire with nothing on it that leads nowhere.
 */
export function falseJoins(pieces, model) {
  const pinOf = new Map(model.components.flatMap(c => c.pins.map(p => [`${c.uid}/${p.number}`, p])));
  const byPage = new Map();
  for (const piece of pieces) {
    const pins = piece.pins.map(p => pinOf.get(`${p.uid}/${p.number}`));
    if (!piece.onWire && pins.length && pins.every(p => p?.noConnect)) continue;
    const net = pins.find(p => p?.net)?.net || [...piece.names.keys()][0] || '';
    if (!byPage.has(piece.page)) byPage.set(piece.page, []);
    byPage.get(piece.page).push({ ...piece, net, box: boxAround(piece.points) });
  }

  let places = [];
  for (const here of byPage.values()) {
    const owners = new Map();
    for (const piece of here) {
      for (const point of piece.points) {
        const key = point.join('/');
        if (!owners.has(key)) owners.set(key, { point, own: new Set() });
        owners.get(key).own.add(piece);
      }
    }
    for (const { point, own } of owners.values()) {
      places.push({ point, pieces: here.filter(piece => own.has(piece) || passes(piece, point)) });
    }
  }
  places = places.filter(place => netsOf(place.pieces) > 1);

  // Bare wire matters only between two nets, and only the part of it that leads from one to the other.
  const groups = groupsOf(places);
  places = places.filter(place => netsOf([...groups.get(place.pieces[0])].filter(piece => !isBare(piece))) > 1);
  for (;;) {
    const meets = new Map();
    for (const place of places) for (const piece of place.pieces) meets.set(piece, new Set([...(meets.get(piece) ?? []), ...place.pieces]));
    const ends = new Set([...meets].filter(([piece, met]) => isBare(piece) && met.size < 3).map(([piece]) => piece));
    if (!ends.size) break;
    places = places.map(place => ({ ...place, pieces: place.pieces.filter(piece => !ends.has(piece)) })).filter(place => netsOf(place.pieces) > 1);
  }

  // Wires that run along each other touch at both ends of the stretch: one finding for the same pieces.
  const joins = new Map();
  const numbers = new Map();
  for (const { point, pieces: here } of places) {
    const key = here.map(piece => numbers.get(piece) ?? numbers.set(piece, numbers.size).get(piece)).join('/');
    if (!joins.has(key)) joins.set(key, { here, points: [] });
    joins.get(key).points.push(point);
  }
  return [...joins.values()].map(({ here, points }) =>
    ({ page: here[0].page, sides: here.map(({ net, pins }) => ({ net, pins })), bbox: boxAround(points) }));
}
