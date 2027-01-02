// Offline JLCPCB DFM pre-check engine (DFM-001 through DFM-010) for Gerber and Excellon files.
// Reads manufacturing limits from the bundled jlcpcb-dfm-limits.json (synced byte-for-byte with
// plugins/pack-stackup-jlcpcb/jlcpcb-dfm-limits.json) or an optional limitsPath / limits override.
// Local pre-check only: does not replace JLCPCB CAM engineering review.
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseGerber } from './gerber.mjs';
import { CopperUnsupported, readLayer } from './copper.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const BUNDLED_LIMITS_PATH = path.join(HERE, 'jlcpcb-dfm-limits.json');
export const DFM_DISCLAIMER =
  '本地预检，不能代替板厂审单。Local DFM pre-check does not replace JLCPCB CAM engineering review.';

const EPS = 1e-6; // 1 nm tolerance so exact boundary (measured == limit) passes
const TOUCH_EPS = 1e-4; // 0.1 um threshold for touching copper primitives
const SAME_HOLE_POS_MM = 0.02;
const SAME_HOLE_DIAM_MM = 0.02;
const VALID_COLORS = new Set(['green', 'red', 'yellow', 'blue', 'purple', 'black', 'white']);
const VALID_FINISHES = new Set(['hasl', 'leadfree_hasl', 'enig', 'osp']);
const VALID_EDGES = new Set(['routed', 'vcut']);

const round4 = v => Number(v.toFixed(4));
const round3 = v => Number(v.toFixed(3));

// ---------------------------------------------------------------------------
// Limits loading, validation, fingerprinting, and staleness detection
// ---------------------------------------------------------------------------

function validateLimitsDoc(doc) {
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) {
    throw new Error('DFM limits must be a JSON object');
  }
  if (doc.schemaVersion !== 1) throw new Error(`unsupported DFM limits schemaVersion: ${doc.schemaVersion}`);
  if (typeof doc.packId !== 'string' || !doc.packId) throw new Error('DFM limits missing packId');
  if (typeof doc.packVersion !== 'string' || !doc.packVersion) throw new Error('DFM limits missing packVersion');
  if (!doc.rules || typeof doc.rules !== 'object') throw new Error('DFM limits missing rules');
  const required = [
    'traceWidth', 'traceSpacing', 'drillSize', 'annularRing', 'holeToCopper',
    'holeToHole', 'outlineClearance', 'silkscreenOnPad', 'silkscreenWidth', 'solderMaskBridge',
  ];
  for (const key of required) {
    if (!doc.rules[key] || typeof doc.rules[key] !== 'object') {
      throw new Error(`DFM limits missing rules.${key}`);
    }
  }
  return doc;
}

/** Load bundled or overridden DFM limits with exact SHA-256 fingerprint. */
export function loadDfmLimits({ limitsPath = null, limits = null } = {}) {
  if (limitsPath && limits) {
    throw new Error('specify only one of limitsPath or limits');
  }
  if (limits !== null && limits !== undefined) {
    const doc = validateLimitsDoc(limits);
    const raw = Buffer.from(JSON.stringify(doc), 'utf8');
    return {
      doc,
      limitsSha256: crypto.createHash('sha256').update(raw).digest('hex'),
      limitsSource: 'inline',
      limitsFilePath: null,
    };
  }
  const filePath = limitsPath ?? BUNDLED_LIMITS_PATH;
  const raw = fs.readFileSync(filePath);
  const doc = validateLimitsDoc(JSON.parse(raw.toString('utf8')));
  return {
    doc,
    limitsSha256: crypto.createHash('sha256').update(raw).digest('hex'),
    limitsSource: limitsPath ? 'file' : 'bundled',
    limitsFilePath: filePath,
  };
}

/**
 * Check whether a prior DFM check result is stale relative to a newer limits pack or reviewBy date.
 */
export function checkDfmStaleness(priorReport, currentLimitsInput = {}, { today = null } = {}) {
  const current = currentLimitsInput?.doc && currentLimitsInput?.limitsSha256
    ? currentLimitsInput
    : currentLimitsInput?.rules
      ? loadDfmLimits({ limits: currentLimitsInput })
      : loadDfmLimits(currentLimitsInput);
  const reasons = [];
  if (!priorReport || typeof priorReport !== 'object') {
    reasons.push('prior report is missing or invalid');
  } else {
    if (priorReport.packId !== current.doc.packId) {
      reasons.push(`packId changed (${priorReport.packId ?? 'none'} -> ${current.doc.packId})`);
    }
    if (priorReport.packVersion !== current.doc.packVersion) {
      reasons.push(`packVersion upgraded (${priorReport.packVersion ?? 'none'} -> ${current.doc.packVersion})`);
    }
    if (priorReport.limitsSha256 !== current.limitsSha256) {
      reasons.push(`limitsSha256 changed (${String(priorReport.limitsSha256 ?? '').slice(0, 12)} -> ${current.limitsSha256.slice(0, 12)})`);
    }
  }
  const nowStr = today ?? new Date().toISOString().slice(0, 10);
  if (current.doc.reviewBy && nowStr > current.doc.reviewBy) {
    reasons.push(`limits snapshot (${current.doc.snapshotDate}) passed reviewBy ${current.doc.reviewBy} (today ${nowStr})`);
  }
  return {
    stale: reasons.length > 0,
    reasons,
    prior: priorReport
      ? { packId: priorReport.packId ?? null, packVersion: priorReport.packVersion ?? null, limitsSha256: priorReport.limitsSha256 ?? null }
      : null,
    current: {
      packId: current.doc.packId,
      packVersion: current.doc.packVersion,
      limitsSha256: current.limitsSha256,
      reviewBy: current.doc.reviewBy ?? null,
    },
  };
}

// ---------------------------------------------------------------------------
// Exact 2D Euclidean geometry primitives (capsules & polygons) + spatial grid
// ---------------------------------------------------------------------------

function ptSegDistSq(px, py, ax, ay, bx, by) {
  const dx = bx - ax;
  const dy = by - ay;
  const len2 = dx * dx + dy * dy;
  if (len2 === 0) return (px - ax) ** 2 + (py - ay) ** 2;
  let t = ((px - ax) * dx + (py - ay) * dy) / len2;
  if (t < 0) t = 0;
  else if (t > 1) t = 1;
  const cx = ax + t * dx;
  const cy = ay + t * dy;
  return (px - cx) ** 2 + (py - cy) ** 2;
}

function ptSegClosest(px, py, ax, ay, bx, by) {
  const dx = bx - ax;
  const dy = by - ay;
  const len2 = dx * dx + dy * dy;
  let t = len2 === 0 ? 0 : ((px - ax) * dx + (py - ay) * dy) / len2;
  if (t < 0) t = 0;
  else if (t > 1) t = 1;
  const cx = ax + t * dx;
  const cy = ay + t * dy;
  return { d: Math.hypot(px - cx, py - cy), x: cx, y: cy };
}

function orient2d(ax, ay, bx, by, cx, cy) {
  return (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
}

function onSegment(ax, ay, bx, by, px, py) {
  return (
    px >= Math.min(ax, bx) - 1e-12 &&
    px <= Math.max(ax, bx) + 1e-12 &&
    py >= Math.min(ay, by) - 1e-12 &&
    py <= Math.max(ay, by) + 1e-12
  );
}

function segmentsIntersect(a1, a2, b1, b2) {
  const o1 = orient2d(a1[0], a1[1], a2[0], a2[1], b1[0], b1[1]);
  const o2 = orient2d(a1[0], a1[1], a2[0], a2[1], b2[0], b2[1]);
  const o3 = orient2d(b1[0], b1[1], b2[0], b2[1], a1[0], a1[1]);
  const o4 = orient2d(b1[0], b1[1], b2[0], b2[1], a2[0], a2[1]);
  if ((o1 > 0 && o2 < 0 || o1 < 0 && o2 > 0) && (o3 > 0 && o4 < 0 || o3 < 0 && o4 > 0)) return true;
  if (Math.abs(o1) <= 1e-12 && onSegment(a1[0], a1[1], a2[0], a2[1], b1[0], b1[1])) return true;
  if (Math.abs(o2) <= 1e-12 && onSegment(a1[0], a1[1], a2[0], a2[1], b2[0], b2[1])) return true;
  if (Math.abs(o3) <= 1e-12 && onSegment(b1[0], b1[1], b2[0], b2[1], a1[0], a1[1])) return true;
  if (Math.abs(o4) <= 1e-12 && onSegment(b1[0], b1[1], b2[0], b2[1], a2[0], a2[1])) return true;
  return false;
}

function segSegDistInfo(a1, a2, b1, b2) {
  if (segmentsIntersect(a1, a2, b1, b2)) {
    const mx = (Math.max(Math.min(a1[0], a2[0]), Math.min(b1[0], b2[0])) + Math.min(Math.max(a1[0], a2[0]), Math.max(b1[0], b2[0]))) / 2;
    const my = (Math.max(Math.min(a1[1], a2[1]), Math.min(b1[1], b2[1])) + Math.min(Math.max(a1[1], a2[1]), Math.max(b1[1], b2[1]))) / 2;
    return { d: 0, ax: mx, ay: my, bx: mx, by: my };
  }
  const c1 = ptSegClosest(a1[0], a1[1], b1[0], b1[1], b2[0], b2[1]);
  let best = { d: c1.d, ax: a1[0], ay: a1[1], bx: c1.x, by: c1.y };
  const c2 = ptSegClosest(a2[0], a2[1], b1[0], b1[1], b2[0], b2[1]);
  if (c2.d < best.d) best = { d: c2.d, ax: a2[0], ay: a2[1], bx: c2.x, by: c2.y };
  const c3 = ptSegClosest(b1[0], b1[1], a1[0], a1[1], a2[0], a2[1]);
  if (c3.d < best.d) best = { d: c3.d, ax: c3.x, ay: c3.y, bx: b1[0], by: b1[1] };
  const c4 = ptSegClosest(b2[0], b2[1], a1[0], a1[1], a2[0], a2[1]);
  if (c4.d < best.d) best = { d: c4.d, ax: c4.x, ay: c4.y, bx: b2[0], by: b2[1] };
  return best;
}

function pointInPoly(px, py, poly) {
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const xi = poly[i][0], yi = poly[i][1];
    const xj = poly[j][0], yj = poly[j][1];
    if ((yi > py) !== (yj > py) && px < ((xj - xi) * (py - yi)) / (yj - yi) + xi) {
      inside = !inside;
    }
  }
  return inside;
}

function bboxOfPart(part) {
  if (part.poly) {
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const [x, y] of part.poly) {
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
    return [minX, minY, maxX, maxY];
  }
  const r = part.r ?? 0;
  return [
    Math.min(part.from[0], part.to[0]) - r,
    Math.min(part.from[1], part.to[1]) - r,
    Math.max(part.from[0], part.to[0]) + r,
    Math.max(part.from[1], part.to[1]) + r,
  ];
}

function bboxDistLowerBound(a, b) {
  const dx = a[2] < b[0] ? b[0] - a[2] : b[2] < a[0] ? a[0] - b[2] : 0;
  const dy = a[3] < b[1] ? b[1] - a[3] : b[3] < a[1] ? a[1] - b[3] : 0;
  return Math.hypot(dx, dy);
}

/** Build an edge spatial index for large polygons (> 16 vertices) so pour queries stay O(1). */
function preparePoly(poly) {
  const n = poly.length;
  const edges = new Array(n);
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (let i = 0; i < n; i++) {
    const a = poly[i];
    const b = poly[(i + 1) % n];
    const eb = [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[0], b[0]), Math.max(a[1], b[1])];
    edges[i] = { a, b, bbox: eb };
    if (eb[0] < minX) minX = eb[0];
    if (eb[1] < minY) minY = eb[1];
    if (eb[2] > maxX) maxX = eb[2];
    if (eb[3] > maxY) maxY = eb[3];
  }
  let edgeGrid = null;
  if (n > 16) {
    edgeGrid = new SpatialGrid(1.5);
    for (let i = 0; i < n; i++) edgeGrid.insert(i, edges[i].bbox);
  }
  return { poly, edges, edgeGrid, bbox: [minX, minY, maxX, maxY] };
}

class SpatialGrid {
  constructor(cellSize = 1.5) {
    this.cell = cellSize;
    this.buckets = new Map();
  }

  insert(id, bbox) {
    const x0 = Math.floor(bbox[0] / this.cell);
    const x1 = Math.floor(bbox[2] / this.cell);
    const y0 = Math.floor(bbox[1] / this.cell);
    const y1 = Math.floor(bbox[3] / this.cell);
    for (let gx = x0; gx <= x1; gx++) {
      for (let gy = y0; gy <= y1; gy++) {
        const key = `${gx},${gy}`;
        let list = this.buckets.get(key);
        if (!list) {
          list = [];
          this.buckets.set(key, list);
        }
        list.push(id);
      }
    }
  }

  query(bbox, margin = 0) {
    const out = new Set();
    const x0 = Math.floor((bbox[0] - margin) / this.cell);
    const x1 = Math.floor((bbox[2] + margin) / this.cell);
    const y0 = Math.floor((bbox[1] - margin) / this.cell);
    const y1 = Math.floor((bbox[3] + margin) / this.cell);
    for (let gx = x0; gx <= x1; gx++) {
      for (let gy = y0; gy <= y1; gy++) {
        const list = this.buckets.get(`${gx},${gy}`);
        if (!list) continue;
        for (let k = 0; k < list.length; k++) out.add(list[k]);
      }
    }
    return out;
  }
}

function queryPolyEdges(pObj, bbox, maxDist) {
  if (!pObj.edgeGrid) return pObj.edges;
  const ids = pObj.edgeGrid.query(bbox, maxDist);
  const out = [];
  for (const id of ids) out.push(pObj.edges[id]);
  return out;
}

