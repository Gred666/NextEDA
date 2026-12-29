// Geometric signal-integrity & controlled-impedance board checker (SI-000 through SI-005).
// Enforces honest unverified degradation whenever required geometry fields are absent.
import { resolveStackup, solveImpedance, stackupReview } from './solver.mjs';
import { extractCopperFromGerberZip } from './gerber-copper.mjs';
import { planeGaps } from './plane-gaps.mjs';
import { describeGrade, gradeBreak } from './signal-speed.mjs';

export const PROVENANCE_NOTICE =
  'Controlled-impedance calculations and geometric return-path checks are deterministic tool outputs based on the referenced stackup snapshot; ' +
  'confirm final trace widths with the fabrication house and calibrate against physical TDR coupon measurements (SI-005).';

export const PROVISIONAL_STITCH_VIA_MM = 1.5;
/** What the sources that do give a distance ask for, center to center. */
const PUBLISHED_STITCH_VIA =
  'TI asks for 5.08 mm (200 mil) in SPRAAR7J section 2.4, and for 1.27 mm (50 mil) with its DS320PR redrivers in SNLA426 section 19';
const SPEED_HINT = ' If the signal is slower, give constraints.nets[].speed with the document and page that say so.';

/**
 * How far past a via's copper its clearance ring in a plane may reach and still count as that ring (#345).
 * On the official four-layer board the USB_DP trace's points inside its own via's ring lay 0 to 0.46 mm from
 * the via centre, and inside its partner USB_DM via's ring 0.56 to 0.59 mm; a wider void is treated as a split.
 */
const OWN_VIA_CLEARANCE_MM = 0.5;

function isGroundNet(name) {
  return /^(a|d|p|s)?gnd\d*$|^vss\d*$|^0v$/i.test(String(name ?? '').trim());
}

function normLayer(layer, layerCount = 4) {
  const s = String(layer ?? '').trim().toUpperCase();
  if (s === 'TOP' || s === 'TOPLAYER' || s === 'F.CU') return 'L1';
  if (s === 'BOTTOM' || s === 'BOTTOMLAYER' || s === 'B.CU') return `L${layerCount}`;
  if (/^\d+$/.test(s)) return `L${Number(s)}`;
  const mIn = s.match(/^(?:IN|INNER)(\d+)(?:\.CU)?$/);
  if (mIn) return `L${Number(mIn[1]) + 1}`;
  return s;
}

function adjacentReferenceLayer(signalLayer, stackup) {
  const L = normLayer(signalLayer, stackup.layerCount);
  const m = L.match(/^L(\d+)$/);
  if (!m) return null;
  const idx = Number(m[1]) - 1;
  if (Array.isArray(stackup.layerRoles) && stackup.layerRoles.length === stackup.layerCount) {
    const isPlaneRole = r => typeof r === 'string' && (r.includes('plane') || r.includes('gnd'));
    if (idx + 1 < stackup.layerCount && isPlaneRole(stackup.layerRoles[idx + 1])) return `L${idx + 2}`;
    if (idx - 1 >= 0 && isPlaneRole(stackup.layerRoles[idx - 1])) return `L${idx}`;
  }
  if (stackup.layerCount === 4) {
    if (L === 'L1') return 'L2';
    if (L === 'L4') return 'L3';
  }
  if (stackup.layerCount === 2) {
    if (L === 'L1') return 'L2';
    if (L === 'L2') return 'L1';
  }
  return null;
}

function assertFinite(val, label) {
  if (typeof val !== 'number' || !Number.isFinite(val)) {
    throw new Error(`${label} must be a finite number`);
  }
  return val;
}

function assertPositive(val, label) {
  if (typeof val !== 'number' || !Number.isFinite(val) || val <= 0) {
    throw new Error(`${label} must be a positive finite number`);
  }
  return val;
}

function normalizeRect(raw, label) {
  const r = raw?.rect ?? raw;
  const minX = Number(r?.minX);
  const minY = Number(r?.minY);
  const maxX = Number(r?.maxX);
  const maxY = Number(r?.maxY);
  if (!Number.isFinite(minX) || !Number.isFinite(minY) || !Number.isFinite(maxX) || !Number.isFinite(maxY)) {
    throw new Error(`${label} must have finite minX, minY, maxX, maxY coordinates`);
  }
  if (minX > maxX || minY > maxY) {
    throw new Error(`${label} has reversed bounds (minX > maxX or minY > maxY)`);
  }
  return { minX, minY, maxX, maxY };
}

function rectOfShape(shape) {
  const r = shape?.rect ?? shape;
  if (r && r.minX !== undefined && r.maxX !== undefined && r.minY !== undefined && r.maxY !== undefined) {
    const minX = Number(r.minX), maxX = Number(r.maxX), minY = Number(r.minY), maxY = Number(r.maxY);
    if (Number.isFinite(minX) && Number.isFinite(maxX) && Number.isFinite(minY) && Number.isFinite(maxY)) {
      return { minX, minY, maxX, maxY };
    }
  }
  return null;
}

function pointInRect(x, y, rect, padX = 0, padY = padX) {
  return (
    x >= rect.minX - padX &&
    x <= rect.maxX + padX &&
    y >= rect.minY - padY &&
    y <= rect.maxY + padY
  );
}

