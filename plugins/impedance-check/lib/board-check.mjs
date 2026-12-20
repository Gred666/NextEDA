// Geometric signal-integrity & controlled-impedance board checker (SI-000 through SI-005).
// Enforces honest unverified degradation whenever required geometry fields are absent.
import { resolveStackup, solveImpedance } from './solver.mjs';
import { extractCopperFromGerberZip } from './gerber-copper.mjs';

export const PROVENANCE_NOTICE =
  'Controlled-impedance calculations and geometric return-path checks are deterministic tool outputs based on the referenced stackup snapshot; ' +
  'confirm final trace widths with the fabrication house and calibrate against physical TDR coupon measurements (SI-005).';

export const PROVISIONAL_STITCH_VIA_MM = 1.5;

function isGroundNet(name) {
  return /^(a|d|p|s)?gnd\d*$|^vss\d*$|^0v$/i.test(String(name ?? '').trim());
}

function normLayer(layer) {
  const s = String(layer ?? '').trim().toUpperCase();
  if (s === '1' || s === 'TOP' || s === 'TOPLAYER' || s === 'L1' || s === 'F.CU') return 'L1';
  if (s === '2' || s === 'IN1' || s === 'INNER1' || s === 'L2' || s === 'IN1.CU') return 'L2';
  if (s === '3' || s === 'IN2' || s === 'INNER2' || s === 'L3' || s === 'IN2.CU') return 'L3';
  if (s === '4' || s === 'BOTTOM' || s === 'BOTTOMLAYER' || s === 'L4' || s === 'B.CU') return 'L4';
  return s;
}