/** Exact distance + witness midpoint between two geometry parts (capsule or prepared polygon). */
function partDistInfo(a, b, maxDist = Infinity) {
  if (bboxDistLowerBound(a.bbox, b.bbox) > maxDist + EPS) return null;

  // Capsule vs Capsule
  if (!a.polyObj && !b.polyObj) {
    const seg = segSegDistInfo(a.from, a.to, b.from, b.to);
    const d = Math.max(0, seg.d - a.r - b.r);
    if (d > maxDist + EPS) return null;
    return { d, x: (seg.ax + seg.bx) / 2, y: (seg.ay + seg.by) / 2 };
  }

  // Capsule vs Polygon
  if (!a.polyObj && b.polyObj) {
    return capsulePolyDistInfo(a, b.polyObj, maxDist);
  }
  if (a.polyObj && !b.polyObj) {
    return capsulePolyDistInfo(b, a.polyObj, maxDist);
  }

  // Polygon vs Polygon
  return polyPolyDistInfo(a.polyObj, b.polyObj, maxDist);
}

function capsulePolyDistInfo(cap, pObj, maxDist) {
  if (pointInPoly(cap.from[0], cap.from[1], pObj.poly)) {
    return { d: 0, x: cap.from[0], y: cap.from[1] };
  }
  if ((cap.to[0] !== cap.from[0] || cap.to[1] !== cap.from[1]) && pointInPoly(cap.to[0], cap.to[1], pObj.poly)) {
    return { d: 0, x: cap.to[0], y: cap.to[1] };
  }
  const margin = Number.isFinite(maxDist) ? maxDist + cap.r + 0.05 : Infinity;
  const edges = Number.isFinite(margin) ? queryPolyEdges(pObj, cap.bbox, margin) : pObj.edges;
  let best = null;
  for (const e of edges) {
    if (bboxDistLowerBound(cap.bbox, e.bbox) > maxDist + EPS) continue;
    const s = segSegDistInfo(cap.from, cap.to, e.a, e.b);
    const d = Math.max(0, s.d - cap.r);
    if (d === 0) return { d: 0, x: (s.ax + s.bx) / 2, y: (s.ay + s.by) / 2 };
    if (!best || d < best.d) best = { d, x: (s.ax + s.bx) / 2, y: (s.ay + s.by) / 2 };
  }
  if (!best || best.d > maxDist + EPS) return null;
  return best;
}

function polyPolyDistInfo(p1, p2, maxDist) {
  if (pointInPoly(p1.poly[0][0], p1.poly[0][1], p2.poly)) {
    return { d: 0, x: p1.poly[0][0], y: p1.poly[0][1] };
  }
  if (pointInPoly(p2.poly[0][0], p2.poly[0][1], p1.poly)) {
    return { d: 0, x: p2.poly[0][0], y: p2.poly[0][1] };
  }
  // Iterate edges of the smaller polygon and query the larger polygon's edge grid.
  const [small, big] = p1.edges.length <= p2.edges.length ? [p1, p2] : [p2, p1];
  let best = null;
  for (const e1 of small.edges) {
    if (bboxDistLowerBound(e1.bbox, big.bbox) > maxDist + EPS) continue;
    const candidates = Number.isFinite(maxDist) ? queryPolyEdges(big, e1.bbox, maxDist + 0.05) : big.edges;
    for (const e2 of candidates) {
      if (bboxDistLowerBound(e1.bbox, e2.bbox) > maxDist + EPS) continue;
      const s = segSegDistInfo(e1.a, e1.b, e2.a, e2.b);
      if (s.d === 0) return { d: 0, x: (s.ax + s.bx) / 2, y: (s.ay + s.by) / 2 };
      if (!best || s.d < best.d) best = { d: s.d, x: (s.ax + s.bx) / 2, y: (s.ay + s.by) / 2 };
    }
  }
  if (!best || best.d > maxDist + EPS) return null;
  return best;
}

/** Exact distance between two primitives (each having >= 1 geometric parts). */
function primDistInfo(pA, pB, maxDist = Infinity) {
  if (bboxDistLowerBound(pA.bbox, pB.bbox) > maxDist + EPS) return null;
  let best = null;
  for (const a of pA.parts) {
    for (const b of pB.parts) {
      const info = partDistInfo(a, b, best ? Math.min(maxDist, best.d) : maxDist);
      if (!info) continue;
      if (info.d === 0) return info;
      if (!best || info.d < best.d) best = info;
    }
  }
  return best;
}

/** Minimum radial annular ring of a hole capsule inside a copper shape part, or -Infinity if not enclosing. */
function holeAnnularRingInPart(hole, part) {
  const hr = hole.r;
  if (!part.polyObj) {
    // Copper capsule C around hole capsule H:
    // Margin at point p is C.r - ptSegDist(p, C.from, C.to) - hr. Convex along H -> min at endpoints.
    const d1 = Math.sqrt(ptSegDistSq(hole.from[0], hole.from[1], part.from[0], part.from[1], part.to[0], part.to[1]));
    const d2 = (hole.from[0] === hole.to[0] && hole.from[1] === hole.to[1])
      ? d1
      : Math.sqrt(ptSegDistSq(hole.to[0], hole.to[1], part.from[0], part.from[1], part.to[0], part.to[1]));
    const ring = part.r - Math.max(d1, d2) - hr;
    return ring;
  }
  // Copper polygon P around hole capsule H:
  const pObj = part.polyObj;
  const h1In = pointInPoly(hole.from[0], hole.from[1], pObj.poly);
  const h2In = (hole.from[0] === hole.to[0] && hole.from[1] === hole.to[1])
    ? h1In
    : pointInPoly(hole.to[0], hole.to[1], pObj.poly);
  if (!h1In || !h2In) return -Infinity;
  // Find minimum distance from hole spine segment to polygon boundary.
  let minEdgeDist = Infinity;
  const searchMargin = Math.max(2.0, hr + 1.0);
  const edges = pObj.edgeGrid ? queryPolyEdges(pObj, hole.bbox, searchMargin) : pObj.edges;
  const list = edges.length > 0 ? edges : pObj.edges;
  for (const e of list) {
    const s = segSegDistInfo(hole.from, hole.to, e.a, e.b);
    if (s.d < minEdgeDist) minEdgeDist = s.d;
  }
  return minEdgeDist - hr;
}

class Dsu {
  constructor(n) {
    this.parent = Int32Array.from({ length: n }, (_, i) => i);
  }
  find(x) {
    let r = x;
    while (this.parent[r] !== r) r = this.parent[r];
    while (this.parent[x] !== r) {
      const next = this.parent[x];
      this.parent[x] = r;
      x = next;
    }
    return r;
  }
  union(a, b) {
    const ra = this.find(a);
    const rb = this.find(b);
    if (ra !== rb) this.parent[Math.max(ra, rb)] = Math.min(ra, rb);
  }
}

// ---------------------------------------------------------------------------
// Gerber primitive extraction & raw stroke/arc inspection
// ---------------------------------------------------------------------------

function mergeBbox(parts) {
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const p of parts) {
    if (p.bbox[0] < minX) minX = p.bbox[0];
    if (p.bbox[1] < minY) minY = p.bbox[1];
    if (p.bbox[2] > maxX) maxX = p.bbox[2];
    if (p.bbox[3] > maxY) maxY = p.bbox[3];
  }
  return [minX, minY, maxX, maxY];
}

function buildLayerPrimitives(source, globalIdStart) {
  const drawn = readLayer(source);
  const prims = [];
  let nextId = globalIdStart;
  for (const entry of drawn) {
    if (!entry.dark) continue;
    const darkParts = entry.parts.filter(p => p.dark !== false);
    if (!darkParts.length) continue;
    const parts = darkParts.map(p => {
      if (p.poly) {
        const polyObj = preparePoly(p.poly);
        return { polyObj, bbox: polyObj.bbox };
      }
      const cap = { from: p.from, to: p.to, r: p.r ?? 0 };
      return { ...cap, bbox: bboxOfPart(cap) };
    });
    const bbox = mergeBbox(parts);
    const isFlash = Boolean(entry.at);
    const primType = isFlash ? 'flash' : parts[0].polyObj ? 'region' : 'track';
    const isCircleFlash =
      isFlash &&
      parts.length === 1 &&
      !parts[0].polyObj &&
      parts[0].from[0] === parts[0].to[0] &&
      parts[0].from[1] === parts[0].to[1];
    prims.push({
      id: nextId++,
      file: source.file,
      role: source.role,
      primType,
      at: entry.at ?? null,
      parts,
      bbox,
      isCircleFlash,
      circleDiameterMm: isCircleFlash ? parts[0].r * 2 : null,
      isSmd: isFlash, // updated once drills are matched
      isViaFlash: false,
      isPthFlash: false,
      isBga: false,
      isBgaFanout: false,
      isExposed: false,
      isCastellated: false,
    });
  }
  return { prims, nextId };
}

/** Extract exact raw dark draw strokes & arcs (for DFM-001 trace widths and DFM-009 silkscreen widths / filled dots). */
function extractRawStrokes(source) {
  const lines = [];
  const arcs = [];
  parseGerber(source.text, source.file, {
    shape(s) {
      if (s.op !== 'draw' || s.inRegion || s.polarity !== 'D' || !s.aperture) return;
      const ap = s.aperture;
      const w = ap.type === 'C'
        ? (ap.params[0] ?? 0)
        : (ap.type === 'R' || ap.type === 'O') && ap.params.length >= 2
          ? Math.min(ap.params[0], ap.params[1])
          : (ap.params[0] ?? 0);
      if (!(w > 0)) return;
      if (s.arc) {
        let best = null;
        const centers = s.multiQuadrant
          ? [[s.x0 + s.i, s.y0 + s.j]]
          : [[1, 1], [1, -1], [-1, 1], [-1, -1]].map(([p, q]) => [s.x0 + p * Math.abs(s.i), s.y0 + q * Math.abs(s.j)]);
        for (const [cx, cy] of centers) {
          const arcR = Math.hypot(s.x0 - cx, s.y0 - cy);
          if (!(arcR > 0)) continue;
          const a1 = Math.atan2(s.y0 - cy, s.x0 - cx);
          let sweep = Math.atan2(s.y - cy, s.x - cx) - a1;
          if (s.clockwise) sweep = -sweep;
          while (sweep < 1e-9) sweep += 2 * Math.PI;
          if (!s.multiQuadrant && sweep > Math.PI / 2 + 1e-3) continue;
          const miss = Math.abs(Math.hypot(s.x - cx, s.y - cy) - arcR);
          if (!best || miss < best.miss) best = { cx, cy, arcR, sweep, miss };
        }
        arcs.push({
          x0: s.x0, y0: s.y0, x: s.x, y: s.y,
          cx: best?.cx ?? (s.x0 + s.x) / 2,
          cy: best?.cy ?? (s.y0 + s.y) / 2,
          arcR: best?.arcR ?? 0,
          sweep: best?.sweep ?? 0,
          widthMm: w,
          midX: (s.x0 + s.x) / 2,
          midY: (s.y0 + s.y) / 2,
        });
      } else {
        const len = Math.hypot(s.x - s.x0, s.y - s.y0);
        if (len < 1e-6) return;
        lines.push({
          x0: s.x0, y0: s.y0, x: s.x, y: s.y,
          widthMm: w,
          midX: (s.x0 + s.x) / 2,
          midY: (s.y0 + s.y) / 2,
        });
      }
    },
    unsupported() {},
  });
  return { lines, arcs };
}

/** Extract board outline centerline segments (radius = 0, ignoring GKO stroke width). */
function extractOutlineCenterline(source) {
  const drawn = readLayer(source);
  const segs = [];
  for (const entry of drawn) {
    if (!entry.dark) continue;
    for (const p of entry.parts) {
      if (p.poly) {
        for (let i = 0; i < p.poly.length; i++) {
          const a = p.poly[i];
          const b = p.poly[(i + 1) % p.poly.length];
          if (a[0] !== b[0] || a[1] !== b[1]) {
            segs.push({ from: a, to: b, r: 0, bbox: bboxOfPart({ from: a, to: b, r: 0 }) });
          }
        }
      } else if (p.from && p.to && (p.from[0] !== p.to[0] || p.from[1] !== p.to[1])) {
        segs.push({ from: p.from, to: p.to, r: 0, bbox: bboxOfPart({ from: p.from, to: p.to, r: 0 }) });
      }
    }
  }
  return segs;
}

function resolveLayerToken(tok, effectiveLayers) {
  if (!tok) return null;
  if (tok.kind === 'top') return 1;
  if (tok.kind === 'bottom') return effectiveLayers;
  if (tok.kind === 'inner') return tok.index + 1;
  if (tok.kind === 'layer') return tok.index;
  return null;
}

function resolveDrillSpan(df, effectiveLayers) {
  const spanStatus = df.spanStatus ?? 'unmarked';
  const spanSource = df.spanSource ?? 'none';
  if (spanStatus === 'unknown_partial') {
    return {
      spanKind: 'unknown_partial',
      startLayer: 1,
      endLayer: effectiveLayers,
      spanStatus,
      spanSource,
      outOfRange: false,
    };
  }
  if (df.rawSpan) {
    const a = resolveLayerToken(df.rawSpan.from, effectiveLayers);
    const b = resolveLayerToken(df.rawSpan.to, effectiveLayers);
    if (!Number.isInteger(a) || !Number.isInteger(b) || a === b || a < 1 || b < 1) {
      return {
        spanKind: 'unknown_partial',
        startLayer: 1,
        endLayer: effectiveLayers,
        spanStatus: 'unknown_partial',
        spanSource,
        outOfRange: false,
      };
    }
    const startLayer = Math.min(a, b);
    const endLayer = Math.max(a, b);
    const innerOutOfRange =
      (df.rawSpan.from.kind === 'inner' && a >= effectiveLayers) ||
      (df.rawSpan.to.kind === 'inner' && b >= effectiveLayers);
    const outOfRange = endLayer > effectiveLayers || innerOutOfRange;
    const bothInner = df.rawSpan.from.kind === 'inner' && df.rawSpan.to.kind === 'inner';
    let spanKind;
    if (df.declaredSpanKind === 'blind') spanKind = 'blind';
    else if (df.declaredSpanKind === 'buried') spanKind = 'buried';
    else if (outOfRange) spanKind = bothInner ? 'buried' : 'blind';
    else if (startLayer === 1 && endLayer === effectiveLayers) spanKind = 'through';
    else if (startLayer === 1 || endLayer === effectiveLayers) spanKind = 'blind';
    else spanKind = 'buried';
    return { spanKind, startLayer, endLayer, spanStatus, spanSource, outOfRange };
  }
  return {
    spanKind: 'through',
    startLayer: 1,
    endLayer: effectiveLayers,
    spanStatus,
    spanSource,
    outOfRange: false,
  };
}