function shapeCoversRect(shape, targetRect) {
  const sr = rectOfShape(shape);
  if (sr) {
    return sr.minX <= targetRect.minX && sr.maxX >= targetRect.maxX && sr.minY <= targetRect.minY && sr.maxY >= targetRect.maxY;
  }
  const poly = Array.isArray(shape?.polygon) ? shape.polygon : Array.isArray(shape) ? shape : null;
  if (poly && poly.length >= 3) {
    const corners = [
      [targetRect.minX, targetRect.minY],
      [targetRect.maxX, targetRect.minY],
      [targetRect.maxX, targetRect.maxY],
      [targetRect.minX, targetRect.maxY],
    ];
    return corners.every(([cx, cy]) => pointInPolygon(cx, cy, poly));
  }
  return false;
}

/** The corners of a rectangle or polygon shape as {x, y}, or [] for anything else. */
function shapePoints(shape) {
  const r = rectOfShape(shape);
  if (r) return [{ x: r.minX, y: r.minY }, { x: r.maxX, y: r.minY }, { x: r.maxX, y: r.maxY }, { x: r.minX, y: r.maxY }];
  const poly = Array.isArray(shape?.polygon) ? shape.polygon : Array.isArray(shape) ? shape : null;
  if (!poly || poly.length < 3) return [];
  return poly.map(pt => ({ x: Number(pt.xMm ?? pt.x ?? pt[0]), y: Number(pt.yMm ?? pt.y ?? pt[1]) }));
}

function boundsOf(points) {
  const xs = points.map(p => p.x);
  const ys = points.map(p => p.y);
  return { minX: Math.min(...xs), maxX: Math.max(...xs), minY: Math.min(...ys), maxY: Math.max(...ys) };
}

/** Ray-casting point-in-polygon test. */
function pointInPolygon(x, y, poly) {
  if (!Array.isArray(poly) || poly.length < 3) return false;
  let inside = false;
  for (let i = 0, j = poly.length - 1; i < poly.length; j = i++) {
    const xi = poly[i].xMm ?? poly[i].x ?? poly[i][0];
    const yi = poly[i].yMm ?? poly[i].y ?? poly[i][1];
    const xj = poly[j].xMm ?? poly[j].x ?? poly[j][0];
    const yj = poly[j].yMm ?? poly[j].y ?? poly[j][1];
    const intersect = (yi > y) !== (yj > y) && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi;
    if (intersect) inside = !inside;
  }
  return inside;
}

function shapeContainsPoint(shape, x, y) {
  if (shape.rect) return pointInRect(x, y, shape.rect);
  if (shape.minX !== undefined && shape.maxX !== undefined && shape.minY !== undefined && shape.maxY !== undefined) {
    return pointInRect(x, y, shape);
  }
  if (Array.isArray(shape.polygon)) return pointInPolygon(x, y, shape.polygon);
  if (Array.isArray(shape)) return pointInPolygon(x, y, shape);
  return false;
}

function segmentIntersectsRect(x1, y1, x2, y2, rect, pad = 0) {
  const minX = rect.minX - pad, maxX = rect.maxX + pad;
  const minY = rect.minY - pad, maxY = rect.maxY + pad;
  // Liang-Barsky clipping
  const dx = x2 - x1;
  const dy = y2 - y1;
  let t0 = 0, t1 = 1;
  const p = [-dx, dx, -dy, dy];
  const q = [x1 - minX, maxX - x1, y1 - minY, maxY - y1];
  for (let i = 0; i < 4; i++) {
    if (Math.abs(p[i]) < 1e-12) {
      if (q[i] < 0) return false;
    } else {
      const r = q[i] / p[i];
      if (p[i] < 0) {
        if (r > t1) return false;
        if (r > t0) t0 = r;
      } else {
        if (r < t0) return false;
        if (r < t1) t1 = r;
      }
    }
  }
  return t0 <= t1;
}

function polygonIntersectsRect(poly, rect) {
  if (!Array.isArray(poly) || poly.length < 3) return false;
  // 1) Any polygon vertex inside rect
  for (const pt of poly) {
    const x = pt.xMm ?? pt.x ?? pt[0];
    const y = pt.yMm ?? pt.y ?? pt[1];
    if (pointInRect(x, y, rect)) return true;
  }
  // 2) Any rect corner inside polygon
  const corners = [
    [rect.minX, rect.minY],
    [rect.maxX, rect.minY],
    [rect.maxX, rect.maxY],
    [rect.minX, rect.maxY],
  ];
  for (const [cx, cy] of corners) {
    if (pointInPolygon(cx, cy, poly)) return true;
  }
  // 3) Any polygon edge intersects rect
  for (let i = 0; i < poly.length; i++) {
    const a = poly[i];
    const b = poly[(i + 1) % poly.length];
    const x1 = a.xMm ?? a.x ?? a[0];
    const y1 = a.yMm ?? a.y ?? a[1];
    const x2 = b.xMm ?? b.x ?? b[0];
    const y2 = b.yMm ?? b.y ?? b[1];
    if (segmentIntersectsRect(x1, y1, x2, y2, rect)) return true;
  }
  return false;
}

function rectsOverlap(a, b) {
  return a.minX <= b.maxX && a.maxX >= b.minX && a.minY <= b.maxY && a.maxY >= b.minY;
}

/**
 * Run SI-000 through SI-005 board checks.
 */
