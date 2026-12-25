// Where a trace runs over no reference copper, how far that goes on, and how much of the signal's edge it takes.

/** The fastest edge a transmitter may have at each USB 2.0 speed (USB 2.0 specification, section 7.3.2). */
export const SIGNAL_SPEEDS = {
  'usb-low-speed': { label: 'USB low speed, 1.5 Mbit/s', fastestEdgePs: 75_000, table: 'Table 7-10' },
  'usb-full-speed': { label: 'USB full speed, 12 Mbit/s', fastestEdgePs: 4_000, table: 'Table 7-9' },
  'usb-high-speed': { label: 'USB high speed, 480 Mbit/s', fastestEdgePs: 500, table: 'Table 7-8', alwaysP0: true },
};
/** From this share of the edge on, a gap under a low- or full-speed trace is P1 instead of P2 (decided 2026-12-25). */
export const EDGE_SHARE_LIMIT = 0.1;
/** A gap shorter than this is a trace grazing the rim of a void: 0.7 ps there and back on FR-4, 0.14% of a high-speed edge. */
const SHORTEST_GAP_MM = 0.05;
/** Gaps no farther apart than this are one place on the board, whichever trace they are under. */
const SAME_PLACE_MM = 2;
/** Ends of traces this close are joined. */
const JOINT_MM = 0.01;
const LIGHT_MM_PER_PS = 0.299792458;

const distance = (a, b) => Math.hypot(a.x - b.x, a.y - b.y);

/**
 * The speed a net rule states, as far as it counts: `{ speed, source }`, or `{ reason }` when there is none that does.
 * A speed lowers the severity, so it has to say where it was read.
 */
export function statedSpeed(rule) {
  const stated = rule?.speed;
  if (stated == null) return { reason: 'the constraints give no signal speed' };
  const speed = Object.hasOwn(SIGNAL_SPEEDS, stated.name ?? '') ? SIGNAL_SPEEDS[stated.name] : null;
  if (!speed) return { reason: `the constraints give the speed ${JSON.stringify(stated.name ?? null)}, which is none of ${Object.keys(SIGNAL_SPEEDS).join(', ')}` };
  const document = typeof stated.source?.document === 'string' ? stated.source.document.trim() : '';
  const page = stated.source?.page;
  if (!document || !Number.isInteger(page) || page < 1) {
    return { reason: `the constraints give ${speed.label} without the document and page it was read from` };
  }
  return { speed, source: `${document}, page ${page}` };
}

/** How long a signal takes over `lengthMm` and back, at most: as slow as if the board surrounded the trace. */
export const roundTripPs = (lengthMm, dielectricConstant) => (2 * lengthMm * Math.sqrt(dielectricConstant)) / LIGHT_MM_PER_PS;

export function severityOf(stated, edgeShare) {
  if (!stated.speed || stated.speed.alwaysP0) return 'P0';
  return edgeShare < EDGE_SHARE_LIMIT ? 'P2' : 'P1';
}

/** The parts of a trace over no copper, cut wherever another trace of the net joins it. */
function bareParts(trace, outlines, joints, isCovered) {
  const start = { x: trace.x1Mm, y: trace.y1Mm };
  const dx = trace.x2Mm - trace.x1Mm;
  const dy = trace.y2Mm - trace.y1Mm;
  const length = Math.hypot(dx, dy);
  if (length < 1e-6) return [];
  const at = u => ({ x: start.x + dx * u, y: start.y + dy * u });
  const box = {
    minX: Math.min(trace.x1Mm, trace.x2Mm), maxX: Math.max(trace.x1Mm, trace.x2Mm),
    minY: Math.min(trace.y1Mm, trace.y2Mm), maxY: Math.max(trace.y1Mm, trace.y2Mm),
  };
  const cuts = [0, 1];
  for (const { points, bounds } of outlines) {
    if (bounds.minX > box.maxX || bounds.maxX < box.minX || bounds.minY > box.maxY || bounds.maxY < box.minY) continue;
    points.forEach((a, i) => {
      const b = points[(i + 1) % points.length];
      const ex = b.x - a.x;
      const ey = b.y - a.y;
      const cross = dx * ey - dy * ex;
      if (Math.abs(cross) < 1e-12) return; // Along the trace: the edges next to it cut at its ends.
      const u = ((a.x - start.x) * ey - (a.y - start.y) * ex) / cross;
      const v = ((a.x - start.x) * dy - (a.y - start.y) * dx) / cross;
      if (u > 0 && u < 1 && v >= 0 && v <= 1) cuts.push(u);
    });
  }
  for (const joint of joints) {
    const u = ((joint.x - start.x) * dx + (joint.y - start.y) * dy) / (length * length);
    if (u > 0 && u < 1 && distance(at(u), joint) <= JOINT_MM) cuts.push(u);
  }
  cuts.sort((a, b) => a - b);
  const parts = [];
  for (let i = 1; i < cuts.length; i++) {
    const [from, to] = [cuts[i - 1], cuts[i]];
    const middle = at((from + to) / 2);
    if ((to - from) * length > 1e-6 && !isCovered(middle.x, middle.y)) {
      parts.push({ a: at(from), b: at(to), middle, lengthMm: (to - from) * length });
    }
  }
  return parts;
}