function holeSpansLayer(h, stackIndex) {
  if (h.spanKind === 'unknown_partial') return false;
  if (h.spanKind === 'through') return true;
  if (!Number.isInteger(stackIndex) || !Number.isInteger(h.startLayer) || !Number.isInteger(h.endLayer)) return true;
  return stackIndex >= h.startLayer && stackIndex <= h.endLayer;
}

/** Two drills share a drilled dielectric interval iff (a.start, a.end) intersects (b.start, b.end).
 *  Stacked vias meeting only at a capture pad layer (e.g. L1-L2 + L2-L3) do not share dielectric. */
function holesOverlapLayers(a, b) {
  if (a.spanKind === 'unknown_partial' || b.spanKind === 'unknown_partial') return false;
  return a.startLayer < b.endLayer && b.startLayer < a.endLayer;
}

function assignCopperStackIndices(copperData, effectiveLayers) {
  const inner = copperData
    .filter(l => l.role === 'inner_copper')
    .sort((a, b) => (a.src.copperIndex ?? 999) - (b.src.copperIndex ?? 999) || a.file.localeCompare(b.file));
  const innerIndices = inner.map(l => l.src.copperIndex).filter(n => Number.isInteger(n) && n >= 1);
  const allInnerIndexed = innerIndices.length === inner.length && inner.length > 0;
  const minInner = allInnerIndexed ? Math.min(...innerIndices) : 0;
  const maxInner = allInnerIndexed ? Math.max(...innerIndices) : 0;
  const useDirectX2 = allInnerIndexed && minInner >= 2 && maxInner < effectiveLayers;
  const useInnerPlusOne = allInnerIndexed && minInner === 1 && maxInner + 1 < effectiveLayers;

  for (const l of copperData) {
    if (l.role === 'top_copper') l.stackIndex = 1;
    else if (l.role === 'bottom_copper') l.stackIndex = effectiveLayers;
  }
  inner.forEach((l, idx) => {
    if (useDirectX2) l.stackIndex = l.src.copperIndex;
    else if (useInnerPlusOne) l.stackIndex = l.src.copperIndex + 1;
    else l.stackIndex = idx + 2;
  });
}

/**
 * Deduplicate drill hits across JLCEDA's Drill_PTH_Through.DRL and Drill_PTH_Through_Via.DRL.
 * Matched holes are classified once as `kind: 'via'` so via annular-ring and spacing rules apply.
 */
function normalizeDrills(drillFiles, effectiveLayers) {
  const viaHoles = [];
  const pthHoles = [];
  const npthHoles = [];
  const platedSlots = [];
  const npthSlots = [];
  const drillFilesMeta = [];

  for (const df of drillFiles) {
    const span = resolveDrillSpan(df, effectiveLayers);
    drillFilesMeta.push({
      file: df.file,
      drillRole: df.drillRole,
      ...span,
      holeCount: df.holes.length + df.slots.length,
    });
    for (const h of df.holes) {
      const item = {
        file: df.file,
        drillRole: df.drillRole,
        spanKind: span.spanKind,
        startLayer: span.startLayer,
        endLayer: span.endLayer,
        spanStatus: span.spanStatus,
        spanSource: span.spanSource,
        outOfRange: span.outOfRange,
        isSlot: false,
        xMm: h.xMm,
        yMm: h.yMm,
        from: [h.xMm, h.yMm],
        to: [h.xMm, h.yMm],
        diameterMm: h.diameterMm,
        r: (h.diameterMm ?? 0) / 2,
        bbox: bboxOfPart({ from: [h.xMm, h.yMm], to: [h.xMm, h.yMm], r: (h.diameterMm ?? 0) / 2 }),
        isCastellated: false,
      };
      if (df.drillRole === 'npth') npthHoles.push({ ...item, kind: 'npth' });
      else if (df.drillRole === 'via' || span.spanKind === 'blind' || span.spanKind === 'buried') {
        viaHoles.push({ ...item, kind: 'via' });
      } else pthHoles.push({ ...item, kind: 'pth' });
    }
    for (const s of df.slots) {
      const w = s.diameterMm ?? 0;
      const totalLen = (s.lengthMm ?? 0) + w;
      const item = {
        file: df.file,
        drillRole: df.drillRole,
        spanKind: span.spanKind,
        startLayer: span.startLayer,
        endLayer: span.endLayer,
        spanStatus: span.spanStatus,
        spanSource: span.spanSource,
        outOfRange: span.outOfRange,
        isSlot: true,
        xMm: s.xMm,
        yMm: s.yMm,
        from: [s.x1Mm, s.y1Mm],
        to: [s.x2Mm, s.y2Mm],
        diameterMm: s.diameterMm,
        centerLengthMm: s.lengthMm,
        totalLengthMm: totalLen,
        r: w / 2,
        bbox: bboxOfPart({ from: [s.x1Mm, s.y1Mm], to: [s.x2Mm, s.y2Mm], r: w / 2 }),
        isCastellated: false,
      };
      if (df.drillRole === 'npth') npthSlots.push({ ...item, kind: 'npth_slot' });
      else platedSlots.push({ ...item, kind: 'pth_slot' });
    }
  }

  // Deduplicate through-vias repeated inside Drill_PTH_Through.DRL (match each via at most once against pth).
  const takenPth = new Uint8Array(pthHoles.length);
  if (viaHoles.length && pthHoles.length) {
    const grid = new SpatialGrid(0.5);
    pthHoles.forEach((h, idx) => grid.insert(idx, h.bbox));
    for (const v of viaHoles) {
      if (v.spanKind !== 'through') continue;
      const cands = grid.query(v.bbox, SAME_HOLE_POS_MM);
      for (const idx of cands) {
        if (takenPth[idx]) continue;
        const p = pthHoles[idx];
        if (p.spanKind !== 'through') continue;
        if (Math.hypot(p.xMm - v.xMm, p.yMm - v.yMm) > SAME_HOLE_POS_MM) continue;
        if (v.diameterMm != null && p.diameterMm != null && Math.abs(p.diameterMm - v.diameterMm) > SAME_HOLE_DIAM_MM) continue;
        takenPth[idx] = 1;
        break;
      }
    }
  }

  const dedupedPth = pthHoles.filter((_, idx) => !takenPth[idx]);
  const allPlated = [...viaHoles, ...dedupedPth, ...platedSlots];
  const allNpth = [...npthHoles, ...npthSlots];
  return {
    vias: viaHoles,
    pth: dedupedPth,
    platedSlots,
    npth: npthHoles,
    npthSlots,
    allPlated,
    allNpth,
    all: [...allPlated, ...allNpth],
    drillFilesMeta,
    deduplicatedViaCount: takenPth.reduce((s, v) => s + v, 0),
  };
}

/** Detect BGA circular pad arrays on an outer copper layer (>= 3x3 grid, pitch <= 1.05 mm, pad diam 0.15..0.60 mm). */
function detectBgaZones(prims) {
  const cands = prims.filter(
    p => p.primType === 'flash' && p.isSmd && p.isCircleFlash && p.circleDiameterMm >= 0.15 && p.circleDiameterMm <= 0.60,
  );
  if (cands.length < 9) return [];
  const grid = new SpatialGrid(1.2);
  cands.forEach((p, idx) => grid.insert(idx, p.bbox));
  const dsu = new Dsu(cands.length);
  for (let i = 0; i < cands.length; i++) {
    const a = cands[i];
    for (const j of grid.query(a.bbox, 1.05)) {
      if (j <= i) continue;
      const b = cands[j];
      if (Math.abs(a.circleDiameterMm - b.circleDiameterMm) > 0.05) continue;
      const dist = Math.hypot(a.at[0] - b.at[0], a.at[1] - b.at[1]);
      if (dist > 0.15 && dist <= 1.05) dsu.union(i, j);
    }
  }
  const groups = new Map();
  for (let i = 0; i < cands.length; i++) {
    const r = dsu.find(i);
    if (!groups.has(r)) groups.set(r, []);
    groups.get(r).push(cands[i]);
  }
  const zones = [];
  for (const members of groups.values()) {
    if (members.length < 9) continue;
    const xs = new Set(members.map(m => Math.round(m.at[0] * 10)));
    const ys = new Set(members.map(m => Math.round(m.at[1] * 10)));
    if (xs.size < 3 || ys.size < 3) continue;
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const m of members) {
      m.isBga = true;
      if (m.at[0] < minX) minX = m.at[0];
      if (m.at[1] < minY) minY = m.at[1];
      if (m.at[0] > maxX) maxX = m.at[0];
      if (m.at[1] > maxY) maxY = m.at[1];
    }
    zones.push([minX - 1.0, minY - 1.0, maxX + 1.0, maxY + 1.0]);
  }
  return zones;
}

function pointInZones(x, y, zones) {
  for (const z of zones) {
    if (x >= z[0] && x <= z[2] && y >= z[1] && y <= z[3]) return true;
  }
  return false;
}

// ---------------------------------------------------------------------------
// Limit resolution helpers (honoring #525 review points and inferred flags)
// ---------------------------------------------------------------------------

function lookupTraceRuleLimit(rule, { isOuter, layers, copperOz, innerCopperOz }) {
  const layerGroup = layers >= 4 ? '4+' : '1-2';
  const oz = isOuter ? copperOz : innerCopperOz;
  const ozKey = String(oz);
  if (isOuter) {
    const table = rule.outer?.[layerGroup];
    if (table && Object.hasOwn(table, ozKey)) {
      return {
        limit: table[ozKey],
        inferred: false,
        condition: `outer ${layerGroup}L ${ozKey} oz (${rule.section})`,
      };
    }
    return null;
  }
  const table = rule.inner?.['4+'];
  if (table && Object.hasOwn(table, ozKey)) {
    const inferred = ozKey === '0.5';
    return {
      limit: table[ozKey],
      inferred,
      condition: inferred
        ? `inner 4+L 0.5 oz (inferred from 1 oz; not explicitly stated on JLCPCB capability page)`
        : `inner 4+L ${ozKey} oz (${rule.section})`,
    };
  }
  return null;
}

function lookupPthAnnularRingLimit(rule, { layers, copperOz }) {
  const layerGroup = layers >= 4 ? '4+' : '2';
  const row = rule.pthRadialMinMm?.[layerGroup];
  if (!row) return null;
  if (copperOz <= 1) {
    return { limit: row['1'], inferred: false, condition: `PTH ${layerGroup}L 1 oz outer copper` };
  }
  const inferred = copperOz > 2;
  return {
    limit: row['2+'],
    inferred,
    condition: inferred
      ? `PTH ${layerGroup}L ${copperOz} oz outer copper (inferred from 2 oz; capability page states 1 oz and 2 oz)`
      : `PTH ${layerGroup}L 2 oz outer copper`,
  };
}

function lookupSolderMaskBridgeLimit(rule, { copperOz, solderMaskColor }) {
  if (copperOz <= 1) {
    const c1 = rule.copper1oz;
    if (c1.blackWhiteColors.includes(solderMaskColor)) {
      return {
        limit: c1.blackWhiteMm,
        inferred: false,
        condition: `1 oz outer copper, ${solderMaskColor} solder mask (pad edge-to-edge, 1:1 opening)`,
      };
    }
    return {
      limit: c1.standardColorsMm,
      inferred: false,
      condition: `1 oz outer copper, ${solderMaskColor} solder mask (pad edge-to-edge, 1:1 opening)`,
    };
  }
  const inferred = copperOz > 2;
  return {
    limit: rule.copper2ozPlusMm,
    inferred,
    condition: inferred
      ? `${copperOz} oz outer copper (inferred from 2 oz; capability page lists 1 oz and 2 oz)`
      : `2 oz outer copper (pad edge-to-edge, 1:1 opening)`,
  };
}

function makeLimitSource(rule, condition, inferred = false) {
  return {
    url: rule.sourceUrl,
    accessedDate: rule.readDate,
    section: rule.section,
    condition,
    inferred: Boolean(inferred),
  };
}

// ---------------------------------------------------------------------------
// Main DFM check engine
// ---------------------------------------------------------------------------

/**
 * Run JLCPCB DFM pre-checks (DFM-001 through DFM-010) on an inspected manufacturing pack.
 */