export function checkBoard({
  stackupId = 'JLC04161H-3313',
  stackup: customStackup = null,
  constraints = {},
  pcbGeometry = null,
  gerberZip = null,
  measuredCoupons = null,
  mode = 'fast',
  today,
}) {
  if (!constraints || typeof constraints !== 'object' || Array.isArray(constraints)) {
    throw new Error('constraints must be a JSON object');
  }
  if (mode !== 'fast' && mode !== 'signoff') {
    throw new Error(`unsupported mode "${String(mode)}"; expected "fast" or "signoff"`);
  }
  const st = resolveStackup(stackupId, customStackup);
  const findings = [];
  const skippedChecks = [];
  const impedanceEvaluations = [];
  const couponCalibrations = [];
  const solveCache = new Map();
  let seq = 1;

  const solveMemo = params => {
    const key = JSON.stringify([
      params.topology,
      Number(params.widthMm),
      params.spacingMm ?? null,
      params.gapMm ?? null,
      params.solderMaskEnabled ?? true,
      params.mode ?? mode,
      params.calibrationOffsetPct ?? 0,
    ]);
    let hit = solveCache.get(key);
    if (!hit) {
      hit = solveImpedance({
        stackupId: st.id,
        stackup: customStackup,
        ...params,
      });
      solveCache.set(key, hit);
    }
    return hit;
  };

  const addFinding = (ruleId, severity, title, observation, suggestion, extra = {}) => {
    findings.push({
      id: `SI-${String(seq++).padStart(4, '0')}`,
      ruleId,
      severity,
      title,
      observation,
      suggestion,
      evidenceSource: extra.evidenceSource ?? 'tool',
      ...extra,
    });
  };

  const addSkipped = (checkId, reason) => {
    skippedChecks.push({ checkId, reason, evidenceSource: 'unverified' });
  };

  const highSpeedRules = Array.isArray(constraints.nets) ? constraints.nets : [];
  const highSpeedNetSet = new Set();
  // The nets whose vias make up a net's own layer transition: the net itself and, for a differential
  // pair, its partner (the two vias of a pair change layer side by side, often in one shared antipad).
  const transitionNets = new Map();
  for (const r of highSpeedRules) {
    if (r?.net) highSpeedNetSet.add(r.net);
    if (Array.isArray(r?.nets)) for (const n of r.nets) highSpeedNetSet.add(n);
    if (Array.isArray(r?.nets) && /^diff/i.test(String(r.topology ?? ''))) {
      for (const n of r.nets) transitionNets.set(n, new Set(r.nets));
    }
  }

  const traces = Array.isArray(pcbGeometry?.traces) ? pcbGeometry.traces : null;
  const planes = Array.isArray(pcbGeometry?.planes) ? pcbGeometry.planes : null;
  const vias = Array.isArray(pcbGeometry?.vias) ? pcbGeometry.vias : null;
  const pads = Array.isArray(pcbGeometry?.pads) ? pcbGeometry.pads : null;

  // Validate coordinates on provided geometry primitives so NaN/malformed inputs never pass silently
  if (traces) {
    for (let idx = 0; idx < traces.length; idx++) {
      const tr = traces[idx];
      assertFinite(Number(tr?.x1Mm), `traces[${idx}].x1Mm coordinate`);
      assertFinite(Number(tr?.y1Mm), `traces[${idx}].y1Mm coordinate`);
      assertFinite(Number(tr?.x2Mm), `traces[${idx}].x2Mm coordinate`);
      assertFinite(Number(tr?.y2Mm), `traces[${idx}].y2Mm coordinate`);
    }
  }
  if (vias) {
    for (let idx = 0; idx < vias.length; idx++) {
      const v = vias[idx];
      assertFinite(Number(v?.xMm), `vias[${idx}].xMm coordinate`);
      assertFinite(Number(v?.yMm), `vias[${idx}].yMm coordinate`);
    }
  }
  if (pads) {
    for (let idx = 0; idx < pads.length; idx++) {
      const p = pads[idx];
      assertFinite(Number(p?.xMm), `pads[${idx}].xMm coordinate`);
      assertFinite(Number(p?.yMm), `pads[${idx}].yMm coordinate`);
    }
  }

  const tracesHaveNets = traces !== null && (traces.length === 0 || traces.some(t => t?.net != null && String(t.net).trim() !== ''));
  const viasHaveNets = vias !== null && (vias.length === 0 || vias.some(v => v?.net != null && String(v.net).trim() !== ''));

  // Stackup consistency check if pcbGeometry declares layerCount
  if (pcbGeometry?.layerCount != null && Number(pcbGeometry.layerCount) !== st.layerCount) {
    addFinding(
      'SI-004',
      'P0',
      'Board layer count mismatches target stackup',
      `Board geometry declares ${pcbGeometry.layerCount} layer(s), but selected stackup ${st.id} is ${st.layerCount}-layer.`,
      'Align PCB layer count with the selected controlled-impedance stackup.',
    );
  }

  /** The net rules that name a net, and the slower of the materials around a trace: how SI-001 and SI-002 are graded. */
  const rulesOf = net => highSpeedRules.filter(r => r?.net === net || (Array.isArray(r?.nets) && r.nets.includes(net)));
  const dielectricConstant = Math.max(...[st.prepregDk, st.coreDk].filter(Number.isFinite));

  // --- SI-000: High-speed trace routed on internal reference plane layer ---
  const planeLayerNames = new Set();
  if (Array.isArray(st.layerRoles)) {
    st.layerRoles.forEach((role, idx) => {
      if (typeof role === 'string' && (role.includes('plane') || role.includes('gnd'))) planeLayerNames.add(`L${idx + 1}`);
    });
  }
  if (!traces) {
    addSkipped('SI-000', 'pcbGeometry.traces not provided; plane-layer routing check skipped');
  } else if (!tracesHaveNets) {
    addSkipped('SI-000', 'pcbGeometry.traces lack net attribution; plane-layer routing check skipped');
  } else if (highSpeedNetSet.size === 0) {
    addSkipped('SI-000', 'constraints.nets is empty; no controlled-impedance nets specified');
  } else {
    for (const tr of traces) {
      if (!highSpeedNetSet.has(tr.net)) continue;
      const layer = normLayer(tr.layer, st.layerCount);
      if (planeLayerNames.has(layer)) {
        addFinding(
          'SI-000',
          'P0',
          'High-speed trace routed on internal reference plane layer',
          `Net "${tr.net}" has a trace segment on ${layer} (${tr.x1Mm},${tr.y1Mm})->(${tr.x2Mm},${tr.y2Mm}) mm, which is reserved as a reference plane in ${st.id}.`,
          'Route controlled-impedance signals on outer signal layers (L1/L4) adjacent to solid reference planes.',
          { net: tr.net, layer },
        );
      }
    }
  }

  // --- SI-001: Reference plane split / void crossing ---
  if (!traces || !planes) {
    addSkipped('SI-001', 'pcbGeometry.traces and pcbGeometry.planes are required for reference plane continuity check');
  } else if (!tracesHaveNets) {
    addSkipped('SI-001', 'pcbGeometry.traces lack net attribution; reference plane continuity check skipped');
  } else if (highSpeedNetSet.size === 0) {
    addSkipped('SI-001', 'constraints.nets is empty; reference plane continuity check skipped');
  } else {
    const refPlanesByLayer = new Map();
    for (const pl of planes) {
      if (pl.net && !isGroundNet(pl.net)) continue;
      const L = normLayer(pl.layer, st.layerCount);
      if (!refPlanesByLayer.has(L)) refPlanesByLayer.set(L, []);
      refPlanesByLayer.get(L).push(pl);
    }

    // A trace that changes layer ends on its own via, and the plane has a clearance ring around that via;
    // a differential pair changes layer on two vias side by side, so each trace also passes its partner's
    // ring, or one oval antipad shared by both (TI SSZTCM4 recommends it). Such a void is the transition,
    // whose return path SI-002 checks through stitching vias, not a split (#345): it holds a via of the
    // trace's own net or pair partner, and each of its points lies within OWN_VIA_CLEARANCE_MM past the
    // copper of one of those vias. Rings around any other net's via, and wider voids, still count.
    const transitionRing = (voidShape, net) => {
      const nets = transitionNets.get(net) ?? new Set([net]);
      const inside = (vias ?? []).flatMap(v => {
        if (!nets.has(v?.net)) return [];
        const x = Number(v.xMm);
        const y = Number(v.yMm);
        if (!shapeContainsPoint(voidShape, x, y)) return [];
        const outer = Number(v.outerDiameterMm ?? (v.radiusMm != null ? 2 * v.radiusMm : NaN));
        return [{ x, y, reach: (Number.isFinite(outer) ? outer / 2 : 0) + OWN_VIA_CLEARANCE_MM }];
      });
      const points = shapePoints(voidShape);
      return (
        inside.length > 0 &&
        points.length > 0 &&
        points.every(pt => inside.some(v => Math.hypot(pt.x - v.x, pt.y - v.y) <= v.reach + 1e-9))
      );
    };
    const isCovered = (refLayer, px, py, net) =>
      (refPlanesByLayer.get(refLayer) ?? []).some(pl => {
        if (!shapeContainsPoint(pl, px, py)) return false;
        const voids = Array.isArray(pl.voids) ? pl.voids : [];
        return voids.every(v => !shapeContainsPoint(v, px, py) || transitionRing(v, net));
      });
    const outlines = new Map();
    const outlinesOf = refLayer => {
      if (!outlines.has(refLayer)) {
        const shapes = (refPlanesByLayer.get(refLayer) ?? []).flatMap(pl => [pl, ...(Array.isArray(pl.voids) ? pl.voids : [])]);
        outlines.set(refLayer, shapes.map(shapePoints).filter(points => points.length).map(points => ({ points, bounds: boundsOf(points) })));
      }
      return outlines.get(refLayer);
    };
    const mm = value => Number(value.toFixed(2));
    for (const place of planeGaps({
      traces, nets: highSpeedNetSet, outlinesOf, isCovered,
      referenceOf: trace => adjacentReferenceLayer(normLayer(trace.layer, st.layerCount), st),
    })) {
      const gaps = place.gaps.map(gap => ({ ...gap, ...gradeBreak(rulesOf(gap.net), gap.longestMm, dielectricConstant, 'P0') }));
      const worst = gaps.reduce((x, y) => (y.severity < x.severity || (y.severity === x.severity && y.longestMm > x.longestMm) ? y : x));
      const refLayer = place.layers.join(' and ');
      const grade = describeGrade(worst, worst.net, 'Along the longest gap');
      const { minX, minY, maxX, maxY } = place.box;
      addFinding(
        'SI-001',
        worst.severity,
        'High-speed trace crosses reference plane split or void',
        `Between (${mm(minX)}, ${mm(minY)}) and (${mm(maxX)}, ${mm(maxY)}) mm there is no GND reference copper on ${place.layers.join(' or ')} under ` +
          `${gaps.map(g => `"${g.net}" (longest gap ${mm(g.longestMm)} mm, ${mm(g.totalMm)} mm in all)`).join(' and ')}. ` +
          grade.text +
          (worst.severity === 'P2'
            ? ' That is a small part of the edge, but not a clean result: layout guides such as the Espressif ESP32-C3 hardware design guidelines ' +
              'ask for a continuous reference plane under USB, and what the gap does to radiated emission has not been verified.'
            : ''),
        `Bridge the split or reroute so that ${gaps.map(g => `"${g.net}"`).join(' and ')} stay continuously over solid GND copper on ${refLayer}.` +
          (worst.speed ? '' : SPEED_HINT),
        {
          net: gaps.map(g => g.net).join(', '),
          refLayer,
          locationMm: { xMm: Number(worst.middle.x.toFixed(3)), yMm: Number(worst.middle.y.toFixed(3)) },
          boxMm: { minX: mm(minX), minY: mm(minY), maxX: mm(maxX), maxY: mm(maxY) },
          gaps: gaps.map(g => ({ net: g.net, longestMm: mm(g.longestMm), totalMm: mm(g.totalMm) })),
          ...grade.fields,
        },
      );
    }
  }

  // --- SI-002: Layer-transition stitching GND via distance ---
  const stitchLimitMm = assertPositive(
    Number(constraints.maxStitchViaDistanceMm ?? PROVISIONAL_STITCH_VIA_MM),
    'constraints.maxStitchViaDistanceMm',
  );
  const thresholdLocked = constraints.stitchViaThresholdLocked === true;
  const stitchLimit =
    `limit ${stitchLimitMm} mm, ` +
    (thresholdLocked
      ? 'locked in the constraints'
      : constraints.maxStitchViaDistanceMm != null
        ? 'provisional: given in the constraints without being locked'
        : `provisional: no source gives this number. ${PUBLISHED_STITCH_VIA}`);
  if (!vias) {
    addSkipped('SI-002', 'pcbGeometry.vias not provided; layer-transition stitching GND via check skipped');
  } else if (!viasHaveNets) {
    addSkipped('SI-002', 'pcbGeometry.vias lack net attribution; layer-transition stitching GND via check skipped');
  } else if (highSpeedNetSet.size === 0) {
    addSkipped('SI-002', 'constraints.nets is empty; stitching via check skipped');
  } else {
    const gndVias = vias.filter(v => isGroundNet(v.net));
    const sigVias = vias.filter(v => highSpeedNetSet.has(v.net));
    if (sigVias.length > 0 && gndVias.length === 0) {
      addFinding(
        'SI-002',
        thresholdLocked ? 'P0' : 'P1',
        'High-speed layer transition has no GND stitching vias',
        `${sigVias.length} high-speed signal via(s) found (e.g., ${sigVias[0].net} at (${sigVias[0].xMm}, ${sigVias[0].yMm}) mm) with 0 GND vias on the board.`,
        `Place a GND stitching via within ${stitchLimitMm} mm of every high-speed layer transition.`,
        {
          net: sigVias[0].net,
          locationMm: { xMm: sigVias[0].xMm, yMm: sigVias[0].yMm },
          thresholdMm: stitchLimitMm,
          thresholdStatus: thresholdLocked ? 'locked' : 'provisional',
          thresholdEvidenceSource: thresholdLocked ? 'user' : 'unverified',
        },
      );
    } else {
      for (const sv of sigVias) {
        let minDist = Infinity;
        for (const gv of gndVias) {
          const d = Math.hypot(sv.xMm - gv.xMm, sv.yMm - gv.yMm);
          if (d < minDist) minDist = d;
        }
        if (minDist > stitchLimitMm) {
          // The return current goes to the ground via on one plane and comes back on the other. A limit the user locked
          // is theirs to set; one nobody locked does not make a finding P1 where the speed says the detour is short.
          const judged = gradeBreak(rulesOf(sv.net), minDist, dielectricConstant, 'P1');
          const grade = describeGrade(judged, sv.net, 'Over the detour to that via');
          const severity = thresholdLocked ? 'P0' : judged.severity;
          addFinding(
            'SI-002',
            severity,
            'High-speed layer transition lacks nearby GND stitching via',
            `Signal via on "${sv.net}" at (${sv.xMm}, ${sv.yMm}) mm is ${minDist.toFixed(2)} mm from the nearest GND via (${stitchLimit}). ${grade.text}` +
              (severity === 'P2'
                ? ' That is a small part of the edge, but not a clean result: the Espressif ESP32-C3 hardware design guidelines ask for a pair of ' +
                  'ground return vias at every layer change of a USB pair, and what the detour does to radiated emission has not been verified.'
                : ''),
            `Add a GND stitching via within ${stitchLimitMm} mm, so that the return current can change layers with the signal.` +
              (judged.speed || thresholdLocked ? '' : SPEED_HINT),
            {
              net: sv.net,
              locationMm: { xMm: sv.xMm, yMm: sv.yMm },
              measuredDistanceMm: Number(minDist.toFixed(3)),
              thresholdMm: stitchLimitMm,
              thresholdStatus: thresholdLocked ? 'locked' : 'provisional',
              thresholdEvidenceSource: thresholdLocked ? 'user' : 'unverified',
              ...grade.fields,
            },
          );
        }
      }
    }
  }

  // --- SI-003: All-layer antenna keepout copper check (supports pcbGeometry OR direct gerberZip) ---
  const keepouts = Array.isArray(constraints.antennaKeepouts) ? constraints.antennaKeepouts : [];
  const normalizedKeepouts = keepouts.map((ko, idx) => ({
    name: ko?.name ?? `antenna_keepout_${idx + 1}`,
    rect: normalizeRect(ko, `antennaKeepouts[${idx}] keepout`),
  }));
  const gerberCopper = gerberZip && normalizedKeepouts.length > 0 ? extractCopperFromGerberZip(gerberZip, st.layerCount) : null;
  const hasAnyCopperSource = Boolean(
    traces !== null || planes !== null || pads !== null || vias !== null || (gerberCopper && gerberCopper.length > 0),
  );

  if (normalizedKeepouts.length === 0) {
    addSkipped('SI-003', 'constraints.antennaKeepouts not provided; antenna keepout clearance check skipped');
  } else if (!hasAnyCopperSource) {
    addSkipped('SI-003', 'no copper geometry (traces/planes/pads/vias) or copper Gerber layers provided; antenna keepout check skipped');
  } else {
    for (const { name, rect } of normalizedKeepouts) {
      const offendingLayers = new Set();
      const details = [];

      // Check pcbGeometry traces, planes, pads, and vias across ALL layers
      if (traces) {
        for (const tr of traces) {
          if (segmentIntersectsRect(tr.x1Mm, tr.y1Mm, tr.x2Mm, tr.y2Mm, rect, (tr.widthMm ?? 0) * 0.5)) {
            const L = normLayer(tr.layer, st.layerCount);
            offendingLayers.add(L);
            details.push(`trace(${tr.net ?? '?'} on ${L})`);
          }
        }
      }
      if (planes) {
        for (const pl of planes) {
          const L = normLayer(pl.layer, st.layerCount);
          const voids = Array.isArray(pl.voids) ? pl.voids : [];
          let intrudes = false;
          const pr = rectOfShape(pl);
          if (pr) {
            if (rectsOverlap(pr, rect)) {
              const overlap = {
                minX: Math.max(pr.minX, rect.minX),
                maxX: Math.min(pr.maxX, rect.maxX),
                minY: Math.max(pr.minY, rect.minY),
                maxY: Math.min(pr.maxY, rect.maxY),
              };
              const fullyVoided = voids.some(v => shapeCoversRect(v, overlap));
              if (!fullyVoided) intrudes = true;
            }
          } else if (Array.isArray(pl.polygon)) {
            if (polygonIntersectsRect(pl.polygon, rect)) {
              const fullyVoided = voids.some(v => shapeCoversRect(v, rect));
              if (!fullyVoided) intrudes = true;
            }
          }
          if (intrudes) {
            offendingLayers.add(L);
            details.push(`plane(${pl.net ?? '?'} on ${L})`);
          }
        }
      }
      if (pads) {
        for (const pad of pads) {
          if (pointInRect(pad.xMm, pad.yMm, rect, pad.radiusMm ?? 0)) {
            const L = normLayer(pad.layer, st.layerCount);
            offendingLayers.add(L);
            details.push(`pad(${pad.ref ?? '?'} on ${L})`);
          }
        }
      }
      if (vias) {
        for (const via of vias) {
          const padR = via.outerDiameterMm != null ? Number(via.outerDiameterMm) * 0.5 : Number(via.radiusMm ?? 0);
          if (pointInRect(via.xMm, via.yMm, rect, Number.isFinite(padR) ? padR : 0)) {
            offendingLayers.add(`L1..L${st.layerCount}`);
            details.push(`via(${via.net ?? '?'} at ${via.xMm},${via.yMm})`);
          }
        }
      }

      // Check direct Gerber ZIP copper layers across ALL layers
      if (gerberCopper) {
        for (const gc of gerberCopper) {
          let hit = false;
          for (const seg of gc.segments) {
            if (segmentIntersectsRect(seg.x1Mm, seg.y1Mm, seg.x2Mm, seg.y2Mm, rect, seg.radiusMm)) {
              hit = true;
              break;
            }
          }
          if (!hit) {
            for (const fl of gc.flashes) {
              const rx = fl.rxMm ?? fl.radiusMm ?? 0;
              const ry = fl.ryMm ?? fl.radiusMm ?? 0;
              if (pointInRect(fl.xMm, fl.yMm, rect, rx, ry)) {
                hit = true;
                break;
              }
            }
          }
          if (!hit) {
            for (const poly of gc.polygons) {
              if (polygonIntersectsRect(poly, rect)) {
                hit = true;
                break;
              }
            }
          }
          if (hit) {
            offendingLayers.add(gc.layer);
            details.push(`gerber(${gc.file} on ${gc.layer})`);
          }
        }
      }

      if (offendingLayers.size > 0) {
        const layersList = [...offendingLayers].sort();
        addFinding(
          'SI-003',
          'P0',
          'Copper intrudes into antenna keepout zone',
          `Antenna keepout "${name}" [${rect.minX}..${rect.maxX}, ${rect.minY}..${rect.maxY}] mm contains copper on layer(s) ${layersList.join(', ')}: ${details.slice(0, 5).join(', ')}.`,
          'Remove all copper pours, traces, and pads across every layer (L1–L4) inside the module antenna keepout area.',
          { keepout: name, layers: layersList, rect },
        );
      }
    }
  }

  // --- SI-004: Controlled impedance ±10% tolerance check via 2D FVM ---
  if (highSpeedRules.length === 0) {
    addSkipped('SI-004', 'constraints.nets is empty; controlled impedance width/spacing verification skipped');
  } else {
    for (const rule of highSpeedRules) {
      const targetOhm = Number(rule.targetOhm);
      const tolPct = assertPositive(Number(rule.tolerancePct ?? 10), `constraints.nets tolerancePct`);
      const topology = rule.topology ?? (Array.isArray(rule.nets) && rule.nets.length === 2 ? 'diff_microstrip' : 'microstrip');
      const isDiff = topology.startsWith('diff');
      const label = rule.name ?? rule.net ?? (Array.isArray(rule.nets) ? rule.nets.join('/') : 'unnamed');

      // Collect candidate widths: explicit rule.widthMm OR every distinct segment width in pcbGeometry.traces
      const widthsToCheck = [];
      if (rule.widthMm != null) {
        widthsToCheck.push(assertPositive(Number(rule.widthMm), `constraints.nets[${label}].widthMm`));
      } else if (traces && tracesHaveNets) {
        const targetNets = rule.net ? [rule.net] : Array.isArray(rule.nets) ? rule.nets : [];
        const seen = new Set();
        for (const tr of traces) {
          if (!targetNets.includes(tr.net) || tr.widthMm == null) continue;
          const w = Number(tr.widthMm);
          if (!Number.isFinite(w) || w <= 0) continue;
          const k = w.toFixed(5);
          if (!seen.has(k)) {
            seen.add(k);
            widthsToCheck.push(w);
          }
        }
      }

      const spacingMm = rule.spacingMm != null ? Number(rule.spacingMm) : null;
      if (widthsToCheck.length === 0 || !Number.isFinite(targetOhm) || targetOhm <= 0) {
        addSkipped(`SI-004:${label}`, `missing trace widthMm or positive targetOhm for ${label}`);
        continue;
      }
      if (isDiff && (spacingMm == null || !Number.isFinite(spacingMm) || spacingMm <= 0)) {
        addSkipped(`SI-004:${label}`, `missing differential spacingMm for ${label}`);
        continue;
      }

      const calPct = Number(rule.calibrationOffsetPct ?? constraints.calibrationOffsetPct ?? 0);
      const smEnabled = rule.solderMaskEnabled ?? true;
      for (const widthMm of widthsToCheck) {
        const solved = solveMemo({
          topology,
          widthMm,
          spacingMm: spacingMm ?? 0.127,
          gapMm: rule.gapMm ?? 0.15,
          solderMaskEnabled: smEnabled,
          calibrationOffsetPct: calPct,
          mode,
        });
        const actualOhm = isDiff ? solved.zDiffOhm : solved.z0Ohm;
        const errPct = ((actualOhm - targetOhm) / targetOhm) * 100;
        const segLabel = widthsToCheck.length > 1 ? `${label} (W=${solved.widthMil} mil)` : label;
        impedanceEvaluations.push({
          label: segLabel,
          topology,
          targetOhm,
          tolerancePct: tolPct,
          actualOhm,
          errorPct: Number(errPct.toFixed(2)),
          widthMm: solved.widthMm,
          widthMil: solved.widthMil,
          spacingMm: solved.spacingMm ?? null,
          grid: solved.grid,
          pass: Math.abs(errPct) <= tolPct,
          evidenceSource: 'tool',
        });

        if (Math.abs(errPct) > tolPct) {
          addFinding(
            'SI-004',
            'P0',
            'Trace impedance out of tolerance',
            `${segLabel} (${topology}, W=${solved.widthMil} mil${solved.spacingMil ? `, S=${solved.spacingMil} mil` : ''}) computes to ${actualOhm} Ω on ${st.id} vs target ${targetOhm} Ω (${errPct >= 0 ? '+' : ''}${errPct.toFixed(1)}%, limit ±${tolPct}%).`,
            `Adjust trace width/spacing using imp_solve on ${st.id} to stay within ±${tolPct}% of ${targetOhm} Ω.`,
            { label: segLabel, topology, actualOhm, targetOhm, errorPct: Number(errPct.toFixed(2)) },
          );
        }
      }
    }
  }

  // --- SI-005: Fab TDR coupon measurement calibration (evidenceSource: "measurement") ---
  if (Array.isArray(measuredCoupons) && measuredCoupons.length > 0) {
    for (let idx = 0; idx < measuredCoupons.length; idx++) {
      const c = measuredCoupons[idx];
      const couponId = c?.id ?? `coupon_${idx + 1}`;
      const topology = c?.topology ?? 'microstrip';
      const measuredOhm = assertPositive(Number(c?.measuredOhm), `measuredCoupons[${couponId}].measuredOhm`);
      const tolPct = assertPositive(Number(c?.tolerancePct ?? 10), `measuredCoupons[${couponId}].tolerancePct`);
      const solved = solveMemo({
        topology,
        widthMm: assertPositive(Number(c?.widthMm), `measuredCoupons[${couponId}].widthMm`),
        spacingMm: Number(c?.spacingMm ?? 0.127),
        gapMm: Number(c?.gapMm ?? 0.15),
        solderMaskEnabled: c?.solderMaskEnabled ?? true,
        mode,
      });
      const predictedOhm = topology.startsWith('diff') ? solved.zDiffOhm : solved.z0Ohm;
      const targetOhm = c?.targetOhm != null ? assertPositive(Number(c.targetOhm), `measuredCoupons[${couponId}].targetOhm`) : predictedOhm;
      const modelDeltaPct = ((measuredOhm - predictedOhm) / predictedOhm) * 100;
      const specDeltaPct = ((measuredOhm - targetOhm) / targetOhm) * 100;

      couponCalibrations.push({
        id: couponId,
        topology,
        predictedOhm,
        measuredOhm,
        targetOhm,
        modelDeltaPct: Number(modelDeltaPct.toFixed(2)),
        specDeltaPct: Number(specDeltaPct.toFixed(2)),
        evidenceSource: 'measurement',
      });

      if (Math.abs(specDeltaPct) > tolPct || Math.abs(modelDeltaPct) > tolPct) {
        addFinding(
          'SI-005',
          Math.abs(specDeltaPct) > tolPct ? 'P0' : 'P1',
          'TDR coupon measurement deviates beyond tolerance',
          `Fab TDR coupon "${couponId}" measured ${measuredOhm} Ω vs 2D FVM ${predictedOhm} Ω (${modelDeltaPct >= 0 ? '+' : ''}${modelDeltaPct.toFixed(2)}%) and target ${targetOhm} Ω (${specDeltaPct >= 0 ? '+' : ''}${specDeltaPct.toFixed(2)}%).`,
          'Apply the measured calibration offset in imp_solve and confirm press lamination thickness with the fab.',
          { evidenceSource: 'measurement', couponId, measuredOhm, predictedOhm },
        );
      }
    }
  }

  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of findings) counts[f.severity] = (counts[f.severity] || 0) + 1;

  let status = 'pass';
  if (counts.P0 > 0 || counts.P1 > 0) status = 'fail';
  else if (skippedChecks.length > 0) status = 'incomplete';

  return {
    schemaVersion: 1,
    status,
    stackupId: st.id,
    snapshotDate: st.snapshotDate,
    ...stackupReview(st, today),
    counts,
    findings,
    skippedChecks,
    impedanceEvaluations,
    couponCalibrations,
    notice: PROVENANCE_NOTICE,
  };
}