/** Parts that touch, end to end, with the longest way through them. */
function runsOf(parts) {
  const nodes = [];
  const nodeAt = point => {
    let found = nodes.find(node => distance(node.point, point) <= JOINT_MM);
    if (!found) nodes.push((found = { point, parts: [] }));
    return found;
  };
  for (const part of parts) {
    part.ends = [nodeAt(part.a), nodeAt(part.b)];
    for (const node of part.ends) node.parts.push(part);
  }
  /** Every node reached from `first`, with its way there; the farthest last. */
  const reach = first => {
    const seen = new Map([[first, 0]]);
    for (const node of seen.keys()) {
      for (const part of node.parts) {
        const next = part.ends[0] === node ? part.ends[1] : part.ends[0];
        if (!seen.has(next)) seen.set(next, seen.get(node) + part.lengthMm);
      }
    }
    return [...seen].sort((a, b) => a[1] - b[1]);
  };
  const runs = [];
  const left = new Set(nodes);
  for (const node of nodes) {
    if (!left.has(node)) continue;
    const reached = reach(node);
    for (const [member] of reached) left.delete(member);
    const own = [...new Set(reached.flatMap(([member]) => member.parts))];
    const totalMm = own.reduce((sum, part) => sum + part.lengthMm, 0);
    // With a loop there is more than one way through; the whole of it is never too short.
    const longestMm = own.length === reached.length - 1 ? reach(reached.at(-1)[0]).at(-1)[1] : totalMm;
    if (totalMm < SHORTEST_GAP_MM) continue;
    const { middle } = own.reduce((a, b) => (b.lengthMm > a.lengthMm ? b : a));
    runs.push({ points: reached.map(([member]) => member.point), layers: [...new Set(own.map(part => part.layer))], middle, longestMm, totalMm });
  }
  return runs;
}

/**
 * The places where traces of `nets` run over no reference copper. `referenceOf(trace)` gives the reference layer of a
 * trace, `outlinesOf(layer)` the outlines of its copper and of the voids in it (`{ points, bounds }`), and
 * `isCovered(layer, x, y, net)` whether there is copper at a point.
 * `[{ gaps: [{ net, longestMm, totalMm, middle }], layers, box }]`, one gap per net.
 */
export function planeGaps({ traces, nets, referenceOf, outlinesOf, isCovered }) {
  const runs = [];
  for (const net of nets) {
    const own = traces.filter(trace => trace.net === net);
    const joints = own.flatMap(t => [{ x: t.x1Mm, y: t.y1Mm }, { x: t.x2Mm, y: t.y2Mm }]);
    const parts = own.flatMap(trace => {
      const layer = referenceOf(trace);
      return layer ? bareParts(trace, outlinesOf(layer), joints, (x, y) => isCovered(layer, x, y, net)).map(part => ({ ...part, layer })) : [];
    });
    runs.push(...runsOf(parts).map(run => ({ ...run, net })));
  }
  const places = [];
  for (const run of runs) {
    const near = places.filter(place => place.some(other => other.points.some(a => run.points.some(b => distance(a, b) <= SAME_PLACE_MM))));
    for (const place of near) places.splice(places.indexOf(place), 1);
    places.push([...near.flat(), run]);
  }
  return places.map(place => {
    const points = place.flatMap(run => run.points);
    const xs = points.map(p => p.x);
    const ys = points.map(p => p.y);
    const gaps = [...new Set(place.map(run => run.net))].sort().map(net => {
      const own = place.filter(run => run.net === net);
      const longest = own.reduce((a, b) => (b.longestMm > a.longestMm ? b : a));
      return { net, longestMm: longest.longestMm, totalMm: own.reduce((sum, run) => sum + run.totalMm, 0), middle: longest.middle };
    });
    return {
      gaps, layers: [...new Set(place.flatMap(run => run.layers))].sort(),
      box: { minX: Math.min(...xs), minY: Math.min(...ys), maxX: Math.max(...xs), maxY: Math.max(...ys) },
    };
  });
}