export function dfmCheck({
  pack,
  layers = null,
  copperOz = 1,
  innerCopperOz = 0.5,
  boardThicknessMm = 1.6,
  solderMaskColor = 'green',
  surfaceFinish = 'hasl',
  edgeType = 'routed',
  limitsPath = null,
  limits = null,
  today = null,
}) {
  const t0 = performance.now();
  if (!pack || !Array.isArray(pack.gerbers)) {
    throw new Error('pack from inspectPack() is required');
  }
  if (layers !== null && layers !== undefined && (!Number.isInteger(layers) || layers < 1)) {
    throw new Error('layers must be a positive integer');
  }
  if (typeof copperOz !== 'number' || !Number.isFinite(copperOz) || copperOz <= 0) {
    throw new Error('copperOz must be a positive number');
  }
  if (typeof innerCopperOz !== 'number' || !Number.isFinite(innerCopperOz) || innerCopperOz <= 0) {
    throw new Error('innerCopperOz must be a positive number');
  }
  if (typeof boardThicknessMm !== 'number' || !Number.isFinite(boardThicknessMm) || boardThicknessMm <= 0) {
    throw new Error('boardThicknessMm must be a positive number');
  }
  if (!VALID_COLORS.has(solderMaskColor)) {
    throw new Error(`solderMaskColor must be one of ${[...VALID_COLORS].join(', ')}`);
  }
  if (!VALID_FINISHES.has(surfaceFinish)) {
    throw new Error(`surfaceFinish must be one of ${[...VALID_FINISHES].join(', ')}`);
  }
  if (!VALID_EDGES.has(edgeType)) {
    throw new Error(`edgeType must be one of ${[...VALID_EDGES].join(', ')}`);
  }

  const loaded = loadDfmLimits({ limitsPath, limits });
  const { doc, limitsSha256, limitsSource } = loaded;
  const { rules } = doc;

  const inferredLayers = pack.copperLayers.length;
  const effectiveLayers = layers ?? (inferredLayers > 0 ? inferredLayers : 2);
  const layersSource = layers !== null && layers !== undefined ? 'argument' : inferredLayers > 0 ? 'gerber' : 'default';

  const nowStr = today ?? new Date().toISOString().slice(0, 10);
  const limitsOverdue =
    doc.reviewBy && nowStr > doc.reviewBy
      ? `DFM limits pack ${doc.packId}@${doc.packVersion} (read ${doc.snapshotDate}) passed reviewBy ${doc.reviewBy}; verify against JLCPCB capabilities (unverified)`
      : undefined;

  const findings = [];
  const skippedChecks = [];
  const checkedRules = new Set();
  const dedupIndex = new Map();

  const addFinding = ({ ruleId, severity, evidenceLevel, layer, locationMm, measured, unit = 'mm', limit, limitSource, note, dedupKey = null }) => {
    const locX = round4(locationMm.x);
    const locY = round4(locationMm.y);
    // Inferred limits MUST NOT be reported as official factory errors.
    const finalSeverity = limitSource.inferred && severity === 'error' ? 'review' : severity;
    const finalEvidence = limitSource.inferred || finalSeverity === 'review' ? 'unverified' : evidenceLevel;
    const dk = dedupKey ?? `${ruleId}|${finalSeverity}|${layer}|${Math.round(locX * 2)},${Math.round(locY * 2)}`;
    const record = {
      ruleId,
      severity: finalSeverity,
      evidenceLevel: finalEvidence,
      layer,
      locationMm: { x: locX, y: locY },
      measured: round4(measured),
      unit,
      limit: round4(limit),
      limitSource,
      note,
    };
    const prevIdx = dedupIndex.get(dk);
    if (prevIdx !== undefined) {
      if (record.measured < findings[prevIdx].measured) findings[prevIdx] = record;
      return;
    }
    dedupIndex.set(dk, findings.length);
    findings.push(record);
  };

  const addSkipped = (ruleId, reason) => {
    skippedChecks.push({ ruleId, reason, evidenceLevel: 'unverified' });
  };
  // A rule that leaves a layer out says so: "checked" must not cover what was never looked at.
  const addSkippedLayer = (ruleId, layer) =>
    addSkipped(ruleId, `${layer.file}: ${layer.unsupported ?? 'uses clear polarity (%LPC)'}`);

  const measurements = {
    minTraceWidthMm: null,
    minSpacingMm: null,
    minDrillMm: null,
    minAnnularRingMm: null,
    minHoleToCopperMm: null,
    minHoleToHoleMm: null,
    minOutlineClearanceMm: null,
    minSilkToPadMm: null,
    minSilkLineWidthMm: null,
    minSolderMaskBridgeMm: null,
  };
  const trackMin = (key, val) => {
    if (!Number.isFinite(val)) return;
    if (measurements[key] === null || val < measurements[key]) measurements[key] = round4(val);
  };

  // --- Parse layers and drills ---
  const gerberMetaByFile = new Map(pack.gerbers.map(g => [g.file, g]));
  const drills = normalizeDrills(pack.drills, effectiveLayers);

  const byRole = new Map();
  const copperLayerList = [];
  for (const src of pack.layerSources) {
    if (src.role === 'top_copper' || src.role === 'bottom_copper' || src.role === 'inner_copper') {
      copperLayerList.push(src);
    }
    if (!byRole.has(src.role)) byRole.set(src.role, src);
  }

  // Board outline centerline segments
  const outlineSrc = byRole.get('board_outline') ?? null;
  let outlineSegs = [];
  let outlineUnsupported = null;
  if (outlineSrc) {
    try {
      outlineSegs = extractOutlineCenterline(outlineSrc);
    } catch (err) {
      if (err instanceof CopperUnsupported) outlineUnsupported = err.message;
      else throw err;
    }
  }

  // Castellated holes are half holes: a pad hole (never a via) with its centre on the board edge,
  // within half its radius. A hole the edge merely clips is a defect and is checked like any other.
  if (outlineSegs.length > 0) {
    for (const h of drills.allPlated) {
      if (h.kind === 'via') continue;
      let minDist = Infinity;
      for (const s of outlineSegs) {
        const info = segSegDistInfo(h.from, h.to, s.from, s.to);
        if (info.d < minDist) minDist = info.d;
      }
      if (minDist <= h.r / 2 + EPS) h.isCastellated = true;
    }
  }

  // Build copper primitives for every positive copper layer
  const copperData = [];
  let nextPrimId = 0;
  for (const src of copperLayerList) {
    const meta = gerberMetaByFile.get(src.file);
    const hasClear = (meta?.clearPolarityOps ?? 0) > 0;
    const isOuter = src.role === 'top_copper' || src.role === 'bottom_copper';
    let prims = [];
    let rawStrokes = { lines: [], arcs: [] };
    let unsupported = null;
    try {
      const built = buildLayerPrimitives(src, nextPrimId);
      prims = built.prims;
      nextPrimId = built.nextId;
      rawStrokes = extractRawStrokes(src);
    } catch (err) {
      if (err instanceof CopperUnsupported) unsupported = err.message;
      else throw err;
    }
    const grid = new SpatialGrid(1.5);
    for (let i = 0; i < prims.length; i++) grid.insert(i, prims[i].bbox);
    copperData.push({
      src,
      file: src.file,
      role: src.role,
      isOuter,
      hasClear,
      unsupported,
      prims,
      grid,
      rawStrokes,
      bgaZones: [],
      stackIndex: null,
    });
  }
  assignCopperStackIndices(copperData, effectiveLayers);

  // Tag flashes that contain drill holes (via / PTH / castellated) and detect BGA pad clusters on outer layers
  for (const layer of copperData) {
    if (layer.unsupported) continue;
    for (const h of drills.allPlated) {
      if (!holeSpansLayer(h, layer.stackIndex)) continue;
      const cands = layer.grid.query(h.bbox, 0.05);
      for (const idx of cands) {
        const p = layer.prims[idx];
        if (p.primType !== 'flash') continue;
        const holePart = { from: h.from, to: h.to, r: h.r, bbox: h.bbox };
        const touchesFlash = p.parts.some(part => {
          const hit = partDistInfo(holePart, part, 0.02);
          return hit && hit.d <= 0.02;
        });
        if (!touchesFlash) continue;
        // Require the flash to actually cover/surround the hole center
        const centerDist = Math.hypot(p.at[0] - h.xMm, p.at[1] - h.yMm);
        if (centerDist <= h.r + 0.15 || h.isSlot) {
          p.isSmd = false;
          if (h.kind === 'via') p.isViaFlash = true;
          else p.isPthFlash = true;
          if (h.isCastellated) p.isCastellated = true;
        }
      }
    }
    if (layer.isOuter) {
      layer.bgaZones = detectBgaZones(layer.prims);
      if (layer.bgaZones.length > 0) {
        for (const p of layer.prims) {
          if (p.primType === 'track') {
            const c = p.parts[0];
            if (
              pointInZones(c.from[0], c.from[1], layer.bgaZones) ||
              pointInZones(c.to[0], c.to[1], layer.bgaZones)
            ) {
              p.isBgaFanout = true;
            }
          }
        }
      }
    }
  }

  // Board-wide connected components (DSU): same-layer touching copper + plated holes joining layers
  const dsu = new Dsu(nextPrimId);
  for (const layer of copperData) {
    if (layer.unsupported || layer.hasClear) continue;
    for (let i = 0; i < layer.prims.length; i++) {
      const a = layer.prims[i];
      for (const j of layer.grid.query(a.bbox, TOUCH_EPS)) {
        if (j <= i) continue;
        const b = layer.prims[j];
        const info = primDistInfo(a, b, TOUCH_EPS);
        if (info && info.d <= TOUCH_EPS) dsu.union(a.id, b.id);
      }
    }
  }
  // Join copper components across layers via every plated hole (strictly within each hole's layer span)
  const holeConnectedPrims = drills.allPlated.map(() => []);
  for (const layer of copperData) {
    if (layer.unsupported || layer.hasClear) continue;
    drills.allPlated.forEach((h, hIdx) => {
      if (!holeSpansLayer(h, layer.stackIndex)) return;
      const holePart = { from: h.from, to: h.to, r: h.r + TOUCH_EPS, bbox: h.bbox };
      for (const idx of layer.grid.query(h.bbox, 0.02)) {
        const p = layer.prims[idx];
        let touches = false;
        for (const part of p.parts) {
          const info = partDistInfo(holePart, part, TOUCH_EPS);
          if (info && info.d <= TOUCH_EPS) {
            touches = true;
            break;
          }
        }
        if (touches) holeConnectedPrims[hIdx].push(p.id);
      }
    });
  }
  for (const list of holeConnectedPrims) {
    for (let k = 1; k < list.length; k++) dsu.union(list[0], list[k]);
  }

  // Parse solder mask layers (used for DFM-008 exposed pads and DFM-010 solder mask bridge)
  const maskBySide = { top: null, bottom: null };
  for (const [side, role] of [['top', 'top_soldermask'], ['bottom', 'bottom_soldermask']]) {
    const src = byRole.get(role);
    if (!src) continue;
    const meta = gerberMetaByFile.get(src.file);
    if ((meta?.clearPolarityOps ?? 0) > 0) {
      maskBySide[side] = { file: src.file, hasClear: true };
      continue;
    }
    try {
      const { prims } = buildLayerPrimitives(src, 0);
      const grid = new SpatialGrid(1.5);
      prims.forEach((p, i) => grid.insert(i, p.bbox));
      maskBySide[side] = { file: src.file, hasClear: false, prims, grid };
    } catch (err) {
      if (err instanceof CopperUnsupported) maskBySide[side] = { file: src.file, unsupported: err.message };
      else throw err;
    }
  }

  // Mark exposed pads on outer copper layers (copper flashes overlapping solder mask openings)
  for (const layer of copperData) {
    if (!layer.isOuter || layer.unsupported) continue;
    const side = layer.role === 'top_copper' ? 'top' : 'bottom';
    const mask = maskBySide[side];
    if (!mask || mask.unsupported || mask.hasClear) continue;
    for (const p of layer.prims) {
      if (p.primType !== 'flash') continue;
      for (const mIdx of mask.grid.query(p.bbox, 0.01)) {
        const info = primDistInfo(p, mask.prims[mIdx], 0.01);
        if (info && info.d <= 0.01) {
          p.isExposed = true;
          break;
        }
      }
    }
  }

  // =========================================================================
  // DFM-001: Minimum Trace Width
  // =========================================================================
  if (copperData.length === 0) {
    addSkipped('DFM-001', 'no copper layers found in Gerber pack');
  } else {
    const rule = rules.traceWidth;
    for (const layer of copperData) {
      if (layer.unsupported) {
        addSkipped('DFM-001', `${layer.file}: ${layer.unsupported}`);
        continue;
      }
      const eff = lookupTraceRuleLimit(rule, { isOuter: layer.isOuter, layers: effectiveLayers, copperOz, innerCopperOz });
      if (!eff) {
        addSkipped('DFM-001', `${layer.file}: no JLCPCB trace width limit listed for ${effectiveLayers}L ${layer.isOuter ? copperOz : innerCopperOz} oz`);
        continue;
      }
      checkedRules.add('DFM-001');
      const allStrokes = [...layer.rawStrokes.lines, ...layer.rawStrokes.arcs];
      for (const st of allStrokes) {
        trackMin('minTraceWidthMm', st.widthMm);
        const inBga =
          effectiveLayers >= 4 &&
          copperOz <= 1 &&
          layer.isOuter &&
          layer.bgaZones.length > 0 &&
          (pointInZones(st.x0, st.y0, layer.bgaZones) || pointInZones(st.x, st.y, layer.bgaZones));
        const limit = inBga ? rule.bgaFanoutMinMm : eff.limit;
        const cond = inBga ? 'multilayer BGA fan-out (3 mil / 0.0762 mm allowed)' : eff.condition;
        if (st.widthMm < limit - EPS) {
          addFinding({
            ruleId: 'DFM-001',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: layer.file,
            locationMm: { x: st.midX, y: st.midY },
            measured: st.widthMm,
            limit,
            limitSource: makeLimitSource(rule, cond, eff.inferred),
            note: eff.inferred
              ? `Trace width ${round4(st.widthMm)} mm is below inferred limit ${limit} mm (需人工复核，非板厂页面明确数值)`
              : `Trace width ${round4(st.widthMm)} mm is below minimum ${limit} mm`,
          });
        }
      }
    }
  }

  // =========================================================================
  // DFM-002: Trace Spacing, Pad-to-Track, and SMD Pad-to-Pad (different net)
  // =========================================================================
  if (copperData.length === 0) {
    addSkipped('DFM-002', 'no copper layers found in Gerber pack');
  } else {
    const rule = rules.traceSpacing;
    for (const layer of copperData) {
      if (layer.unsupported) {
        addSkipped('DFM-002', `${layer.file}: ${layer.unsupported}`);
        continue;
      }
      if (layer.hasClear) {
        addSkipped('DFM-002', `${layer.file}: uses clear polarity (%LPC); vector copper spacing check skipped`);
        continue;
      }
      const eff = lookupTraceRuleLimit(rule, { isOuter: layer.isOuter, layers: effectiveLayers, copperOz, innerCopperOz });
      if (!eff) {
        addSkipped('DFM-002', `${layer.file}: no JLCPCB trace spacing limit listed for ${effectiveLayers}L ${layer.isOuter ? copperOz : innerCopperOz} oz`);
        continue;
      }
      checkedRules.add('DFM-002');
      const padToTrackLimit = Math.max(rule.padToTrackMinMm, eff.limit);
      const padToTrackBgaLimit = copperOz <= 1 ? rule.padToTrackBgaMinMm : Math.max(rule.padToTrackBgaMinMm, eff.limit);
      const smdPadToPadLimit = Math.max(rule.smdPadToPadDifferentNetMinMm, eff.limit);
      const maxSearch = Math.max(
        0.35,
        layer.isOuter ? Math.max(eff.limit, padToTrackLimit, smdPadToPadLimit) : eff.limit,
      );

      for (let i = 0; i < layer.prims.length; i++) {
        const a = layer.prims[i];
        const compA = dsu.find(a.id);
        for (const j of layer.grid.query(a.bbox, maxSearch)) {
          if (j <= i) continue;
          const b = layer.prims[j];
          if (dsu.find(b.id) === compA) continue; // same electrical net

          // Determine applicable spacing rule between primitive types
          const aIsPad = a.primType === 'flash' && !a.isViaFlash;
          const bIsPad = b.primType === 'flash' && !b.isViaFlash;
          const aIsTrack = a.primType === 'track';
          const bIsTrack = b.primType === 'track';
          const aIsSmd = a.primType === 'flash' && a.isSmd;
          const bIsSmd = b.primType === 'flash' && b.isSmd;
          const involvesRegion = a.primType === 'region' || b.primType === 'region';

          let limit = eff.limit;
          let cond = eff.condition;
          let inferred = eff.inferred;

          if (layer.isOuter && aIsSmd && bIsSmd) {
            limit = smdPadToPadLimit;
            cond = `SMD pad-to-pad (different net, min ${limit} mm)`;
            inferred = false;
          } else if (layer.isOuter && ((aIsPad && bIsTrack) || (bIsPad && aIsTrack))) {
            const pad = aIsPad ? a : b;
            if (pad.isBga) {
              limit = padToTrackBgaLimit;
              cond = `BGA pad-to-track spacing (min ${limit} mm)`;
            } else {
              limit = padToTrackLimit;
              cond = `pad-to-track spacing (min ${limit} mm)`;
            }
            inferred = false;
          } else if (
            effectiveLayers >= 4 &&
            copperOz <= 1 &&
            layer.isOuter &&
            aIsTrack &&
            bIsTrack &&
            (a.isBgaFanout || b.isBgaFanout)
          ) {
            limit = rule.bgaFanoutMinMm;
            cond = 'multilayer BGA fan-out spacing (3 mil / 0.0762 mm allowed)';
            inferred = false;
          }

          const probeDist = Math.max(limit, 0.35);
          const info = primDistInfo(a, b, probeDist);
          if (!info) continue;
          trackMin('minSpacingMm', info.d);
          if (info.d < limit - EPS) {
            // Per #515: pour-region gap approximations that are close to limit are flagged for review if non-zero?
            // If exact vector distance is strictly below limit on non-region primitives, emit definite error;
            // for copper pours (region), emit error when clearly violated (< limit - 0.01) or review near boundary.
            const isPourBorderline = involvesRegion && info.d > 0 && info.d >= limit - 0.01;
            addFinding({
              ruleId: 'DFM-002',
              severity: isPourBorderline ? 'review' : 'error',
              evidenceLevel: isPourBorderline ? 'unverified' : 'tool',
              layer: layer.file,
              locationMm: { x: info.x, y: info.y },
              measured: info.d,
              limit,
              limitSource: makeLimitSource(rule, cond, inferred),
              note: isPourBorderline
                ? `Copper pour spacing ${round4(info.d)} mm is near limit ${limit} mm (铺铜间隙，需人工复核)`
                : inferred
                  ? `Spacing ${round4(info.d)} mm is below inferred limit ${limit} mm (需人工复核)`
                  : `${cond}: measured ${round4(info.d)} mm < ${limit} mm`,
            });
          }
        }
      }
    }
  }

  // =========================================================================
  // DFM-003: Drill Size and Slot Width / Aspect Ratio
  // =========================================================================
  if (drills.all.length === 0) {
    addSkipped('DFM-003', 'no drill hits or slots found in Excellon files');
  } else {
    checkedRules.add('DFM-003');
    const rule = rules.drillSize;
    const microviaOk =
      effectiveLayers >= 2 &&
      boardThicknessMm <= rule.platedHole['2+'].microviaMaxBoardThicknessMm + EPS &&
      rule.platedHole['2+'].microviaFinishes.includes(surfaceFinish);

    for (const h of drills.all) {
      if (!(h.diameterMm > 0)) {
        addSkipped('DFM-003', `${h.file}: drill hit at (${h.xMm}, ${h.yMm}) has no tool diameter`);
        continue;
      }
      trackMin('minDrillMm', h.diameterMm);

      // 1-layer boards are NPTH only!
      if (effectiveLayers === 1) {
        if (h.kind === 'via' || h.kind === 'pth' || h.kind === 'pth_slot') {
          addFinding({
            ruleId: 'DFM-003',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: h.diameterMm,
            limit: rule.platedHole['1'].minMm,
            limitSource: makeLimitSource(rule, '1-layer boards support NPTH only (no plated holes/slots)', false),
            note: `Plated ${h.isSlot ? 'slot' : 'hole'} (${h.diameterMm} mm) is not supported on 1-layer boards (NPTH only)`,
          });
          continue;
        }
        if (h.kind === 'npth_slot') {
          const minW = rule.nonPlatedSlotWidth.minMm;
          if (h.diameterMm < minW - EPS) {
            addFinding({
              ruleId: 'DFM-003',
              severity: 'error',
              evidenceLevel: 'tool',
              layer: h.file,
              locationMm: { x: h.xMm, y: h.yMm },
              measured: h.diameterMm,
              limit: minW,
              limitSource: makeLimitSource(rule, `non-plated slot width (min ${minW} mm)`, false),
              note: `Non-plated slot width ${h.diameterMm} mm is below minimum ${minW} mm`,
            });
          }
        } else {
          const minD = rule.platedHole['1'].minMm;
          if (h.diameterMm < minD - EPS) {
            addFinding({
              ruleId: 'DFM-003',
              severity: 'error',
              evidenceLevel: 'tool',
              layer: h.file,
              locationMm: { x: h.xMm, y: h.yMm },
              measured: h.diameterMm,
              limit: minD,
              limitSource: makeLimitSource(rule, `1-layer NPTH drill diameter (min ${minD} mm; holes > ${rule.platedHole['1'].maxMm} mm are CNC routed)`, false),
              note: `1-layer drill diameter ${h.diameterMm} mm is below minimum ${minD} mm`,
            });
          }
        }
        continue;
      }

      // 2+ layer boards (blind, buried, and undecodable partial drills are handled in DFM-011)
      if (h.spanKind === 'blind' || h.spanKind === 'buried' || h.spanKind === 'unknown_partial') continue;
      if (h.kind === 'via' || h.kind === 'pth') {
        const minD = microviaOk ? rule.platedHole['2+'].microviaMinMm : rule.platedHole['2+'].minMm;
        const cond = microviaOk
          ? `2+ layer plated hole with microvia eligibility (board <= ${rule.platedHole['2+'].microviaMaxBoardThicknessMm} mm, ${surfaceFinish}; holes > ${rule.platedHole['2+'].maxMm} mm are routed)`
          : `2+ layer plated hole (min ${minD} mm; holes > ${rule.platedHole['2+'].maxMm} mm are CNC routed, not violations)`;
        if (h.diameterMm < minD - EPS) {
          addFinding({
            ruleId: 'DFM-003',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: h.diameterMm,
            limit: minD,
            limitSource: makeLimitSource(rule, cond, false),
            note: `Plated drill diameter ${h.diameterMm} mm is below minimum ${minD} mm`,
          });
        }
        // Note: holesAboveMaxAreRouted === true -> holes > maxMm (6.30 mm) are CNC routed, NOT errors.
      } else if (h.kind === 'npth') {
        const minD = rule.nonPlatedHole.minMm;
        if (h.diameterMm < minD - EPS) {
          addFinding({
            ruleId: 'DFM-003',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: h.diameterMm,
            limit: minD,
            limitSource: makeLimitSource(rule, `2+ layer non-plated hole (min ${minD} mm; holes > ${rule.nonPlatedHole.maxMm} mm are CNC routed)`, false),
            note: `Non-plated drill diameter ${h.diameterMm} mm is below minimum ${minD} mm`,
          });
        }
      } else if (h.kind === 'pth_slot') {
        const minW = effectiveLayers >= 4 ? rule.platedSlotWidth['4+'] : rule.platedSlotWidth['2'];
        if (h.diameterMm < minW - EPS) {
          addFinding({
            ruleId: 'DFM-003',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: h.diameterMm,
            limit: minW,
            limitSource: makeLimitSource(rule, `plated slot width (${effectiveLayers >= 4 ? '4+' : '2'}L min ${minW} mm)`, false),
            note: `Plated slot width ${h.diameterMm} mm is below minimum ${minW} mm`,
          });
        }
        const minRatio = rule.platedSlotMinLengthToWidthRatio ?? 2;
        const ratio = h.totalLengthMm / h.diameterMm;
        if (ratio < minRatio - EPS) {
          // Emit review / advisory (需人工复核), NOT error (e.g. standard USB-C shield plated slots).
          addFinding({
            ruleId: 'DFM-003',
            severity: 'review',
            evidenceLevel: 'unverified',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: ratio,
            unit: 'ratio',
            limit: minRatio,
            limitSource: makeLimitSource(rule, `plated slot length/width ratio >= ${minRatio}`, false),
            note: `Plated slot (${round3(h.totalLengthMm)} x ${round3(h.diameterMm)} mm) length/width ratio ${round3(ratio)} < ${minRatio}（需人工复核：常见于 USB-C 屏蔽脚槽孔，下单前确认板厂槽孔工艺）`,
          });
        }
      } else if (h.kind === 'npth_slot') {
        const minW = rule.nonPlatedSlotWidth.minMm;
        if (h.diameterMm < minW - EPS) {
          addFinding({
            ruleId: 'DFM-003',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: h.diameterMm,
            limit: minW,
            limitSource: makeLimitSource(rule, `non-plated slot width (min ${minW} mm)`, false),
            note: `Non-plated slot width ${h.diameterMm} mm is below minimum ${minW} mm`,
          });
        }
      }
    }
  }

  // =========================================================================
  // DFM-004: Annular Ring (2+ layers, via vs PTH radial ring)
  // =========================================================================
  const outerCopperLayers = copperData.filter(l => l.isOuter && !l.unsupported && !l.hasClear);
  if (effectiveLayers > 1 && drills.allPlated.length > 0) {
    for (const l of copperData.filter(l => l.isOuter && !outerCopperLayers.includes(l))) addSkippedLayer('DFM-004', l);
  }
  if (effectiveLayers === 1) {
    // 1-layer boards are NPTH only; annular ring rule is defined for 2+ layers.
    checkedRules.add('DFM-004');
  } else if (drills.allPlated.length === 0) {
    addSkipped('DFM-004', 'no plated holes found to measure annular ring');
  } else if (outerCopperLayers.length === 0) {
    addSkipped('DFM-004', 'no readable outer copper layers to measure annular ring');
  } else {
    checkedRules.add('DFM-004');
    const rule = rules.annularRing;
    const pthEff = lookupPthAnnularRingLimit(rule, { layers: effectiveLayers, copperOz });
    for (const h of drills.allPlated) {
      if (h.isCastellated || !(h.diameterMm > 0)) continue;
      if (h.spanKind === 'blind' || h.spanKind === 'buried' || h.spanKind === 'unknown_partial') continue;
      const isVia = h.kind === 'via';
      const limit = isVia ? rule.viaRadialMinMm : pthEff.limit;
      const inferred = isVia ? false : pthEff.inferred;
      const cond = isVia
        ? `via radial annular ring (min ${rule.viaRadialMinMm} mm, preferred ${rule.viaRadialPreferredMm} mm)`
        : pthEff.condition;

      for (const layer of outerCopperLayers) {
        let bestRing = -Infinity;
        for (const idx of layer.grid.query(h.bbox, 0.2)) {
          const p = layer.prims[idx];
          for (const part of p.parts) {
            const ring = holeAnnularRingInPart(h, part);
            if (ring > bestRing) bestRing = ring;
          }
        }
        const measured = bestRing === -Infinity ? 0 : Math.max(0, bestRing);
        trackMin('minAnnularRingMm', measured);
        if (measured < limit - EPS) {
          addFinding({
            ruleId: 'DFM-004',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: layer.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured,
            limit,
            limitSource: makeLimitSource(rule, cond, inferred),
            note: bestRing === -Infinity
              ? `${isVia ? 'Via' : 'PTH'} hole (${h.diameterMm} mm) has no enclosing copper pad on ${layer.file} (annular ring 0 mm < ${limit} mm)`
              : inferred
                ? `PTH radial annular ring ${round4(measured)} mm is below inferred limit ${limit} mm (需人工复核，非板厂页面明确数值)`
                : `${isVia ? 'Via' : 'PTH'} radial annular ring ${round4(measured)} mm is below minimum ${limit} mm`,
          });
        }
      }
    }
  }

  // =========================================================================
  // DFM-005: Hole-to-Copper Clearance
  // =========================================================================
  if (drills.all.length === 0 || copperData.length === 0) {
    addSkipped('DFM-005', 'requires both drill hits and copper layers');
  } else {
    const rule = rules.holeToCopper;
    for (const layer of copperData) {
      if (layer.unsupported) {
        addSkipped('DFM-005', `${layer.file}: ${layer.unsupported}`);
        continue;
      }
      if (layer.hasClear) {
        addSkipped('DFM-005', `${layer.file}: uses clear polarity (%LPC); vector hole-to-copper check skipped`);
        continue;
      }
      checkedRules.add('DFM-005');
      const sideLimits = layer.isOuter ? rule.outer : rule.inner;

      // Plated holes: check clearance to copper of DIFFERENT connected components on layers the hole penetrates
      drills.allPlated.forEach((h, hIdx) => {
        if (!(h.diameterMm > 0)) return;
        if (!holeSpansLayer(h, layer.stackIndex)) return;
        const useHdiTrackLimit =
          (h.spanKind === 'blind' || h.spanKind === 'buried') && Boolean(rules.blindBuriedVias?.viaToTrackMinMm);
        const limit = useHdiTrackLimit
          ? rules.blindBuriedVias.viaToTrackMinMm
          : h.kind === 'via'
            ? sideLimits.viaMm
            : sideLimits.pthMm;
        const ruleForClear = useHdiTrackLimit ? rules.blindBuriedVias : rule;
        const condForClear = useHdiTrackLimit
          ? `HDI ${h.spanKind} via to copper clearance (min ${limit} mm)`
          : `${layer.isOuter ? 'outer' : 'inner'} ${h.kind === 'via' ? 'via' : 'PTH'} hole-to-copper clearance`;
        const holeComp = holeConnectedPrims[hIdx].length > 0 ? dsu.find(holeConnectedPrims[hIdx][0]) : -1;
        const holePart = { from: h.from, to: h.to, r: h.r, bbox: h.bbox };
        const probe = Math.max(limit, 0.5);
        for (const idx of layer.grid.query(h.bbox, probe)) {
          const p = layer.prims[idx];
          if (holeComp >= 0 && dsu.find(p.id) === holeComp) continue;
          let minD = Infinity;
          let witness = null;
          for (const part of p.parts) {
            const info = partDistInfo(holePart, part, probe);
            if (info && info.d < minD) {
              minD = info.d;
              witness = info;
            }
          }
          if (!witness) continue;
          trackMin('minHoleToCopperMm', minD);
          if (minD < limit - EPS) {
            addFinding({
              ruleId: useHdiTrackLimit ? 'DFM-011' : 'DFM-005',
              severity: 'error',
              evidenceLevel: 'tool',
              layer: layer.file,
              locationMm: { x: witness.x, y: witness.y },
              measured: minD,
              limit,
              limitSource: makeLimitSource(ruleForClear, condForClear, false),
              note: `${useHdiTrackLimit ? `${h.spanKind === 'blind' ? 'Blind' : 'Buried'} via` : h.kind === 'via' ? 'Via' : 'PTH'} hole edge to copper clearance ${round4(minD)} mm < ${limit} mm`,
            });
          }
        }
      });

      // NPTH holes: check clearance to ALL copper on this layer
      for (const h of drills.allNpth) {
        if (!(h.diameterMm > 0)) continue;
        if (!holeSpansLayer(h, layer.stackIndex)) continue;
        const limit = sideLimits.npthMm;
        const holePart = { from: h.from, to: h.to, r: h.r, bbox: h.bbox };
        const probe = Math.max(limit, 0.5);
        for (const idx of layer.grid.query(h.bbox, probe)) {
          const p = layer.prims[idx];
          let minD = Infinity;
          let witness = null;
          for (const part of p.parts) {
            const info = partDistInfo(holePart, part, probe);
            if (info && info.d < minD) {
              minD = info.d;
              witness = info;
            }
          }
          if (!witness) continue;
          trackMin('minHoleToCopperMm', minD);
          if (minD < limit - EPS) {
            addFinding({
              ruleId: 'DFM-005',
              severity: 'error',
              evidenceLevel: 'tool',
              layer: layer.file,
              locationMm: { x: witness.x, y: witness.y },
              measured: minD,
              limit,
              limitSource: makeLimitSource(rule, `${layer.isOuter ? 'outer' : 'inner'} NPTH hole-to-copper clearance`, false),
              note: `NPTH hole edge to copper clearance ${round4(minD)} mm < ${limit} mm`,
            });
          }
        }
      }
    }
  }

  // =========================================================================
  // DFM-006: Hole-to-Hole Spacing
  // =========================================================================
  if (drills.all.length < 2) {
    checkedRules.add('DFM-006');
  } else {
    checkedRules.add('DFM-006');
    const rule = rules.holeToHole;
    const hdiBlind = rules.blindBuriedVias?.blind;
    const maxLimit = Math.max(rule.viaToViaMm, rule.padHoleToHoleMm, hdiBlind?.toDiffNetViaMinMm ?? 0);
    const platedCompOf = new Map();
    drills.allPlated.forEach((h, idx) => {
      if (holeConnectedPrims[idx]?.length > 0) platedCompOf.set(h, dsu.find(holeConnectedPrims[idx][0]));
    });
    const holeGrid = new SpatialGrid(1.0);
    drills.all.forEach((h, i) => holeGrid.insert(i, h.bbox));

    for (let i = 0; i < drills.all.length; i++) {
      const a = drills.all[i];
      if (!(a.diameterMm > 0)) continue;
      for (const j of holeGrid.query(a.bbox, maxLimit)) {
        if (j <= i) continue;
        const b = drills.all[j];
        if (!(b.diameterMm > 0)) continue;
        if (!holesOverlapLayers(a, b)) continue;
        const bothVias = a.kind === 'via' && b.kind === 'via';
        const hasBlind = bothVias && hdiBlind && (a.spanKind === 'blind' || b.spanKind === 'blind');
        let limit;
        let cond;
        let ruleForPair = rule;
        if (hasBlind) {
          const ca = platedCompOf.get(a);
          const cb = platedCompOf.get(b);
          const sameNet = ca !== undefined && ca === cb;
          limit = sameNet ? hdiBlind.toSameNetViaMinMm : hdiBlind.toDiffNetViaMinMm;
          cond = sameNet
            ? `HDI blind via to same-net via spacing (min ${limit} mm)`
            : `HDI blind via to different-net via spacing (min ${limit} mm)`;
          ruleForPair = rules.blindBuriedVias;
        } else {
          limit = bothVias ? rule.viaToViaMm : rule.padHoleToHoleMm;
          cond = bothVias
            ? `via hole-to-hole edge spacing (min ${limit} mm)`
            : `pad hole-to-hole edge spacing (min ${limit} mm)`;
        }
        const seg = segSegDistInfo(a.from, a.to, b.from, b.to);
        const edgeGap = Math.max(0, seg.d - a.r - b.r);
        trackMin('minHoleToHoleMm', edgeGap);
        if (edgeGap < limit - EPS) {
          addFinding({
            ruleId: hasBlind ? 'DFM-011' : 'DFM-006',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: a.file === b.file ? a.file : `${a.file} / ${b.file}`,
            locationMm: { x: (seg.ax + seg.bx) / 2, y: (seg.ay + seg.by) / 2 },
            measured: edgeGap,
            limit,
            limitSource: makeLimitSource(ruleForPair, cond, false),
            note: `${hasBlind ? 'Blind via-to-via' : bothVias ? 'Via-to-via' : 'Pad hole-to-hole'} edge spacing ${round4(edgeGap)} mm < ${limit} mm`,
          });
        }
      }
    }
  }

  // =========================================================================
  // DFM-007: Copper-to-Outline Clearance (centerline; excludes castellated)
  // =========================================================================
  if (!outlineSrc || outlineSegs.length === 0) {
    addSkipped('DFM-007', outlineUnsupported ? `${outlineSrc.file}: ${outlineUnsupported}` : 'no board outline layer found in Gerber pack');
  } else if (copperData.length === 0) {
    addSkipped('DFM-007', 'no copper layers found to check outline clearance');
  } else {
    const rule = rules.outlineClearance;
    const limit = edgeType === 'vcut' ? rule.vcutMm : rule.routedMm;
    if (edgeType === 'vcut' && boardThicknessMm < rule.vcutMinBoardThicknessMm - EPS) {
      addFinding({
        ruleId: 'DFM-007',
        severity: 'error',
        evidenceLevel: 'tool',
        layer: outlineSrc.file,
        locationMm: { x: outlineSegs[0].from[0], y: outlineSegs[0].from[1] },
        measured: boardThicknessMm,
        limit: rule.vcutMinBoardThicknessMm,
        limitSource: makeLimitSource(rule, `V-Cut minimum board thickness (${rule.vcutMinBoardThicknessMm} mm)`, false),
        note: `V-Cut requires board thickness >= ${rule.vcutMinBoardThicknessMm} mm (got ${boardThicknessMm} mm)`,
      });
    }
    const outlineGrid = new SpatialGrid(2.0);
    outlineSegs.forEach((s, idx) => outlineGrid.insert(idx, s.bbox));

    const outlineProbe = Math.max(limit, 0.6);
    for (const layer of copperData) {
      if (layer.unsupported || layer.hasClear) {
        addSkippedLayer('DFM-007', layer);
        continue;
      }
      checkedRules.add('DFM-007');
      for (const p of layer.prims) {
        if (p.isCastellated) continue;
        const candSegs = outlineGrid.query(p.bbox, outlineProbe);
        if (candSegs.size === 0) continue;
        let minD = Infinity;
        let witness = null;
        for (const sIdx of candSegs) {
          const seg = outlineSegs[sIdx];
          for (const part of p.parts) {
            const info = partDistInfo(part, seg, outlineProbe);
            if (info && info.d < minD) {
              minD = info.d;
              witness = info;
            }
          }
        }
        if (!witness) continue;
        trackMin('minOutlineClearanceMm', minD);
        if (minD < limit - EPS) {
          addFinding({
            ruleId: 'DFM-007',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: layer.file,
            locationMm: { x: witness.x, y: witness.y },
            measured: minD,
            limit,
            limitSource: makeLimitSource(rule, `${edgeType === 'vcut' ? 'V-Cut' : 'routed'} copper-to-outline centerline clearance`, false),
            note: `Copper-to-outline clearance ${round4(minD)} mm < ${limit} mm (${edgeType})`,
          });
        }
      }
    }
  }

  // =========================================================================
  // DFM-008 & DFM-009: Silkscreen-to-Pad Clearance & Silkscreen Line Width
  // =========================================================================
  const silkSides = [
    ['top', 'top_silkscreen', 'top_copper'],
    ['bottom', 'bottom_silkscreen', 'bottom_copper'],
  ];
  let anySilkChecked8 = false;
  let anySilkChecked9 = false;
  let silkSkipped8 = false;
  let silkSkipped9 = false;

  for (const [side, silkRole, copperRole] of silkSides) {
    const silkSrc = byRole.get(silkRole);
    if (!silkSrc) continue;
    const silkMeta = gerberMetaByFile.get(silkSrc.file);
    if (silkMeta?.isEmpty) {
      anySilkChecked8 = true;
      anySilkChecked9 = true;
      continue;
    }
    if ((silkMeta?.clearPolarityOps ?? 0) > 0) {
      addSkipped('DFM-008', `${silkSrc.file}: uses clear polarity (%LPC); vector silkscreen-to-pad check skipped`);
      addSkipped('DFM-009', `${silkSrc.file}: uses clear polarity (%LPC); vector silkscreen width check skipped`);
      silkSkipped8 = true;
      silkSkipped9 = true;
      continue;
    }

    let silkBuilt;
    let rawSilk;
    try {
      silkBuilt = buildLayerPrimitives(silkSrc, 0);
      rawSilk = extractRawStrokes(silkSrc);
    } catch (err) {
      if (err instanceof CopperUnsupported) {
        addSkipped('DFM-008', `${silkSrc.file}: ${err.message}`);
        addSkipped('DFM-009', `${silkSrc.file}: ${err.message}`);
        silkSkipped8 = true;
        silkSkipped9 = true;
        continue;
      }
      throw err;
    }

    // --- DFM-009: Silkscreen Minimum Line Width (with solid-filled arc dot detection) ---
    anySilkChecked9 = true;
    const rule9 = rules.silkscreenWidth;
    const minW = rule9.minLineWidthMm;

    for (const ln of rawSilk.lines) {
      trackMin('minSilkLineWidthMm', ln.widthMm);
      if (ln.widthMm < minW - EPS) {
        addFinding({
          ruleId: 'DFM-009',
          severity: 'error',
          evidenceLevel: 'tool',
          layer: silkSrc.file,
          locationMm: { x: ln.midX, y: ln.midY },
          measured: ln.widthMm,
          limit: minW,
          limitSource: makeLimitSource(rule9, `minimum silkscreen line width (${minW} mm)`, false),
          note: `Silkscreen line width ${round4(ln.widthMm)} mm is below minimum ${minW} mm`,
        });
      }
    }

    // Group narrow arcs by center/radius/width to detect solid-filled circular pin-1 dots
    const narrowArcGroups = new Map();
    for (const arc of rawSilk.arcs) {
      if (arc.widthMm >= minW - EPS) {
        trackMin('minSilkLineWidthMm', arc.widthMm);
        continue;
      }
      const key = `${Math.round(arc.cx * 100)},${Math.round(arc.cy * 100)}|${Math.round(arc.arcR * 1000)}|${Math.round(arc.widthMm * 1000)}`;
      let g = narrowArcGroups.get(key);
      if (!g) {
        g = { cx: arc.cx, cy: arc.cy, arcR: arc.arcR, widthMm: arc.widthMm, totalSweep: 0, arcs: [] };
        narrowArcGroups.set(key, g);
      }
      g.totalSweep += arc.sweep;
      g.arcs.push(arc);
    }
    for (const g of narrowArcGroups.values()) {
      const isFilledDot = g.totalSweep >= 2 * Math.PI - 0.05 && g.arcR <= g.widthMm / 2 + 0.005;
      if (isFilledDot) {
        const outerDiam = 2 * g.arcR + g.widthMm;
        trackMin('minSilkLineWidthMm', outerDiam);
        if (outerDiam < minW - EPS) {
          addFinding({
            ruleId: 'DFM-009',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: silkSrc.file,
            locationMm: { x: g.cx, y: g.cy },
            measured: outerDiam,
            limit: minW,
            limitSource: makeLimitSource(rule9, `minimum silkscreen feature width (${minW} mm)`, false),
            note: `Solid-filled silkscreen dot outer diameter ${round4(outerDiam)} mm is below minimum ${minW} mm`,
          });
        }
      } else {
        for (const arc of g.arcs) {
          trackMin('minSilkLineWidthMm', arc.widthMm);
          addFinding({
            ruleId: 'DFM-009',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: silkSrc.file,
            locationMm: { x: arc.midX, y: arc.midY },
            measured: arc.widthMm,
            limit: minW,
            limitSource: makeLimitSource(rule9, `minimum silkscreen line width (${minW} mm)`, false),
            note: `Silkscreen arc width ${round4(arc.widthMm)} mm is below minimum ${minW} mm`,
          });
        }
      }
    }

    // --- DFM-008: Silkscreen-to-Pad Clearance ---
    const copperLayer = copperData.find(l => l.role === copperRole && !l.unsupported);
    const mask = maskBySide[side];
    if (mask?.hasClear) {
      addSkipped('DFM-008', `${mask.file}: solder mask uses clear polarity (%LPC); silkscreen-to-pad check skipped`);
      silkSkipped8 = true;
      continue;
    }
    if (!copperLayer && (!mask || mask.unsupported)) {
      addSkipped('DFM-008', `${silkSrc.file}: no matching copper or solder mask layer on ${side} side`);
      silkSkipped8 = true;
      continue;
    }
    const unread = copperData.find(l => l.role === copperRole && l.unsupported);
    if (unread) {
      addSkippedLayer('DFM-008', unread);
      silkSkipped8 = true;
    }
    anySilkChecked8 = true;
    const rule8 = rules.silkscreenOnPad;
    const minClear = rule8.minPadClearanceMm;

    // Exposed pads: copper flashes overlapping mask openings (or all non-via flashes if no mask layer exists).
    const hasMask = Boolean(mask && !mask.unsupported && !mask.hasClear && mask.prims.length > 0);
    const exposedPads = copperLayer
      ? copperLayer.prims.filter(p => p.primType === 'flash' && (hasMask ? p.isExposed : !p.isViaFlash))
      : [];
    const padGrid = new SpatialGrid(1.5);
    exposedPads.forEach((p, i) => padGrid.insert(i, p.bbox));

    // Aggregate per pad / mask opening first so dedup is completely independent of primitive order.
    const padErrors = new Map(); // padIdx -> { x, y, note }
    const padReviews = new Map(); // padIdx -> { d, x, y }
    const maskOnlyErrors = new Map(); // maskIdx -> { x, y }

    for (const sp of silkBuilt.prims) {
      let minPadDist = Infinity;
      let padWitness = null;
      let nearestPadIdx = -1;
      for (const pIdx of padGrid.query(sp.bbox, minClear)) {
        const info = primDistInfo(sp, exposedPads[pIdx], minClear);
        if (info && info.d < minPadDist) {
          minPadDist = info.d;
          padWitness = info;
          nearestPadIdx = pIdx;
        }
      }
      let overlapsMask = false;
      let maskWitness = null;
      let nearestMaskIdx = -1;
      if (hasMask) {
        for (const mIdx of mask.grid.query(sp.bbox, 0.005)) {
          const info = primDistInfo(sp, mask.prims[mIdx], EPS);
          if (info && info.d <= EPS) {
            overlapsMask = true;
            maskWitness = info;
            nearestMaskIdx = mIdx;
            break;
          }
        }
      }

      if (padWitness) trackMin('minSilkToPadMm', minPadDist);
      if (minPadDist <= EPS || overlapsMask) {
        const w = padWitness && minPadDist <= EPS ? padWitness : maskWitness;
        const note = minPadDist <= EPS
          ? `Silkscreen overlaps exposed copper pad (distance 0 mm < ${minClear} mm)`
          : `Silkscreen overlaps solder mask opening (will be clipped at fabrication; min clearance ${minClear} mm)`;
        if (nearestPadIdx >= 0) {
          if (!padErrors.has(nearestPadIdx)) padErrors.set(nearestPadIdx, { x: w.x, y: w.y, note });
        } else if (nearestMaskIdx >= 0 && !maskOnlyErrors.has(nearestMaskIdx)) {
          maskOnlyErrors.set(nearestMaskIdx, { x: w.x, y: w.y, note });
        }
      } else if (minPadDist < minClear - EPS && nearestPadIdx >= 0) {
        const prev = padReviews.get(nearestPadIdx);
        if (!prev || minPadDist < prev.d) {
          padReviews.set(nearestPadIdx, { d: minPadDist, x: padWitness.x, y: padWitness.y });
        }
      }
    }

    for (const [pIdx, err] of padErrors.entries()) {
      addFinding({
        ruleId: 'DFM-008',
        severity: 'error',
        evidenceLevel: 'tool',
        layer: silkSrc.file,
        locationMm: { x: err.x, y: err.y },
        measured: 0,
        limit: minClear,
        limitSource: makeLimitSource(rule8, `minimum pad-to-silkscreen clearance (${minClear} mm)`, false),
        note: err.note,
        dedupKey: `DFM-008|error|${silkSrc.file}|pad:${pIdx}`,
      });
    }
    for (const [mIdx, err] of maskOnlyErrors.entries()) {
      addFinding({
        ruleId: 'DFM-008',
        severity: 'error',
        evidenceLevel: 'tool',
        layer: silkSrc.file,
        locationMm: { x: err.x, y: err.y },
        measured: 0,
        limit: minClear,
        limitSource: makeLimitSource(rule8, `minimum pad-to-silkscreen clearance (${minClear} mm)`, false),
        note: err.note,
        dedupKey: `DFM-008|error|${silkSrc.file}|mask:${mIdx}`,
      });
    }
    for (const [pIdx, rev] of padReviews.entries()) {
      if (padErrors.has(pIdx)) continue;
      // 0 < d < 0.15 mm without overlapping pad or solder mask opening -> review (需人工复核), NOT error
      addFinding({
        ruleId: 'DFM-008',
        severity: 'review',
        evidenceLevel: 'unverified',
        layer: silkSrc.file,
        locationMm: { x: rev.x, y: rev.y },
        measured: rev.d,
        limit: minClear,
        limitSource: makeLimitSource(rule8, `minimum pad-to-silkscreen clearance (${minClear} mm)`, false),
        note: `Silkscreen is ${round4(rev.d)} mm from exposed pad (< ${minClear} mm) without overlapping mask opening（需人工复核）`,
        dedupKey: `DFM-008|review|${silkSrc.file}|pad:${pIdx}`,
      });
    }
  }
  if (anySilkChecked8) checkedRules.add('DFM-008');
  else if (!silkSkipped8) addSkipped('DFM-008', 'no silkscreen layer found in Gerber pack');
  if (anySilkChecked9) checkedRules.add('DFM-009');
  else if (!silkSkipped9) addSkipped('DFM-009', 'no silkscreen layer found in Gerber pack');

  // =========================================================================
  // DFM-010: Solder Mask Bridge (exposed copper pad edge-to-edge, 1:1 opening)
  // =========================================================================
  const rule10 = rules.solderMaskBridge;
  const bridgeEff = lookupSolderMaskBridgeLimit(rule10, { copperOz, solderMaskColor });
  let anyBridgeChecked = false;
  let bridgeSkippedClear = false;

  for (const [side, copperRole] of [['top', 'top_copper'], ['bottom', 'bottom_copper']]) {
    const mask = maskBySide[side];
    const copperLayer = copperData.find(l => l.role === copperRole && !l.unsupported && !l.hasClear);
    if (mask?.hasClear) {
      addSkipped('DFM-010', `${mask.file}: solder mask uses clear polarity (%LPC); solder mask bridge check skipped`);
      bridgeSkippedClear = true;
      continue;
    }
    const present = copperData.find(l => l.role === copperRole);
    if (mask && present && (mask.unsupported || !copperLayer)) {
      addSkippedLayer('DFM-010', mask.unsupported ? mask : present);
      bridgeSkippedClear = true;
    }
    if (!mask || mask.unsupported || !copperLayer) continue;
    anyBridgeChecked = true;
    const exposedPads = copperLayer.prims.filter(p => p.primType === 'flash' && p.isExposed);
    const padGrid = new SpatialGrid(1.5);
    exposedPads.forEach((p, i) => padGrid.insert(i, p.bbox));

    const bridgeProbe = Math.max(bridgeEff.limit, 0.35);
    for (let i = 0; i < exposedPads.length; i++) {
      const a = exposedPads[i];
      const compA = dsu.find(a.id);
      for (const j of padGrid.query(a.bbox, bridgeProbe)) {
        if (j <= i) continue;
        const b = exposedPads[j];
        if (dsu.find(b.id) === compA) continue; // same net pads don't need a bridge between them
        const info = primDistInfo(a, b, bridgeProbe);
        if (!info) continue;
        trackMin('minSolderMaskBridgeMm', info.d);
        if (info.d < bridgeEff.limit - EPS) {
          addFinding({
            ruleId: 'DFM-010',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: copperLayer.file,
            locationMm: { x: info.x, y: info.y },
            measured: info.d,
            limit: bridgeEff.limit,
            limitSource: makeLimitSource(rule10, bridgeEff.condition, bridgeEff.inferred),
            note: bridgeEff.inferred
              ? `Exposed copper pad edge-to-edge gap ${round4(info.d)} mm is below inferred solder mask bridge limit ${bridgeEff.limit} mm (需人工复核)`
              : `Exposed copper pad edge-to-edge gap ${round4(info.d)} mm < ${bridgeEff.limit} mm required for solder mask bridge (${solderMaskColor}, ${copperOz} oz)`,
          });
        }
      }
    }
  }
  if (anyBridgeChecked) checkedRules.add('DFM-010');
  else if (!bridgeSkippedClear) addSkipped('DFM-010', 'requires matching outer copper and solder mask layers');

  // =========================================================================
  // DFM-011: Blind and Buried Vias (JLCPCB HDI, 4-24 layers)
  // =========================================================================
  const rule11 = rules.blindBuriedVias;
  if (rule11) {
    let dfm11Skipped = false;
    for (const meta of drills.drillFilesMeta) {
      if (meta.spanStatus === 'unknown_partial') {
        const msg = `${meta.file}: drill file hints blind/buried/backdrill but layer pair could not be decoded unambiguously`;
        for (const rId of ['DFM-003', 'DFM-004', 'DFM-005', 'DFM-006', 'DFM-011']) {
          addSkipped(rId, msg);
        }
        dfm11Skipped = true;
      } else if (
        effectiveLayers >= rule11.minLayers &&
        meta.drillRole !== 'npth' &&
        meta.spanStatus === 'unmarked' &&
        meta.holeCount > 0
      ) {
        addSkipped(
          'DFM-011',
          `${meta.file}: ${effectiveLayers}-layer drill file has no explicit Through/PTH/X2 layer-pair header or filename span; blind/buried check skipped rather than guessed`,
        );
        dfm11Skipped = true;
      }
    }

    const partialVias = drills.allPlated.filter(h => h.spanKind === 'blind' || h.spanKind === 'buried');
    if (partialVias.length === 0) {
      if (!dfm11Skipped) checkedRules.add('DFM-011');
    } else {
      checkedRules.add('DFM-011');
      const layerByIndex = new Map(copperData.filter(l => Number.isInteger(l.stackIndex)).map(l => [l.stackIndex, l]));
      const outlineGrid11 = outlineSegs.length > 0 ? new SpatialGrid(2.0) : null;
      if (outlineGrid11) outlineSegs.forEach((s, idx) => outlineGrid11.insert(idx, s.bbox));

      const layerCountUnsupported = effectiveLayers < rule11.minLayers || effectiveLayers > rule11.maxLayers;
      if (layerCountUnsupported) {
        for (const h of partialVias) {
          const spanLabel = `L${h.startLayer}-L${h.endLayer} (${h.spanKind})`;
          addFinding({
            ruleId: 'DFM-011',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: h.file,
            locationMm: { x: h.xMm, y: h.yMm },
            measured: effectiveLayers,
            unit: 'layers',
            limit: rule11.minLayers,
            limitSource: makeLimitSource(rule11, `JLCPCB HDI blind/buried vias require ${rule11.minLayers}-${rule11.maxLayers} layers`, false),
            note: `${h.spanKind === 'blind' ? 'Blind' : 'Buried'} via ${spanLabel} is not supported on ${effectiveLayers}-layer boards (JLCPCB HDI requires ${rule11.minLayers}-${rule11.maxLayers} layers)`,
          });
        }
      } else {
        if (effectiveLayers >= rule11.noHaslMinLayers && (surfaceFinish === 'hasl' || surfaceFinish === 'leadfree_hasl')) {
          const first = partialVias[0];
          addFinding({
            ruleId: 'DFM-011',
            severity: 'error',
            evidenceLevel: 'tool',
            layer: first.file,
            locationMm: { x: first.xMm, y: first.yMm },
            measured: effectiveLayers,
            unit: 'layers',
            limit: rule11.noHaslMinLayers,
            limitSource: makeLimitSource(rule11, `${rule11.noHaslMinLayers}+ layer FR-4/HDI boards do not support HASL surface finish`, false),
            note: `${effectiveLayers}-layer HDI board with blind/buried vias does not support ${surfaceFinish} surface finish (use ENIG or OSP)`,
            dedupKey: `DFM-011|noHasl|${effectiveLayers}`,
          });
        }

        const spanGroups = new Map();
        const skippedAnnularLayers = new Set();

        for (const h of partialVias) {
          const spanLabel = `L${h.startLayer}-L${h.endLayer} (${h.spanKind})`;
          if (h.outOfRange) {
            addFinding({
              ruleId: 'DFM-011',
              severity: 'error',
              evidenceLevel: 'tool',
              layer: h.file,
              locationMm: { x: h.xMm, y: h.yMm },
              measured: h.endLayer,
              unit: 'layers',
              limit: effectiveLayers,
              limitSource: makeLimitSource(rule11, `via layer span must fit within 1..${effectiveLayers}`, false),
              note: `${h.spanKind === 'blind' ? 'Blind' : 'Buried'} via ${spanLabel} exceeds board layer count (${effectiveLayers}L)`,
            });
            continue;
          }

          const gKey = `${h.file}|${h.spanKind}|${h.startLayer}-${h.endLayer}`;
          let grp = spanGroups.get(gKey);
          if (!grp) {
            grp = { file: h.file, spanKind: h.spanKind, startLayer: h.startLayer, endLayer: h.endLayer, count: 0, sample: h };
            spanGroups.set(gKey, grp);
          }
          grp.count += 1;

          // Diameter check
          if (!(h.diameterMm > 0)) {
            addSkipped('DFM-011', `${h.file}: ${spanLabel} hole at (${h.xMm}, ${h.yMm}) has no tool diameter`);
          } else if (h.spanKind === 'blind') {
            if (h.diameterMm < rule11.blind.minMm - EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'error',
                evidenceLevel: 'tool',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.blind.minMm,
                limitSource: makeLimitSource(rule11, `HDI blind via diameter (${rule11.blind.minMm}-${rule11.blind.standardMaxMm} mm; FAQ up to ${rule11.blind.extremeMaxMm} mm)`, false),
                note: `Blind via ${spanLabel} drill ${h.diameterMm} mm < minimum ${rule11.blind.minMm} mm`,
              });
            } else if (h.diameterMm > rule11.blind.extremeMaxMm + EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'error',
                evidenceLevel: 'tool',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.blind.extremeMaxMm,
                limitSource: makeLimitSource(rule11, `HDI blind via maximum laser diameter (${rule11.blind.extremeMaxMm} mm)`, false),
                note: `Blind via ${spanLabel} drill ${h.diameterMm} mm > maximum ${rule11.blind.extremeMaxMm} mm`,
              });
            } else if (h.diameterMm > rule11.blind.standardMaxMm + EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'review',
                evidenceLevel: 'unverified',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.blind.standardMaxMm,
                limitSource: makeLimitSource(rule11, `HDI blind via capability table upper bound ${rule11.blind.standardMaxMm} mm (FAQ Q1 allows up to ${rule11.blind.extremeMaxMm} mm)`, false),
                note: `Blind via ${spanLabel} drill ${h.diameterMm} mm exceeds ${rule11.blind.standardMaxMm} mm capability table bound (within ${rule11.blind.extremeMaxMm} mm FAQ limit; 需人工复核并确认厚径比 <= 1:1)`,
              });
            }
          } else {
            // Buried via
            if (h.diameterMm < rule11.buried.extremeMinMm - EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'error',
                evidenceLevel: 'tool',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.buried.extremeMinMm,
                limitSource: makeLimitSource(rule11, `HDI buried via minimum diameter (${rule11.buried.extremeMinMm} mm extreme / ${rule11.buried.standardMinMm} mm standard)`, false),
                note: `Buried via ${spanLabel} drill ${h.diameterMm} mm < minimum ${rule11.buried.extremeMinMm} mm`,
              });
            } else if (h.diameterMm > rule11.buried.maxMm + EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'error',
                evidenceLevel: 'tool',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.buried.maxMm,
                limitSource: makeLimitSource(rule11, `HDI buried via maximum diameter (${rule11.buried.maxMm} mm)`, false),
                note: `Buried via ${spanLabel} drill ${h.diameterMm} mm > maximum ${rule11.buried.maxMm} mm`,
              });
            } else if (h.diameterMm < rule11.buried.standardMinMm - EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'review',
                evidenceLevel: 'unverified',
                layer: h.file,
                locationMm: { x: h.xMm, y: h.yMm },
                measured: h.diameterMm,
                limit: rule11.buried.standardMinMm,
                limitSource: makeLimitSource(rule11, `HDI buried via standard minimum ${rule11.buried.standardMinMm} mm (${rule11.buried.extremeMinMm} mm extreme requires penetrated dielectric <= ${rule11.buried.extremeMaxDielectricMm} mm)`, false),
                note: `Buried via ${spanLabel} drill ${h.diameterMm} mm is in extreme range (${rule11.buried.extremeMinMm}-${rule11.buried.standardMinMm} mm; 需人工复核确认穿透介质厚 <= ${rule11.buried.extremeMaxDielectricMm} mm)`,
              });
            }
          }

          // Annular ring on start and end copper layers (>= 0.075 mm)
          if (h.diameterMm > 0) {
            for (const targetIdx of [h.startLayer, h.endLayer]) {
              const cLayer = layerByIndex.get(targetIdx);
              if (!cLayer || cLayer.unsupported || cLayer.hasClear) {
                const sKey = `${h.file}|L${targetIdx}`;
                if (!skippedAnnularLayers.has(sKey)) {
                  skippedAnnularLayers.add(sKey);
                  addSkipped(
                    'DFM-011',
                    `${h.file}: copper layer L${targetIdx} missing or unreadable (%LPC); blind/buried annular ring on L${targetIdx} skipped`,
                  );
                }
                continue;
              }
              let bestRing = -Infinity;
              for (const idx of cLayer.grid.query(h.bbox, 0.25)) {
                const p = cLayer.prims[idx];
                for (const part of p.parts) {
                  const ring = holeAnnularRingInPart(h, part);
                  if (ring > bestRing) bestRing = ring;
                }
              }
              const measured = bestRing === -Infinity ? 0 : Math.max(0, bestRing);
              trackMin('minAnnularRingMm', measured);
              if (measured < rule11.annularRingMinMm - EPS) {
                addFinding({
                  ruleId: 'DFM-011',
                  severity: 'error',
                  evidenceLevel: 'tool',
                  layer: cLayer.file,
                  locationMm: { x: h.xMm, y: h.yMm },
                  measured,
                  limit: rule11.annularRingMinMm,
                  limitSource: makeLimitSource(rule11, `HDI blind/buried via minimum annular ring (${rule11.annularRingMinMm} mm)`, false),
                  note: `${h.spanKind === 'blind' ? 'Blind' : 'Buried'} via ${spanLabel} annular ring ${round4(measured)} mm on ${cLayer.file} < ${rule11.annularRingMinMm} mm`,
                });
              }
            }
          }

          // Blind via to routed outline clearance (>= 0.35 mm)
          if (h.spanKind === 'blind' && outlineGrid11 && h.diameterMm > 0) {
            const limitEdge = rule11.blind.toRoutedEdgeMinMm;
            const holePart = { from: h.from, to: h.to, r: h.r, bbox: h.bbox };
            let minD = Infinity;
            let witness = null;
            for (const sIdx of outlineGrid11.query(h.bbox, Math.max(limitEdge, 0.5))) {
              const info = partDistInfo(holePart, outlineSegs[sIdx], Math.max(limitEdge, 0.5));
              if (info && info.d < minD) {
                minD = info.d;
                witness = info;
              }
            }
            if (witness && minD < limitEdge - EPS) {
              addFinding({
                ruleId: 'DFM-011',
                severity: 'error',
                evidenceLevel: 'tool',
                layer: outlineSrc.file,
                locationMm: { x: witness.x, y: witness.y },
                measured: minD,
                limit: limitEdge,
                limitSource: makeLimitSource(rule11, `HDI blind via to routed edge clearance (${limitEdge} mm)`, false),
                note: `Blind via ${spanLabel} edge-to-outline clearance ${round4(minD)} mm < ${limitEdge} mm`,
              });
            }
          }
        }

        // Emit one HDI process advisory per blind/buried layer-pair span
        for (const grp of spanGroups.values()) {
          const spanLabel = `L${grp.startLayer}-L${grp.endLayer} (${grp.spanKind})`;
          addFinding({
            ruleId: 'DFM-011',
            severity: 'review',
            evidenceLevel: 'unverified',
            layer: grp.file,
            locationMm: { x: grp.sample.xMm, y: grp.sample.yMm },
            measured: grp.count,
            unit: 'vias',
            limit: 0,
            limitSource: makeLimitSource(rule11, `HDI process confirmation for ${spanLabel}`, false),
            note: `Detected ${grp.count} ${grp.spanKind} via(s) on ${spanLabel} (e.g. (${round3(grp.sample.xMm)}, ${round3(grp.sample.yMm)}) mm): 下单时须勾选嘉立创 HDI 工艺（将加价、延长交期并走工程审单）`,
            dedupKey: `DFM-011|advisory|${grp.file}|${grp.spanKind}|${grp.startLayer}-${grp.endLayer}`,
          });
        }
      }
    }
  }

  // Sort findings deterministically: error first, then review/warning/info, then ruleId, layer, coords.
  const sevOrder = { error: 0, review: 1, warning: 2, info: 3 };
  findings.sort((a, b) =>
    (sevOrder[a.severity] ?? 9) - (sevOrder[b.severity] ?? 9) ||
    a.ruleId.localeCompare(b.ruleId) ||
    a.layer.localeCompare(b.layer) ||
    a.locationMm.x - b.locationMm.x ||
    a.locationMm.y - b.locationMm.y,
  );

  const summary = {
    error: findings.filter(f => f.severity === 'error').length,
    review: findings.filter(f => f.severity === 'review').length,
    warning: findings.filter(f => f.severity === 'warning').length,
    info: findings.filter(f => f.severity === 'info').length,
    total: findings.length,
    rulesChecked: checkedRules.size,
    rulesSkipped: new Set(skippedChecks.map(s => s.ruleId)).size,
  };

  let status = 'pass';
  if (summary.error > 0) status = 'fail';
  else if (skippedChecks.length > 0) status = 'incomplete';
  else if (summary.review > 0 || limitsOverdue) status = 'review';

  return {
    schemaVersion: 1,
    status,
    packId: doc.packId,
    packVersion: doc.packVersion,
    snapshotDate: doc.snapshotDate,
    reviewBy: doc.reviewBy,
    limitsSha256,
    limitsSource,
    ...(limitsOverdue ? { limitsOverdue } : {}),
    parameters: {
      layers: effectiveLayers,
      layersSource,
      copperOz,
      innerCopperOz,
      boardThicknessMm,
      solderMaskColor,
      surfaceFinish,
      edgeType,
    },
    deduplicatedViaCount: drills.deduplicatedViaCount,
    summary,
    findings,
    skippedChecks,
    measurements,
    disclaimer: DFM_DISCLAIMER,
    elapsedMs: Number((performance.now() - t0).toFixed(2)),
  };
}