/**
 * Evidence to record from a board check (#588). Zero circuit-object pseudo-IR (`tracks:net:`,
 * `stackup:board`): all findings and the whole check are judged against the exported board/Gerber
 * files and deterministic slices tracked by the host Evidence DAG. A skipped check speaks only
 * against the whole (`dependsOn: []`).
 */
export function suggestedEvidence(findings, skippedChecks = []) {
  const entries = findings
    .filter(f => f.ruleId === 'SI-000' || f.severity === 'P0' || f.severity === 'P1')
    .map(f => {
      const net = typeof f.net === 'string' ? f.net.trim() : '';
      return {
        subject: f.title,
        verdict: 'fail',
        reference: ['imp_check_board', f.ruleId, net].filter(Boolean).join(' '),
      };
    });
  if (skippedChecks.length > 0) {
    const ids = [...new Set(skippedChecks.map(s => s.checkId))].join('、');
    entries.push({ subject: `没做的检查：${ids}`, verdict: 'unverified', reference: 'imp_check_board', dependsOn: [] });
  }
  return [...entries, { reference: 'imp_check_board' }];
}

/**
 * Structured zero-IR `ToolObservation` records ingested directly into the host Evidence DAG (#588).
 */
export function observationsFromBoardCheck(findings, skippedChecks = []) {
  const observations = findings
    .filter(f => f.ruleId === 'SI-000' || f.severity === 'P0' || f.severity === 'P1')
    .map(f => {
      const net = typeof f.net === 'string' ? f.net.trim() : '';
      return {
        subject: f.title,
        verdict: 'fail',
        summary: ['imp_check_board', f.ruleId, net].filter(Boolean).join(' '),
        detail: { ruleId: f.ruleId, severity: f.severity ?? 'P0', ...(net ? { net } : {}) },
      };
    });
  if (skippedChecks.length > 0) {
    const ids = [...new Set(skippedChecks.map(s => s.checkId))].join('、');
    observations.push({
      subject: `没做的检查：${ids}`,
      verdict: 'unverified',
      summary: `imp_check_board skipped checks: ${ids}`,
    });
  }
  if (observations.length === 0) {
    observations.push({
      subject: '阻抗与回流路径检查无严重违规',
      verdict: 'pass',
      summary: 'imp_check_board passed with 0 severe findings and 0 skipped checks',
    });
  }
  return observations;
}