function adjacentReferenceLayer(signalLayer, stackup) {
  const L = normLayer(signalLayer);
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

function pointInRect(x, y, rect, pad = 0) {
  return (
    x >= rect.minX - pad &&
    x <= rect.maxX + pad &&
    y >= rect.minY - pad &&
    y <= rect.maxY + pad
  );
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
}) {
  const st = resolveStackup(stackupId, customStackup);
  const findings = [];
  const skippedChecks = [];
  const impedanceEvaluations = [];
  const couponCalibrations = [];
  let seq = 1;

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
  for (const r of highSpeedRules) {
    if (r.net) highSpeedNetSet.add(r.net);
    if (Array.isArray(r.nets)) for (const n of r.nets) highSpeedNetSet.add(n);
  }

  const traces = Array.isArray(pcbGeometry?.traces) ? pcbGeometry.traces : null;
  const planes = Array.isArray(pcbGeometry?.planes) ? pcbGeometry.planes : null;
  const vias = Array.isArray(pcbGeometry?.vias) ? pcbGeometry.vias : null;
  const pads = Array.isArray(pcbGeometry?.pads) ? pcbGeometry.pads : null;

  // Stackup consistency check if pcbGeometry declares layerCount / stackupId
  if (pcbGeometry?.layerCount != null && Number(pcbGeometry.layerCount) !== st.layerCount) {
    addFinding(
      'SI-004',
      'P0',
      'Board layer count mismatches target stackup',
      `Board geometry declares ${pcbGeometry.layerCount} layer(s), but selected stackup ${st.id} is ${st.layerCount}-layer.`,
      'Align PCB layer count with the selected controlled-impedance stackup.',
    );
  }

  // --- SI-000: High-speed trace routed on internal reference plane layer ---
  const planeLayerNames = new Set();
  if (Array.isArray(st.layerRoles)) {
    st.layerRoles.forEach((role, idx) => {
      if (role.includes('plane') || role.includes('gnd')) planeLayerNames.add(`L${idx + 1}`);
    });
  }
  if (!traces) {
    addSkipped('SI-000', 'pcbGeometry.traces not provided; plane-layer routing check skipped');
  } else if (highSpeedNetSet.size === 0) {
    addSkipped('SI-000', 'constraints.nets is empty; no controlled-impedance nets specified');
  } else {
    for (const tr of traces) {
      if (!highSpeedNetSet.has(tr.net)) continue;
      const layer = normLayer(tr.layer);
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
  } else if (highSpeedNetSet.size === 0) {
    addSkipped('SI-001', 'constraints.nets is empty; reference plane continuity check skipped');
  } else {
    for (const tr of traces) {
      if (!highSpeedNetSet.has(tr.net)) continue;
      const sigLayer = normLayer(tr.layer);
      const refLayer = adjacentReferenceLayer(sigLayer, st);
      if (!refLayer) continue;
      const refPlanes = planes.filter(p => normLayer(p.layer) === refLayer && (p.net ? isGroundNet(p.net) : true));
      const len = Math.hypot(tr.x2Mm - tr.x1Mm, tr.y2Mm - tr.y1Mm);
      const samples = Math.max(2, Math.ceil(len / 0.25));
      let uncoveredPt = null;

      for (let s = 0; s <= samples; s++) {
        const u = s / samples;
        const px = tr.x1Mm + (tr.x2Mm - tr.x1Mm) * u;
        const py = tr.y1Mm + (tr.y2Mm - tr.y1Mm) * u;
        const covered = refPlanes.some(pl => {
          const inCopper = shapeContainsPoint(pl, px, py);
          if (!inCopper) return false;
          const voids = Array.isArray(pl.voids) ? pl.voids : [];
          return !voids.some(v => shapeContainsPoint(v, px, py));
        });
        if (!covered) {
          uncoveredPt = { xMm: Number(px.toFixed(3)), yMm: Number(py.toFixed(3)) };
          break;
        }
      }

      if (uncoveredPt) {
        addFinding(
          'SI-001',
          'P0',
          'High-speed trace crosses reference plane split or void',
          `Net "${tr.net}" on ${sigLayer} lacks solid ${refLayer} GND reference copper beneath (${uncoveredPt.xMm}, ${uncoveredPt.yMm}) mm.`,
          `Bridge the split or reroute "${tr.net}" so it stays continuously over a solid ${refLayer} reference plane.`,
          { net: tr.net, layer: sigLayer, refLayer, locationMm: uncoveredPt },
        );
      }
    }
  }

  // --- SI-002: Layer-transition stitching GND via distance ---
  const stitchLimitMm = Number(constraints.maxStitchViaDistanceMm ?? PROVISIONAL_STITCH_VIA_MM);
  const thresholdLocked = constraints.stitchViaThresholdLocked === true;
  if (!vias) {
    addSkipped('SI-002', 'pcbGeometry.vias not provided; layer-transition stitching GND via check skipped');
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
          addFinding(
            'SI-002',
            thresholdLocked ? 'P0' : 'P1',
            'High-speed layer transition lacks nearby GND stitching via',
            `Signal via on "${sv.net}" at (${sv.xMm}, ${sv.yMm}) mm is ${minDist.toFixed(2)} mm from the nearest GND via (limit ${stitchLimitMm} mm${thresholdLocked ? '' : ', provisional'}).`,
            `Add a GND stitching via within ${stitchLimitMm} mm to preserve return-current continuity between L2 and L3.`,
            {
              net: sv.net,
              locationMm: { xMm: sv.xMm, yMm: sv.yMm },
              measuredDistanceMm: Number(minDist.toFixed(3)),
              thresholdMm: stitchLimitMm,
              thresholdStatus: thresholdLocked ? 'locked' : 'provisional',
              thresholdEvidenceSource: thresholdLocked ? 'user' : 'unverified',
            },
          );
        }
      }
    }
  }

  // --- SI-003: All-layer antenna keepout copper check (supports pcbGeometry OR direct gerberZip) ---
  const keepouts = Array.isArray(constraints.antennaKeepouts) ? constraints.antennaKeepouts : [];
  if (keepouts.length === 0) {
    addSkipped('SI-003', 'constraints.antennaKeepouts not provided; antenna keepout clearance check skipped');
  } else if (!pcbGeometry && !gerberZip) {
    addSkipped('SI-003', 'neither pcbGeometry nor gerberZip provided; antenna keepout clearance check skipped');
  } else {
    const gerberCopper = gerberZip ? extractCopperFromGerberZip(gerberZip) : null;

    for (const ko of keepouts) {
      const name = ko.name ?? 'antenna_keepout';
      const rect = { minX: Number(ko.minX), minY: Number(ko.minY), maxX: Number(ko.maxX), maxY: Number(ko.maxY) };
      const offendingLayers = new Set();
      const details = [];

      // Check pcbGeometry traces, planes, and pads across ALL layers
      if (traces) {
        for (const tr of traces) {
          if (segmentIntersectsRect(tr.x1Mm, tr.y1Mm, tr.x2Mm, tr.y2Mm, rect, (tr.widthMm ?? 0) * 0.5)) {
            const L = normLayer(tr.layer);
            offendingLayers.add(L);
            details.push(`trace(${tr.net ?? '?'} on ${L})`);
          }
        }
      }
      if (planes) {
        for (const pl of planes) {
          const L = normLayer(pl.layer);
          let intrudes = false;
          if (pl.rect || (pl.minX !== undefined && pl.maxX !== undefined)) {
            const pr = pl.rect ?? pl;
            if (rectsOverlap(pr, rect)) {
              // Ensure the keepout isn't fully cut out by a void in this plane
              const voids = Array.isArray(pl.voids) ? pl.voids : [];
              const fullyVoided = voids.some(
                v =>
                  v.minX !== undefined &&
                  v.minX <= rect.minX &&
                  v.maxX >= rect.maxX &&
                  v.minY <= rect.minY &&
                  v.maxY >= rect.maxY,
              );
              if (!fullyVoided) intrudes = true;
            }
          } else if (Array.isArray(pl.polygon)) {
            intrudes = polygonIntersectsRect(pl.polygon, rect);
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
            const L = normLayer(pad.layer);
            offendingLayers.add(L);
            details.push(`pad(${pad.ref ?? '?'} on ${L})`);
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
              if (pointInRect(fl.xMm, fl.yMm, rect, fl.radiusMm)) {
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
      const tolPct = Number(rule.tolerancePct ?? 10);
      const topology = rule.topology ?? (Array.isArray(rule.nets) && rule.nets.length === 2 ? 'diff_microstrip' : 'microstrip');
      const label = rule.name ?? rule.net ?? (Array.isArray(rule.nets) ? rule.nets.join('/') : 'unnamed');

      // Width/spacing from rule directly OR extracted from matching pcbGeometry.traces
      let widthMm = rule.widthMm != null ? Number(rule.widthMm) : null;
      let spacingMm = rule.spacingMm != null ? Number(rule.spacingMm) : null;
      if (widthMm == null && traces) {
        const targetNets = rule.net ? [rule.net] : Array.isArray(rule.nets) ? rule.nets : [];
        const matched = traces.filter(t => targetNets.includes(t.net) && Number.isFinite(Number(t.widthMm)));
        if (matched.length > 0) widthMm = Number(matched[0].widthMm);
      }

      if (widthMm == null || !Number.isFinite(targetOhm)) {
        addSkipped(`SI-004:${label}`, `missing trace widthMm or targetOhm for ${label}`);
        continue;
      }

      const solved = solveImpedance({
        stackupId: st.id,
        stackup: customStackup,
        topology,
        widthMm,
        spacingMm: spacingMm ?? 0.127,
        gapMm: rule.gapMm ?? 0.15,
        mode,
      });
      const actualOhm = topology.startsWith('diff') ? solved.zDiffOhm : solved.z0Ohm;
      const errPct = ((actualOhm - targetOhm) / targetOhm) * 100;
      impedanceEvaluations.push({
        label,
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
          `${label} (${topology}, W=${solved.widthMil} mil${solved.spacingMil ? `, S=${solved.spacingMil} mil` : ''}) computes to ${actualOhm} Ω on ${st.id} vs target ${targetOhm} Ω (${errPct >= 0 ? '+' : ''}${errPct.toFixed(1)}%, limit ±${tolPct}%).`,
          `Adjust trace width/spacing using imp_solve on ${st.id} to stay within ±${tolPct}% of ${targetOhm} Ω.`,
          { label, topology, actualOhm, targetOhm, errorPct: Number(errPct.toFixed(2)) },
        );
      }
    }
  }

  // --- SI-005: Fab TDR coupon measurement calibration (evidenceSource: "measurement") ---
  if (Array.isArray(measuredCoupons) && measuredCoupons.length > 0) {
    for (const c of measuredCoupons) {
      const topology = c.topology ?? 'microstrip';
      const solved = solveImpedance({
        stackupId: st.id,
        stackup: customStackup,
        topology,
        widthMm: Number(c.widthMm),
        spacingMm: Number(c.spacingMm ?? 0.127),
        mode,
      });
      const predictedOhm = topology.startsWith('diff') ? solved.zDiffOhm : solved.z0Ohm;
      const measuredOhm = Number(c.measuredOhm);
      const targetOhm = Number(c.targetOhm ?? predictedOhm);
      const tolPct = Number(c.tolerancePct ?? 10);
      const modelDeltaPct = ((measuredOhm - predictedOhm) / predictedOhm) * 100;
      const specDeltaPct = ((measuredOhm - targetOhm) / targetOhm) * 100;

      couponCalibrations.push({
        id: c.id ?? 'coupon',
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
          `Fab TDR coupon "${c.id ?? 'coupon'}" measured ${measuredOhm} Ω vs 2D FVM ${predictedOhm} Ω (${modelDeltaPct >= 0 ? '+' : ''}${modelDeltaPct.toFixed(2)}%) and target ${targetOhm} Ω (${specDeltaPct >= 0 ? '+' : ''}${specDeltaPct.toFixed(2)}%).`,
          'Apply the measured calibration offset in imp_solve and confirm press lamination thickness with the fab.',
          { evidenceSource: 'measurement', couponId: c.id ?? 'coupon', measuredOhm, predictedOhm },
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
    counts,
    findings,
    skippedChecks,
    impedanceEvaluations,
    couponCalibrations,
    notice: PROVENANCE_NOTICE,
  };
}