/** Build NextEDA 6-grade evidence suggestions tying the DFM run to input files and pack version/hash. */
export function dfmSuggestedEvidence(result, exports = []) {
  const own = result.limitsSource === 'bundled' ? '' : '，自定义限值';
  const packTag = `${result.packId}@${result.packVersion}:${result.limitsSha256.slice(0, 12)}${own}`;
  const read = exports.map(e => `${e.path.split(/[\\/]/).pop()}:${String(e.sha256).slice(0, 12)}`).join(', ');
  const refOf = prefix => (read ? `${prefix} [${packTag}] (${read})` : `${prefix} [${packTag}]`);
  const files = exports.map(e => e.path);
  const whole = { reference: refOf('mfg_dfm_check'), files };
  const entries = [];
  for (const f of result.findings.filter(x => x.severity === 'error').slice(0, 20)) {
    entries.push({
      subject: `${f.ruleId} on ${f.layer} at (${f.locationMm.x}, ${f.locationMm.y}) mm`,
      verdict: 'fail',
      reference: refOf(`mfg_dfm_check ${f.ruleId}`),
      files,
    });
  }
  const omittedErrors = result.summary.error - Math.min(20, result.summary.error);
  if (omittedErrors > 0) {
    entries.push({ subject: `另有 ${omittedErrors} 条 DFM 错误未列在这里，见 dfm.json`, verdict: 'fail', ...whole });
  }
  if (result.skippedChecks.length > 0) {
    const ids = [...new Set(result.skippedChecks.map(s => s.ruleId))].join('、');
    entries.push({ subject: `未检查的 DFM 规则：${ids}`, verdict: 'unverified', ...whole, dependsOn: [] });
  }
  if (result.summary.review > 0) {
    const ids = [...new Set(result.findings.filter(x => x.severity === 'review').map(x => x.ruleId))].join('、');
    entries.push({ subject: `需人工复核的 DFM 项（${result.summary.review} 条）：${ids}`, verdict: 'unverified', ...whole, dependsOn: [] });
  }
  if (result.limitsOverdue) {
    entries.push({ subject: result.limitsOverdue, verdict: 'unverified', ...whole, dependsOn: [] });
  }
  return [...entries, whole];
}

/** Render a concise offline Markdown report for the run directory. */
export function formatDfmMarkdown(result) {
  const lines = [
    '# JLCPCB DFM Pre-Check Report',
    '',
    `> **声明 / Disclaimer**: ${result.disclaimer}`,
    '',
    `- **Status**: \`${result.status}\``,
    `- **Limits Pack**: \`${result.packId}@${result.packVersion}\` (SHA-256 \`${result.limitsSha256.slice(0, 16)}\`, snapshot \`${result.snapshotDate}\`, reviewBy \`${result.reviewBy}\`, source \`${result.limitsSource}\`)`,
    `- **Parameters**: ${result.parameters.layers}L (${result.parameters.layersSource}), outer ${result.parameters.copperOz} oz, inner ${result.parameters.innerCopperOz} oz, thickness ${result.parameters.boardThicknessMm} mm, mask \`${result.parameters.solderMaskColor}\`, finish \`${result.parameters.surfaceFinish}\`, edge \`${result.parameters.edgeType}\``,
    `- **Summary**: ${result.summary.error} error(s), ${result.summary.review} review(s), ${result.summary.warning} warning(s), ${result.summary.rulesChecked} rule(s) checked, ${result.summary.rulesSkipped} rule(s) skipped (${result.elapsedMs} ms)`,
  ];
  if (result.limitsOverdue) {
    lines.push(`- **Overdue Warning**: ${result.limitsOverdue}`);
  }
  lines.push('');
  if (result.findings.length === 0) {
    lines.push('No DFM findings.');
  } else {
    lines.push('## Findings', '');
    lines.push('| Rule | Severity | Evidence | Layer | Location (mm) | Measured | Limit | Inferred | Note |');
    lines.push('| --- | --- | --- | --- | --- | --- | --- | --- | --- |');
    for (const f of result.findings) {
      const esc = s => String(s).replace(/\|/g, '\\|');
      lines.push(
        `| ${f.ruleId} | ${f.severity} | ${f.evidenceLevel} | ${esc(f.layer)} | (${f.locationMm.x}, ${f.locationMm.y}) | ${f.measured} ${f.unit} | ${f.limit} ${f.unit} | ${f.limitSource.inferred ? 'yes' : 'no'} | ${esc(f.note)} |`,
      );
    }
  }
  if (result.skippedChecks.length > 0) {
    lines.push('', '## Skipped Checks (unverified)', '');
    for (const s of result.skippedChecks) {
      lines.push(`- \`${s.ruleId}\` (${s.evidenceLevel}): ${s.reason}`);
    }
  }
  lines.push('');
  return lines.join('\n');
}
