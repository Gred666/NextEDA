// Independent manufacturing cross-check engine (MFG-001 through MFG-029).
// Every check emits explicit 6-grade provenance ("tool" or "unverified"). Missing optional inputs
// are recorded in skippedChecks as "unverified" and prevent the overall status from being "pass".
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { readZipFile, readGerberDirectory } from './zip.mjs';
import { parseGerber, classifyLayer } from './gerber.mjs';
import { parseExcellon } from './excellon.mjs';
import { checkDecoupling } from './decoupling.mjs';
import { CopperUnsupported, checkCopper, drawCopper, padCopper } from './copper.mjs';
import { parseBomBuffer, parseCplBuffer, parsePadsNetlist, normalizeSide } from './table.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_BASELINES = JSON.parse(fs.readFileSync(path.join(HERE, 'polarity-baselines.json'), 'utf8'));

export const PROVENANCE_NOTICE =
  'Manufacturing cross-check passing only proves that exported files are geometrically and tabularly consistent with the input board snapshot; ' +
  'it does not guarantee electrical correctness or solderability without physical prototype verification.';

export const DEFAULT_TOLERANCES = {
  outlineMm: 0.10,
  drillPosMm: 0.05,
  drillDiamMm: 0.05,
  cplPosMm: 0.05,
  rotationDeg: 2.0,
  copperMarginMm: 0.25,
  padPosMm: 0.20,
  // JLCPCB's smallest spacing for 1 oz copper: 0.10 mm on 1 and 2 layers, 0.09 mm on more
  // (jlcpcb.com/capabilities/pcb-capabilities, read 2026-12-23). Null picks by layer count.
  minGapMm: null,
};

function normDeg(deg) {
  let d = deg % 360;
  if (d < 0) d += 360;
  return d === 360 ? 0 : d;
}

function angularDiffDeg(a, b) {
  const d = Math.abs(normDeg(a) - normDeg(b));
  return d > 180 ? 360 - d : d;
}

export function finiteNumber(val) {
  if (val === undefined || val === null || val === '' || typeof val === 'boolean') return null;
  const n = Number(val);
  return Number.isFinite(n) ? n : null;
}

export function toMm(val, coordUnit) {
  const n = finiteNumber(val);
  if (n === null) return null;
  return coordUnit === 'mm' ? n : n * 0.0254;
}

function lookupBaseline(baselines, partId) {
  if (!partId) return null;
  if (Object.hasOwn(baselines, partId)) return baselines[partId];
  const upper = partId.toUpperCase();
  if (Object.hasOwn(baselines, upper)) return baselines[upper];
  return null;
}

function validateTolerances(raw) {
  const tol = { ...DEFAULT_TOLERANCES };
  if (!raw) return tol;
  if (typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('tolerances must be a plain object');
  }
  for (const [key, val] of Object.entries(raw)) {
    if (!Object.hasOwn(DEFAULT_TOLERANCES, key)) {
      throw new Error(`unknown tolerance key: ${key}`);
    }
    const n = finiteNumber(val);
    if (n === null || n < 0) {
      throw new Error(`invalid tolerance ${key}: must be a non-negative finite number`);
    }
    tol[key] = n;
  }
  return tol;
}

/**
 * JLCEDA's export lists every via twice: in the plated-through file and again in the via-only file
 * (`Drill_PTH_Through.DRL` and `Drill_PTH_Through_Via.DRL`). A hole of a via file that a plated file
 * also has, at the same place (within drillPosMm) and size (within drillDiamMm), is the same hole and
 * counts once. A via-file hole with no such twin still counts, and repeats inside one file are kept,
 * so real extra or duplicated holes are still reported (#345).
 */
function withoutRepeatedVias(drills, tol) {
  const plated = drills.filter(h => (h.drillRole === 'pth' || h.drillRole === 'mixed') && h.x1Mm == null);
  if (plated.length === 0) return drills;
  const grid = buildSpatialGrid(plated, tol.drillPosMm);
  const taken = new Uint8Array(plated.length);
  return drills.filter(h => {
    if (h.drillRole !== 'via' || h.x1Mm != null || !Number.isFinite(h.xMm) || !Number.isFinite(h.yMm)) return true;
    const gx = Math.floor(h.xMm / grid.step);
    const gy = Math.floor(h.yMm / grid.step);
    for (let dx = -1; dx <= 1; dx++) {
      for (let dy = -1; dy <= 1; dy++) {
        for (const j of grid.cells.get(`${gx + dx},${gy + dy}`) ?? []) {
          const twin = plated[j];
          if (taken[j] || Math.hypot(twin.xMm - h.xMm, twin.yMm - h.yMm) > tol.drillPosMm) continue;
          if (h.diameterMm != null && twin.diameterMm != null && Math.abs(twin.diameterMm - h.diameterMm) > tol.drillDiamMm) continue;
          taken[j] = 1;
          return false;
        }
      }
    }
    return true;
  });
}

function buildSpatialGrid(items, cellSize) {
  const step = Math.max(cellSize, 1e-3);
  const cells = new Map();
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (!Number.isFinite(it.xMm) || !Number.isFinite(it.yMm)) continue;
    const key = `${Math.floor(it.xMm / step)},${Math.floor(it.yMm / step)}`;
    let bucket = cells.get(key);
    if (!bucket) {
      bucket = [];
      cells.set(key, bucket);
    }
    bucket.push(i);
  }
  return { step, cells };
}

function isGroundNet(netName) {
  if (!netName) return false;
  return /^(a|d|p|s)?gnd\d*$|^vss\d*$|^0v$|^com$/i.test(String(netName).trim());
}

function isPositivePowerNet(netName) {
  if (!netName) return false;
  return /^(vbus|vcc|vdd|vin|vbat|vsys|\+?3v3|\+?5v|\+?12v|\+?3\.3v|3v3_.*|5v_.*)$/i.test(String(netName).trim());
}

function isLikelyPolarizedDesignator(ref) {
  return /^(D|LED|TVS|U|IC|Q|J|CN|USB|BT|BAT)\d+/i.test(ref);
}

function normalizeFootprint(fp) {
  return String(fp ?? '').trim().toUpperCase().replace(/[\s_-]+/g, '');
}

function matchesFootprintPatterns(fp, patterns) {
  if (!fp || !Array.isArray(patterns) || patterns.length === 0) return true;
  const norm = normalizeFootprint(fp);
  return patterns.some(pat => norm.includes(normalizeFootprint(pat)));
}

/** Parse a manufacturing pack (ZIP or unpacked Gerber directory + optional BOM/CPL/PADS). */
export function inspectPack({ gerberZip, gerberDir, bomCsv, cplCsv, padsNetlist }) {
  if (!gerberZip && !gerberDir) {
    throw new Error('either gerberZip or gerberDir is required');
  }
  if (gerberZip && gerberDir) {
    throw new Error('specify only one of gerberZip or gerberDir');
  }

  const rawFiles = gerberZip ? readZipFile(gerberZip) : readGerberDirectory(gerberDir);
  const gerbers = [];
  const layerSources = []; // layers as text, read again to rebuild nets (copper.mjs) and to draw (draw.mjs)
  let probeText = null;
  const drills = [];
  const otherFiles = [];

  for (const [relPath, buf] of rawFiles.entries()) {
    const pre = classifyLayer(relPath);
    const text = buf.toString('utf8');
    if (pre.role === 'drill' || /^\s*M48\b/m.test(text.slice(0, 512))) {
      drills.push(parseExcellon(text, relPath));
    } else if (
      pre.role !== 'unknown' ||
      text.includes('%FS') ||
      text.includes('%MO') ||
      /\.gbr$/i.test(relPath)
    ) {
      const g = parseGerber(text, relPath);
      gerbers.push(g);
      if (g.role !== 'unknown') layerSources.push({ file: relPath, role: g.role, copperIndex: g.copperIndex, text });
    } else {
      if (/(^|\/)FlyingProbeTesting\.json$/i.test(relPath)) probeText = text;
      otherFiles.push(relPath);
    }
  }

  const bom = bomCsv ? parseBomBuffer(fs.readFileSync(bomCsv)) : null;
  const cpl = cplCsv ? parseCplBuffer(fs.readFileSync(cplCsv)) : null;
  const pads = padsNetlist ? parsePadsNetlist(fs.readFileSync(padsNetlist, 'utf8')) : null;

  const copperLayers = gerbers.filter(g =>
    g.role === 'top_copper' || g.role === 'bottom_copper' || g.role === 'inner_copper',
  );
  const outlineLayer = gerbers.find(g => g.role === 'board_outline') || null;
  const totalDrillHoles = drills.reduce((s, d) => s + d.holes.length, 0);
  const totalDrillSlots = drills.reduce((s, d) => s + d.slots.length, 0);

  return {
    sourceType: gerberZip ? 'zip' : 'dir',
    archiveFileCount: rawFiles.size,
    gerbers,
    copperLayers,
    layerSources,
    copperSources: layerSources.filter(l => /_copper$/.test(l.role)),
    probeText,
    outlineLayer,
    drills,
    otherFiles,
    bom,
    cpl,
    pads,
    summary: {
      copperLayerCount: copperLayers.length,
      gerberCount: gerbers.length,
      drillFileCount: drills.length,
      totalDrillHoles,
      totalDrillSlots,
      outlineBoundsMm: outlineLayer?.outline?.bounds ?? outlineLayer?.bounds ?? null,
      outlineClosed: outlineLayer?.outline?.closed ?? false,
      bomEncoding: bom?.encoding ?? null,
      bomRowCount: bom?.rows.length ?? 0,
      cplEncoding: cpl?.encoding ?? null,
      cplRowCount: cpl?.rows.length ?? 0,
      padsNetCount: pads?.nets.size ?? 0,
    },
  };
}

/**
 * Pads of the snapshot with their nets on the board: `net` is null for a pad that must stay unconnected
 * and undefined when the snapshot does not say.
 */
export function snapshotPads(snapshot) {
  const coordUnit = snapshot?.coordUnit === 'mm' ? 'mm' : 'mil';
  return Object.entries(snapshot?.placements ?? {}).flatMap(([ref, pl]) => (Array.isArray(pl?.pads) ? pl.pads : []).map(pad => ({
    name: `${ref}.${pad.padNumber ?? '?'}`,
    ref,
    net: pad.net === undefined ? undefined : pad.net || null,
    layer: pad.layer ?? (normalizeSide(pl.side ?? pl.layer) === 'B' ? 'BOTTOM' : 'TOP'),
    xMm: pad.xMm != null ? finiteNumber(pad.xMm) : toMm(pad.x, coordUnit),
    yMm: pad.yMm != null ? finiteNumber(pad.yMm) : toMm(pad.y, coordUnit),
    widthMm: finiteNumber(pad.widthMm),
    heightMm: finiteNumber(pad.heightMm),
    rotation: finiteNumber(pad.rotation),
  }))).filter(p => p.xMm !== null && p.yMm !== null);
}

/** Copper around one pad, measured in the Gerber files. Throws when the pad or the copper cannot be read. */
export function measurePadCopper({ pack, snapshot, pad: name, withinMm }) {
  const found = snapshotPads(snapshot).filter(p => p.name === name);
  if (found.length !== 1) throw new Error(found.length ? `the snapshot has ${found.length} pads called ${name}` : `the snapshot has no pad ${name} with coordinates`);
  const { bounds, areaMm2 } = boardBox(pack);
  return { pad: name, net: found[0].net ?? null, ...padCopper(drawCopper(pack), found[0], withinMm), boardAreaMm2: areaMm2, boardSizeMm: bounds };
}

function boardBox(pack) {
  const b = pack.summary.outlineBoundsMm;
  return b ? { bounds: [b.widthMm, b.heightMm], areaMm2: Number((b.widthMm * b.heightMm).toFixed(1)) } : { bounds: null, areaMm2: null };
}

/** Build pin -> net lookup for a designator from snapshot nets / pcbNets / pads / PADS netlist. */
function buildPinNetMaps(snapshot, padsNetlist) {
  const schPinNets = new Map(); // ref -> Map<pin, net>
  const pcbPinNets = new Map(); // ref -> Map<pin, net>

  const addNetTable = (table, target) => {
    if (!table || typeof table !== 'object') return;
    const entries = table instanceof Map ? table.entries() : Object.entries(table);
    for (const [netName, members] of entries) {
      if (!Array.isArray(members)) continue;
      for (const ep of members) {
        if (typeof ep !== 'string') continue;
        const dot = ep.lastIndexOf('.');
        if (dot <= 0 || dot === ep.length - 1) continue;
        const ref = ep.slice(0, dot);
        const pin = ep.slice(dot + 1);
        if (!target.has(ref)) target.set(ref, new Map());
        target.get(ref).set(pin, netName);
      }
    }
  };

  addNetTable(snapshot?.nets, schPinNets);
  if (padsNetlist?.nets && schPinNets.size === 0) {
    addNetTable(padsNetlist.nets, schPinNets);
  }
  addNetTable(snapshot?.pcbNets, pcbPinNets);

  if (snapshot?.placements && typeof snapshot.placements === 'object') {
    for (const [ref, pl] of Object.entries(snapshot.placements)) {
      if (!Array.isArray(pl?.pads)) continue;
      if (!pcbPinNets.has(ref)) pcbPinNets.set(ref, new Map());
      for (const pad of pl.pads) {
        const pin = String(pad.padNumber ?? pad.pin ?? '').trim();
        if (pin && pad.net) pcbPinNets.get(ref).set(pin, String(pad.net));
      }
    }
  }

  return { schPinNets, pcbPinNets };
}

export function parseSnapshotOutline(boardOutline, coordUnit) {
  if (!boardOutline) return null;
  if (typeof boardOutline === 'object' && !Array.isArray(boardOutline)) {
    const w = finiteNumber(boardOutline.widthMm);
    const h = finiteNumber(boardOutline.heightMm);
    if (w !== null && h !== null && w > 0 && h > 0) {
      return { widthMm: w, heightMm: h };
    }
  }
  if (Array.isArray(boardOutline) && boardOutline.length >= 3) {
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const pt of boardOutline) {
      if (!pt || typeof pt !== 'object') continue;
      const x = pt.xMm != null ? finiteNumber(pt.xMm) : toMm(pt.x, coordUnit);
      const y = pt.yMm != null ? finiteNumber(pt.yMm) : toMm(pt.y, coordUnit);
      if (x === null || y === null) continue;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }
    if (minX < maxX && minY < maxY) {
      return { widthMm: maxX - minX, heightMm: maxY - minY };
    }
  }
  return null;
}

/**
 * Execute full MFG-001 through MFG-029 cross-check between a parsed manufacturing pack
 * and a board snapshot.
 */
export function crossCheck({ pack, snapshot = {}, stackup = null, polarityRules = null, tolerances = {}, decouplingLimits = [] }) {
  const tol = validateTolerances(tolerances);
  const coordUnit = snapshot?.coordUnit === 'mm' ? 'mm' : 'mil';
  const baselines = {
    ...DEFAULT_BASELINES.parts,
    ...(polarityRules?.parts ?? polarityRules ?? {}),
  };

  const findings = [];
  const skippedChecks = [];
  let seq = 1;

  const addFinding = (ruleId, severity, title, observation, suggestion, designators = []) => {
    findings.push({
      id: `F-${String(seq++).padStart(4, '0')}`,
      ruleId,
      severity,
      title,
      observation,
      suggestion,
      designators,
      evidenceSource: 'tool',
    });
  };

  const addSkipped = (checkId, reason) => {
    skippedChecks.push({ checkId, reason, evidenceSource: 'unverified' });
  };

  // --- 1. Layers & Gerber integrity (MFG-001, MFG-002, MFG-003, MFG-021) ---
  const expectedLayers = Number.isInteger(snapshot?.layerCount)
    ? snapshot.layerCount
    : Array.isArray(stackup?.layers)
      ? stackup.layers.length
      : Number.isInteger(stackup?.layerCount)
        ? stackup.layerCount
        : null;

  if (expectedLayers == null) {
    addSkipped('MFG-001', 'neither snapshot.layerCount nor stackup.layers provided; copper layer count not verified');
  } else if (pack.copperLayers.length !== expectedLayers) {
    addFinding(
      'MFG-001',
      'P0',
      'Copper layer count mismatch',
      `Exported pack has ${pack.copperLayers.length} copper layer(s) (${pack.copperLayers.map(g => g.file).join(', ') || 'none'}), expected ${expectedLayers}.`,
      'Re-export all copper layers matching the PCB stackup before fabrication.',
    );
  }

  for (const g of pack.gerbers) {
    if (!g.hasFormatSpec || !g.hasEof) {
      addFinding(
        'MFG-002',
        'P0',
        'Incomplete Gerber header or footer',
        `Gerber file ${g.file} is missing ${!g.hasFormatSpec ? '%FS format spec' : ''}${!g.hasFormatSpec && !g.hasEof ? ' and ' : ''}${!g.hasEof ? 'M02* EOF' : ''}.`,
        'Re-export Gerber files and verify the exporter did not truncate the output.',
      );
    }
    if ((g.role === 'top_copper' || g.role === 'bottom_copper' || g.role === 'inner_copper') && g.isEmpty) {
      addFinding(
        'MFG-003',
        'P0',
        'Empty copper layer',
        `Copper layer ${g.file} (${g.role}) contains 0 draws, 0 flashes, and 0 regions.`,
        'Check layer visibility and copper pour rebuild before re-exporting Gerber.',
      );
    }
  }

  const hasTopMask = pack.gerbers.some(g => g.role === 'top_soldermask');
  const hasBotMask = pack.gerbers.some(g => g.role === 'bottom_soldermask');
  if (!hasTopMask || !hasBotMask) {
    addFinding(
      'MFG-021',
      'P1',
      'Missing solder mask layer',
      `Exported pack is missing ${!hasTopMask ? 'top solder mask (.GTS)' : ''}${!hasTopMask && !hasBotMask ? ' and ' : ''}${!hasBotMask ? 'bottom solder mask (.GBS)' : ''}.`,
      'Include both top and bottom solder mask layers in the fabrication ZIP.',
    );
  }

  // --- 2. Board outline (MFG-004, MFG-005, MFG-006) ---
  const outline = pack.outlineLayer;
  const outlineGeomBounds = outline?.outline?.bounds ?? outline?.bounds ?? null;
  if (!outline) {
    addFinding(
      'MFG-004',
      'P0',
      'Missing board outline layer',
      'No board outline Gerber (.GKO/.GM1/Profile) found in the manufacturing pack.',
      'Export the BoardOutLine / Edge.Cuts layer into the Gerber archive.',
    );
  } else {
    if (!outline.outline?.closed || !outlineGeomBounds || outlineGeomBounds.widthMm <= 0 || outlineGeomBounds.heightMm <= 0) {
      addFinding(
        'MFG-005',
        'P0',
        'Board outline is not closed',
        `Board outline ${outline.file} has ${outline.outline?.openVertexCount ?? 0} open vertex/vertices across ${outline.outline?.segmentCount ?? 0} segment(s).`,
        'Close all board outline gaps so the contour forms a continuous loop.',
      );
    }
    const expectedOutline = parseSnapshotOutline(snapshot?.boardOutline, coordUnit);
    if (!expectedOutline) {
      addSkipped('MFG-006', 'snapshot.boardOutline not provided; outline dimensions not compared against native design');
    } else if (outlineGeomBounds) {
      const dw = Math.abs(outlineGeomBounds.widthMm - expectedOutline.widthMm);
      const dh = Math.abs(outlineGeomBounds.heightMm - expectedOutline.heightMm);
      if (dw > tol.outlineMm || dh > tol.outlineMm) {
        addFinding(
          'MFG-006',
          'P0',
          'Board outline dimensions mismatch',
          `Gerber outline is ${outlineGeomBounds.widthMm.toFixed(2)} x ${outlineGeomBounds.heightMm.toFixed(2)} mm vs expected ${expectedOutline.widthMm.toFixed(2)} x ${expectedOutline.heightMm.toFixed(2)} mm (tolerance ±${tol.outlineMm} mm).`,
          'Verify board outline layer scale, units, and mechanical dimensions.',
        );
      }
    }
  }

  // --- 3. Drills (MFG-007, MFG-008, MFG-009, MFG-022, MFG-023) ---
  const allDrills = pack.drills.flatMap(d => [
    ...d.holes.map(h => ({ ...h, file: d.file, drillRole: d.drillRole })),
    ...d.slots.map(s => ({ ...s, file: d.file, drillRole: d.drillRole })),
  ]);

  if (outlineGeomBounds) {
    const b = outlineGeomBounds;
    const ptOut = (x, y) =>
      x < b.minX - tol.outlineMm ||
      x > b.maxX + tol.outlineMm ||
      y < b.minY - tol.outlineMm ||
      y > b.maxY + tol.outlineMm;
    const outOfBounds = allDrills.filter(h =>
      h.x1Mm != null && h.x2Mm != null
        ? ptOut(h.x1Mm, h.y1Mm) || ptOut(h.x2Mm, h.y2Mm)
        : ptOut(h.xMm, h.yMm),
    );
    if (outOfBounds.length > 0) {
      addFinding(
        'MFG-023',
        'P0',
        'Drill hole outside board outline',
        `${outOfBounds.length} drill hole(s) lie outside the board outline bounds [${b.minX}..${b.maxX}, ${b.minY}..${b.maxY}] mm (first at ${outOfBounds[0].xMm}, ${outOfBounds[0].yMm} mm in ${outOfBounds[0].file}).`,
        'Check drill origin alignment and remove stray holes outside the board contour.',
      );
    }
  }

  if (!Array.isArray(snapshot?.vias) && !Array.isArray(snapshot?.holes)) {
    addSkipped('MFG-007', 'snapshot.vias / snapshot.holes not provided; drill count, coordinate, and diameter cross-check skipped');
  } else {
    const viaFiles = pack.drills.filter(d => d.drillRole === 'via');
    const nonViaFiles = pack.drills.filter(d => d.drillRole !== 'via');
    let expectedHoles;
    let exportedHoles;

    if (Array.isArray(snapshot.holes)) {
      expectedHoles = snapshot.holes.map(h => ({
        xMm: h.xMm != null ? finiteNumber(h.xMm) : toMm(h.x, coordUnit),
        yMm: h.yMm != null ? finiteNumber(h.yMm) : toMm(h.y, coordUnit),
        diameterMm: h.holeMm != null ? finiteNumber(h.holeMm) : h.diameterMm != null ? finiteNumber(h.diameterMm) : toMm(h.hole, coordUnit),
      }));
      exportedHoles = withoutRepeatedVias(allDrills, tol);
    } else {
      expectedHoles = snapshot.vias.map(v => ({
        xMm: v.xMm != null ? finiteNumber(v.xMm) : toMm(v.x, coordUnit),
        yMm: v.yMm != null ? finiteNumber(v.yMm) : toMm(v.y, coordUnit),
        diameterMm: v.holeMm != null ? finiteNumber(v.holeMm) : v.diameterMm != null ? finiteNumber(v.diameterMm) : toMm(v.hole, coordUnit),
      }));
      if (viaFiles.length > 0) {
        exportedHoles = viaFiles.flatMap(d => d.holes.map(h => ({ ...h, file: d.file })));
        if (nonViaFiles.length > 0) {
          addSkipped(
            'MFG-007-nonvia',
            `snapshot provides vias only; ${nonViaFiles.map(d => d.file).join(', ')} checked for board bounds only`,
          );
        }
      } else {
        exportedHoles = allDrills;
      }
    }

    if (exportedHoles.length !== expectedHoles.length) {
      addFinding(
        'MFG-007',
        'P0',
        'Drill hole count mismatch',
        `Exported drill data contains ${exportedHoles.length} hole(s), expected ${expectedHoles.length} from board snapshot.`,
        'Verify all vias/holes were exported and no stray drill hits exist.',
      );
    }

    // 1-to-1 nearest match within drillPosMm using exact 2D spatial grid
    const drillGrid = buildSpatialGrid(exportedHoles, tol.drillPosMm);
    const usedExp = new Uint8Array(exportedHoles.length);
    const missing = [];
    const diamMismatches = [];

    for (const exp of expectedHoles) {
      if (exp.xMm === null || exp.yMm === null) {
        missing.push(exp);
        continue;
      }
      const gx = Math.floor(exp.xMm / drillGrid.step);
      const gy = Math.floor(exp.yMm / drillGrid.step);
      let bestIdx = -1;
      let bestDist = Infinity;
      for (let dx = -1; dx <= 1; dx++) {
        for (let dy = -1; dy <= 1; dy++) {
          const bucket = drillGrid.cells.get(`${gx + dx},${gy + dy}`);
          if (!bucket) continue;
          for (let k = 0; k < bucket.length; k++) {
            const j = bucket[k];
            if (usedExp[j]) continue;
            const dist = Math.hypot(exportedHoles[j].xMm - exp.xMm, exportedHoles[j].yMm - exp.yMm);
            if (dist <= tol.drillPosMm && dist < bestDist) {
              bestDist = dist;
              bestIdx = j;
            }
          }
        }
      }
      if (bestIdx < 0) {
        missing.push(exp);
      } else {
        usedExp[bestIdx] = 1;
        const got = exportedHoles[bestIdx];
        if (exp.diameterMm != null && got.diameterMm != null && Math.abs(got.diameterMm - exp.diameterMm) > tol.drillDiamMm) {
          diamMismatches.push({ exp, got });
        }
      }
    }

    const extra = [];
    for (let j = 0; j < exportedHoles.length; j++) {
      if (!usedExp[j]) extra.push(exportedHoles[j]);
    }

    if (missing.length > 0) {
      const sample = missing
        .slice(0, 3)
        .map(h => (h.xMm != null && h.yMm != null ? `(${h.xMm.toFixed(3)}, ${h.yMm.toFixed(3)}) mm` : '(invalid coord)'))
        .join(', ');
      addFinding(
        'MFG-008',
        'P0',
        'Missing drill hole(s) in Excellon output',
        `${missing.length} expected hole(s) missing within ±${tol.drillPosMm} mm: ${sample}.`,
        'Check drill export settings and re-generate Excellon files.',
      );
    }
    if (extra.length > 0) {
      const sample = extra.slice(0, 3).map(h => `(${h.xMm.toFixed(3)}, ${h.yMm.toFixed(3)}) mm`).join(', ');
      addFinding(
        'MFG-009',
        'P0',
        'Unexpected extra drill hole(s) in Excellon output',
        `${extra.length} extra drill hole(s) not present in board snapshot: ${sample}.`,
        'Inspect Excellon drill file for duplicate or stray holes.',
      );
    }
    if (diamMismatches.length > 0) {
      const first = diamMismatches[0];
      addFinding(
        'MFG-022',
        'P1',
        'Drill hole diameter mismatch',
        `${diamMismatches.length} hole(s) deviate in diameter > ±${tol.drillDiamMm} mm (e.g., at (${first.exp.xMm.toFixed(2)}, ${first.exp.yMm.toFixed(2)}) mm: exported ${first.got.diameterMm} mm vs expected ${first.exp.diameterMm} mm).`,
        'Verify drill tool table units and via hole diameter rules.',
      );
    }
  }

  // --- 4. Copper bounds & pad alignment (MFG-024, MFG-025) ---
  if (outlineGeomBounds) {
    const b = outlineGeomBounds;
    for (const g of pack.copperLayers) {
      if (!g.bounds) continue;
      if (
        g.bounds.minX < b.minX - tol.copperMarginMm ||
        g.bounds.maxX > b.maxX + tol.copperMarginMm ||
        g.bounds.minY < b.minY - tol.copperMarginMm ||
        g.bounds.maxY > b.maxY + tol.copperMarginMm
      ) {
        addFinding(
          'MFG-024',
          'P1',
          'Copper primitives extend outside board outline',
          `Copper layer ${g.file} bounds [${g.bounds.minX}..${g.bounds.maxX}, ${g.bounds.minY}..${g.bounds.maxY}] mm exceed board outline by more than ${tol.copperMarginMm} mm.`,
          'Verify copper clearance to board edge and confirm no stray copper exists outside the outline.',
        );
      }
    }
  }

  const topCopper = pack.copperLayers.find(g => g.role === 'top_copper') || null;
  const botCopper = pack.copperLayers.find(g => g.role === 'bottom_copper') || null;
  const topFlashGrid = topCopper ? buildSpatialGrid(topCopper.flashes, tol.padPosMm) : null;
  const botFlashGrid = botCopper ? buildSpatialGrid(botCopper.flashes, tol.padPosMm) : null;
  const hasFlashWithin = (layer, grid, px, py) => {
    const gx = Math.floor(px / grid.step);
    const gy = Math.floor(py / grid.step);
    for (let dx = -1; dx <= 1; dx++) {
      for (let dy = -1; dy <= 1; dy++) {
        const bucket = grid.cells.get(`${gx + dx},${gy + dy}`);
        if (!bucket) continue;
        for (let k = 0; k < bucket.length; k++) {
          const f = layer.flashes[bucket[k]];
          if (Math.hypot(f.xMm - px, f.yMm - py) <= tol.padPosMm) return true;
        }
      }
    }
    return false;
  };
  const placements = snapshot?.placements && typeof snapshot.placements === 'object' ? snapshot.placements : null;
  const parts = snapshot?.parts && typeof snapshot.parts === 'object' ? snapshot.parts : null;
  const { schPinNets, pcbPinNets } = buildPinNetMaps(snapshot, pack.pads);
  const inSchematic = ref => parts !== null && Object.hasOwn(parts, ref);
  const withoutPads = pl => Array.isArray(pl?.pads) && pl.pads.length === 0;

  if (placements) {
    for (const [ref, pl] of Object.entries(placements)) {
      const pins = new Set(schPinNets.get(ref)?.keys());
      if (inSchematic(ref) && Array.isArray(parts[ref]?.pins)) for (const pin of parts[ref].pins) pins.add(String(pin?.pinNumber ?? ''));
      if (!withoutPads(pl) || pins.size === 0) continue;
      addFinding(
        'MFG-030',
        'P0',
        'Part has pins in the schematic but no pad on the board',
        `${ref} has ${pins.size} pin(s) in the schematic, and its footprint${pl.footprint ? ` "${pl.footprint}"` : ''} has no pad on the board: it cannot be soldered or connected.`,
        'Give the part a footprint with its pads, update the board from the schematic, route it and export again. If the editor does show the pads, read the board again.',
        [ref],
      );
    }
    let anySnapshotPads = false;
    const missingPads = [];
    for (const [ref, pl] of Object.entries(placements)) {
      const side = normalizeSide(pl.side ?? pl.layer);
      const layer = side === 'B' ? botCopper : topCopper;
      const grid = side === 'B' ? botFlashGrid : topFlashGrid;
      if (Array.isArray(pl.pads) && pl.pads.length > 0) {
        anySnapshotPads = true;
        if (!layer) {
          addSkipped(`MFG-025:${ref}`, `copper layer for side "${side ?? 'T'}" missing; pad flash alignment for ${ref} not verified`);
        } else {
          for (const pad of pl.pads) {
            const px = pad.xMm != null ? finiteNumber(pad.xMm) : toMm(pad.x, coordUnit);
            const py = pad.yMm != null ? finiteNumber(pad.yMm) : toMm(pad.y, coordUnit);
            if (px === null || py === null) continue;
            if (!hasFlashWithin(layer, grid, px, py)) missingPads.push(`${ref}.${pad.padNumber ?? '?'}`);
          }
        }
      } else if (layer?.bounds) {
        const cx = pl.xMm != null ? finiteNumber(pl.xMm) : toMm(pl.x, coordUnit);
        const cy = pl.yMm != null ? finiteNumber(pl.yMm) : toMm(pl.y, coordUnit);
        if (
          cx !== null && cy !== null &&
          (cx < layer.bounds.minX - 2 || cx > layer.bounds.maxX + 2 || cy < layer.bounds.minY - 2 || cy > layer.bounds.maxY + 2)
        ) {
          addFinding(
            'MFG-025',
            'P1',
            'Component placement outside copper layer bounds',
            `${ref} at (${cx.toFixed(2)}, ${cy.toFixed(2)}) mm falls outside ${layer.file} copper bounds.`,
            'Verify component origin and Gerber export offset.',
            [ref],
          );
        }
      }
    }
    if (!anySnapshotPads) {
      addSkipped('MFG-025-pads', 'snapshot.placements lacks per-pad coordinates; pad-level Gerber flash alignment skipped');
    } else if (missingPads.length > 0) {
      addFinding(
        'MFG-025',
        'P1',
        'PCB pad(s) missing corresponding Gerber copper flash',
        `${missingPads.length} snapshot pad(s) had no matching Gerber flash within ±${tol.padPosMm} mm (e.g., ${missingPads.slice(0, 5).join(', ')}).`,
        'Check footprint pads and Gerber export aperture flashes.',
        missingPads.slice(0, 5).map(p => p.split('.')[0]),
      );
    }
  }

  // --- 5. BOM cross-check (MFG-010..MFG-014) ---
  if (!pack.bom) {
    addSkipped('MFG-010..014', 'bomCsv not provided; BOM cross-check skipped');
  } else if (!parts) {
    addSkipped('MFG-011..014', 'snapshot.parts not provided; BOM vs native schematic reconciliation skipped');
    for (const row of pack.bom.rows) {
      if (row.quantity !== null && row.quantity !== row.designators.length) {
        addFinding(
          'MFG-010',
          'P0',
          'BOM quantity does not match designator count',
          `BOM row ${row.rowNumber} declares Quantity=${row.quantity}, but lists ${row.designators.length} designator(s): ${row.designators.join(', ')}.`,
          'Fix BOM grouping or quantity before submitting to SMT assembly.',
          row.designators,
        );
      }
    }
  } else {
    const bomSeen = new Map();
    let anyFootprintChecked = false;
    let anySupplierChecked = false;

    for (const row of pack.bom.rows) {
      if (row.quantity !== null && row.quantity !== row.designators.length) {
        addFinding(
          'MFG-010',
          'P0',
          'BOM quantity does not match designator count',
          `BOM row ${row.rowNumber} declares Quantity=${row.quantity}, but lists ${row.designators.length} designator(s): ${row.designators.join(', ')}.`,
          'Fix BOM grouping or quantity before submitting to SMT assembly.',
          row.designators,
        );
      }

      for (const ref of row.designators) {
        if (bomSeen.has(ref)) {
          addFinding(
            'MFG-011',
            'P0',
            'Duplicate designator in BOM',
            `Designator ${ref} appears multiple times in BOM (rows ${bomSeen.get(ref)} and ${row.rowNumber}).`,
            'Remove duplicate BOM entry.',
            [ref],
          );
          continue;
        }
        bomSeen.set(ref, row.rowNumber);

        const part = Object.hasOwn(parts, ref) ? parts[ref] : null;
        if (!part) {
          addFinding(
            'MFG-011',
            'P0',
            'Unexpected designator in BOM',
            `Designator ${ref} (BOM row ${row.rowNumber}) does not exist in board snapshot parts.`,
            'Re-export BOM from the current schematic/PCB revision.',
            [ref],
          );
          continue;
        }

        const expectedSupplier = String(part.supplier_part ?? part.supplierPart ?? '').trim();
        if (expectedSupplier) {
          anySupplierChecked = true;
          if (row.supplierPart.toUpperCase() !== expectedSupplier.toUpperCase()) {
            addFinding(
              'MFG-012',
              'P0',
              'BOM LCSC / supplier part number mismatch',
              `${ref} has Supplier Part "${row.supplierPart || '(empty)'}" in BOM vs "${expectedSupplier}" in board snapshot.`,
              'Reconcile LCSC part number between schematic BOM attribute and manufacturing export.',
              [ref],
            );
          }
        }

        const placementForRef = placements && Object.hasOwn(placements, ref) ? placements[ref] : null;
        const snapFootprint = String(part.footprint ?? placementForRef?.footprint ?? '').trim();
        const bomFootprint = row.footprint;
        const effectivePartId = row.supplierPart || expectedSupplier;
        const baseline = lookupBaseline(baselines, effectivePartId);

        if (bomFootprint && snapFootprint) {
          anyFootprintChecked = true;
          if (normalizeFootprint(bomFootprint) !== normalizeFootprint(snapFootprint)) {
            addFinding(
              'MFG-013',
              'P0',
              'BOM footprint mismatches board snapshot footprint',
              `${ref} footprint is "${bomFootprint}" in BOM vs "${snapFootprint}" in board snapshot.`,
              'Update footprint assignment so PCB lands match the ordered LCSC part.',
              [ref],
            );
          }
        }
        const fpToCheck = bomFootprint || snapFootprint;
        if (fpToCheck && baseline?.expectedFootprintPatterns) {
          anyFootprintChecked = true;
          if (!matchesFootprintPatterns(fpToCheck, baseline.expectedFootprintPatterns)) {
            addFinding(
              'MFG-013',
              'P0',
              'Footprint conflicts with LCSC part baseline',
              `${ref} (${effectivePartId}: ${baseline.name}) uses footprint "${fpToCheck}", expected one of [${baseline.expectedFootprintPatterns.join(', ')}].`,
              'Confirm physical package dimensions against the LCSC datasheet before ordering.',
              [ref],
            );
          }
        }
      }
    }

    for (const ref of Object.keys(parts)) {
      if (!bomSeen.has(ref)) {
        addFinding(
          'MFG-014',
          'P0',
          'Missing designator in BOM',
          `Board snapshot component ${ref} is missing from BOM.`,
          'Include all populated components in BOM or mark DNP explicitly.',
          [ref],
        );
      }
    }

    if (Object.keys(parts).length > 0 && !anySupplierChecked) {
      addSkipped('MFG-012', 'snapshot.parts lacks supplier_part fields; LCSC part number comparison skipped');
    }
    if (!anyFootprintChecked) {
      addSkipped('MFG-013', 'neither BOM nor board snapshot includes footprint fields; footprint-to-part check skipped');
    }
  }

  // --- 6. CPL & Polarity cross-check (MFG-015..MFG-020) ---
  if (!pack.cpl) {
    addSkipped('MFG-015..020', 'cplCsv not provided; CPL coordinate and polarity cross-check skipped');
  } else if (!placements) {
    addSkipped('MFG-015..020', 'snapshot.placements not provided; CPL vs native PCB reconciliation skipped');
  } else {
    const cplSeen = new Map();

    for (const row of pack.cpl.rows) {
      const ref = row.designator;
      if (cplSeen.has(ref)) {
        addFinding(
          'MFG-015',
          'P0',
          'Duplicate designator in CPL',
          `Designator ${ref} appears multiple times in CPL (rows ${cplSeen.get(ref)} and ${row.rowNumber}).`,
          'Remove duplicate pick-and-place entry.',
          [ref],
        );
        continue;
      }
      cplSeen.set(ref, row.rowNumber);

      const pl = Object.hasOwn(placements, ref) ? placements[ref] : null;
      if (!pl) {
        addFinding(
          'MFG-015',
          'P0',
          'Unexpected designator in CPL',
          `Designator ${ref} (CPL row ${row.rowNumber}) does not exist in board snapshot placements.`,
          'Re-export pick-and-place coordinates from the latest PCB.',
          [ref],
        );
        continue;
      }

      const expX = pl.xMm != null ? finiteNumber(pl.xMm) : toMm(pl.x, coordUnit);
      const expY = pl.yMm != null ? finiteNumber(pl.yMm) : toMm(pl.y, coordUnit);
      if (row.xMm === null || row.yMm === null || expX === null || expY === null) {
        addFinding(
          'MFG-016',
          'P0',
          'Unparseable CPL coordinate',
          `${ref} has invalid coordinate in CPL or snapshot.`,
          'Ensure CPL coordinates are numeric mm/mil values.',
          [ref],
        );
      } else if (Math.hypot(row.xMm - expX, row.yMm - expY) > tol.cplPosMm) {
        addFinding(
          'MFG-016',
          'P0',
          'CPL placement coordinate mismatch',
          `${ref} CPL coordinate (${row.xMm.toFixed(3)}, ${row.yMm.toFixed(3)}) mm differs from snapshot (${expX.toFixed(3)}, ${expY.toFixed(3)}) mm beyond ±${tol.cplPosMm} mm.`,
          'Check PCB coordinate origin and re-export CPL.',
          [ref],
        );
      }

      const expSide = normalizeSide(pl.side ?? pl.layer);
      if (!row.side || (expSide && row.side !== expSide)) {
        addFinding(
          'MFG-017',
          'P0',
          'CPL top/bottom side mismatch',
          `${ref} CPL layer is "${row.rawLayer}" (${row.side ?? 'unknown'}) vs snapshot side "${expSide}".`,
          'Correct component side in CPL export.',
          [ref],
        );
      }

      const part = parts && Object.hasOwn(parts, ref) ? parts[ref] : null;
      const supplierPart = String(part?.supplier_part ?? part?.supplierPart ?? '').trim();
      const baseline = lookupBaseline(baselines, supplierPart);
      // A code printed on the board is a component only the board has, without pads: nothing is mounted, so there
      // is no polarity to get wrong. A part of the schematic that lost its pads is not one (MFG-030).
      const printed = parts !== null && !inSchematic(ref) && row.withoutPads && withoutPads(pl);
      const isPolarized = !printed && Boolean(
        baseline?.polarized ??
        part?.polarized ??
        pl?.polarized ??
        isLikelyPolarizedDesignator(ref),
      );

      const plRotation = finiteNumber(pl.rotation);
      const explicitZeroOffset = pl.lcscZeroOffsetDeg !== undefined ? finiteNumber(pl.lcscZeroOffsetDeg) : null;
      if (row.rotationDeg === null || plRotation === null) {
        addSkipped(`MFG-018:${ref}`, `missing rotation angle for ${ref}`);
      } else if (isPolarized && !baseline && explicitZeroOffset === null) {
        addSkipped(
          `MFG-018:${ref}`,
          `polarized component ${ref} (${supplierPart || 'no LCSC part'}) has no verified LCSC zero-degree rotation baseline; verify orientation in JLCPCB 3D preview`,
        );
      } else {
        const zeroOffset = explicitZeroOffset ?? finiteNumber(baseline?.lcscZeroOffsetDeg) ?? 0;
        const expectedRot = normDeg(plRotation + zeroOffset);
        const diff = angularDiffDeg(row.rotationDeg, expectedRot);
        if (diff > tol.rotationDeg) {
          const is180 = Math.abs(diff - 180) <= tol.rotationDeg;
          addFinding(
            'MFG-018',
            'P0',
            is180 ? 'CPL 180-degree polarity rotation inversion' : 'CPL rotation angle mismatch',
            `${ref} CPL rotation is ${row.rotationDeg}° vs expected ${expectedRot}° (placement ${plRotation}° + LCSC zero-offset ${zeroOffset}°; delta ${diff.toFixed(1)}°).`,
            'Adjust CPL rotation or verify component pin-1 / cathode zero-degree orientation against the JLCPCB assembly preview.',
            [ref],
          );
        }
      }

      // MFG-019: Polarized pin-net consistency (catches pin-net swap; 0 false positives on legal 180-deg sync rotation)
      if (isPolarized) {
        const schPins = schPinNets.get(ref) ?? null;
        const pcbPins = pcbPinNets.get(ref) ?? null;
        const activePins = pcbPins?.size ? pcbPins : schPins;

        if (!activePins || activePins.size === 0) {
          addSkipped(`MFG-019:${ref}`, `no pin-net connectivity available for polarized component ${ref}`);
        } else {
          let anyPolarityNetCheck = false;

          // 1) Schematic vs PCB pin-net disagreement (e.g., footprint pad swap or dropped PCB connection)
          if (schPins && schPins.size > 0 && pcbPins && pcbPins.size > 0) {
            anyPolarityNetCheck = true;
            for (const [pin, schNet] of schPins.entries()) {
              const pcbNet = pcbPins.get(pin);
              if (pcbNet !== schNet) {
                addFinding(
                  'MFG-019',
                  'P0',
                  'Polarized component pin-net mismatch between schematic and PCB',
                  `${ref} pin ${pin} connects to "${schNet}" in schematic netlist but "${pcbNet ?? '(unconnected)'}" on PCB pads.`,
                  'Synchronize schematic and PCB footprint pin numbering/polarity before fabrication.',
                  [ref],
                );
              }
            }
          }

          // 2) Explicit expected pin-net mapping (from part/baseline)
          const expectedPinNets = part?.expectedPinNets ?? pl?.expectedPinNets ?? null;
          if (expectedPinNets && typeof expectedPinNets === 'object') {
            anyPolarityNetCheck = true;
            for (const [pin, expNet] of Object.entries(expectedPinNets)) {
              const gotNet = activePins.get(String(pin));
              if (gotNet !== expNet) {
                addFinding(
                  'MFG-019',
                  'P0',
                  'Polarized pin connected to wrong net',
                  `${ref} pin ${pin} is connected to "${gotNet ?? '(unconnected)'}", expected "${expNet}".`,
                  'Check polarized component pinout and net assignment.',
                  [ref],
                );
              }
            }
          }

          // 3) Clamping/TVS/diode/LED polarity sanity across power rail and GND
          const cathodePin = String(part?.cathodePin ?? baseline?.cathodePin ?? '');
          const anodePin = String(part?.anodePin ?? baseline?.anodePin ?? '');
          // Which number is the cathode is only known where it was read off the part or given by the caller.
          const assumed = baseline?.pinsChecked || part?.cathodePin ? '' : ' Pin numbering is assumed, not read off this part.';
          if (cathodePin && anodePin && (baseline?.polarityRole === 'clamp_to_gnd' || baseline?.polarityRole === 'diode' || baseline?.polarityRole === 'led')) {
            const kNet = activePins.get(cathodePin);
            const aNet = activePins.get(anodePin);
            if (kNet && aNet) {
              anyPolarityNetCheck = true;
              if (baseline?.polarityRole === 'clamp_to_gnd' && isGroundNet(kNet) && isPositivePowerNet(aNet)) {
                addFinding(
                  'MFG-019',
                  'P0',
                  'Polarized clamp/TVS diode reversed between power rail and GND',
                  `${ref} cathode (pin ${cathodePin}) is on "${kNet}" while anode (pin ${anodePin}) is on positive rail "${aNet}", creating a direct forward-biased short.` + assumed,
                  'Swap cathode to the positive rail and anode to GND (or rotate schematic symbol + update PCB).',
                  [ref],
                );
              } else if (baseline?.polarityRole === 'diode' && isGroundNet(kNet) && isPositivePowerNet(aNet)) {
                addFinding(
                  'MFG-019',
                  'P0',
                  'Polarized diode anode/cathode reversed across power and GND',
                  `${ref} cathode (pin ${cathodePin}) connects to "${kNet}" and anode (pin ${anodePin}) connects to "${aNet}".` + assumed,
                  'Verify diode polarity; forward-biasing a power rail directly into GND causes an immediate short.',
                  [ref],
                );
              } else if (baseline?.polarityRole === 'led' && isPositivePowerNet(kNet) && isGroundNet(aNet)) {
                addFinding(
                  'MFG-019',
                  'P0',
                  'LED cathode/anode reversed across power rail and GND',
                  `${ref} cathode (pin ${cathodePin}) connects to positive rail "${kNet}" while anode (pin ${anodePin}) connects to "${aNet}", leaving the LED permanently reverse-biased.` + assumed,
                  'Swap LED anode and cathode orientation so anode faces the positive rail (via current-limiting resistor) and cathode faces GND.',
                  [ref],
                );
              }
            }
          }

          if (!anyPolarityNetCheck) {
            addSkipped(
              `MFG-019:${ref}`,
              `polarized component ${ref} has only one-sided net data (missing PCB pad nets or polarity pin rules); pin-net polarity not independently verified`,
            );
          }
        }
      }
    }

    for (const ref of Object.keys(placements)) {
      if (!cplSeen.has(ref)) {
        addFinding(
          'MFG-020',
          'P0',
          'Missing designator in CPL',
          `Board placement ${ref} is missing from pick-and-place CPL file.`,
          'Re-export CPL ensuring all SMT/populated components are included.',
          [ref],
        );
      }
    }
  }

  // --- 7. Nets rebuilt from the copper and the drills alone (MFG-026, MFG-027, MFG-028) ---
  const allPads = snapshotPads(snapshot);
  const pads = allPads.filter(p => p.net !== undefined);
  const NET_CHECKS = 'MFG-026..028';
  let copper = null;
  if (!pads.some(p => p.net)) {
    addSkipped(NET_CHECKS, 'snapshot.placements has no pads with nets; shorts, open nets and spacing were not checked in the copper');
  } else {
    try {
      const minGapMm = tol.minGapMm ?? (pack.copperLayers.length > 2 ? 0.09 : 0.10);
      const result = checkCopper(drawCopper(pack), pads, { minGapMm });
      const refsOf = names => [...new Set(names.map(n => n.slice(0, n.lastIndexOf('.'))))];
      const list = names => names.slice(0, 6).join(', ') + (names.length > 6 ? ` and ${names.length - 6} more` : '');
      for (const s of result.shorts) {
        addFinding('MFG-026', 'P0', 'Copper joins different nets', `The exported copper and plated holes join ${s.nets.join(' and ')} (pads ${list(s.pads)}).`, 'Find where the copper of these nets meets on the board, separate it, run DRC and export again.', refsOf(s.pads));
      }
      for (const o of result.opens) {
        addFinding('MFG-027', 'P0', 'Net is not joined in the exported copper', `${o.net} is in ${o.pieces.length} separate pieces: ${o.pieces.slice(0, 4).map(p => list(p)).join(' | ')}.`, 'Finish the routing of this net, or check that its vias and copper pours were exported.', refsOf(o.pieces.slice(1).flat()).slice(0, 5));
      }
      for (const g of result.gaps.filter(g => g.gapMm < minGapMm)) {
        addFinding('MFG-028', 'P1', 'Copper of different nets is closer than the board house can make', `${g.nets.join(' and ')} are at most ${g.gapMm} mm apart on ${g.file} at (${g.xMm}, ${g.yMm}) mm; the limit is ${minGapMm} mm.`, 'Move the copper apart and export again.');
      }
      if (result.bare.length) addSkipped('MFG-027:pads', `no copper at the centre of ${list(result.bare)}: an odd-shaped pad or missing copper; their connections were not checked`);
      if (pads.length < allPads.length) addSkipped('MFG-027:nets', `${allPads.length - pads.length} pad(s) without net data were not checked`);
      copper = { cellMm: result.cellMm, minGapMm, padsChecked: result.padsChecked, platedHoles: result.platedHoles, closestGaps: result.gaps.slice(0, 5), floatingCopper: result.floating.slice(0, 5), floatingCopperCount: result.floating.length };
    } catch (err) {
      if (!(err instanceof CopperUnsupported)) throw err;
      addSkipped(NET_CHECKS, `the copper could not be rebuilt: ${err.message}`);
    }
  }

  // --- 8. Decoupling capacitor distance (MFG-029) ---
  let decoupling = [];
  if (!pads.some(p => p.net)) {
    addSkipped('MFG-029', 'snapshot.placements has no pads with nets; decoupling capacitor distances were not measured');
  } else {
    const checked = checkDecoupling({ pads: allPads, parts: snapshot.parts ?? {}, limits: decouplingLimits });
    decoupling = checked.pins;
    for (const f of checked.findings) {
      addFinding('MFG-029', f.severity, f.title, f.observation, f.suggestion, f.designators);
      // The distance is measured; a provisional limit is not a fact about this part.
      if (f.provisional) findings.at(-1).evidenceSource = 'unverified';
    }
    for (const s of checked.skipped) addSkipped(s.checkId, s.reason);
  }

  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of findings) counts[f.severity] = (counts[f.severity] || 0) + 1;

  let status = 'pass';
  if (counts.P0 > 0 || counts.P1 > 0) status = 'fail';
  else if (skippedChecks.length > 0) status = 'incomplete';

  return {
    schemaVersion: 1,
    status,
    counts,
    findings,
    skippedChecks,
    packSummary: pack.summary,
    copper,
    decoupling,
    tolerances: tol,
    baselineSnapshotDate: DEFAULT_BASELINES.snapshotDate,
    notice: PROVENANCE_NOTICE,
  };
}

/**
 * Evidence to record from a cross-check (#588). Every conclusion compares exported manufacturing
 * artifacts against the board snapshot, so each suggestion lists the read exports in `files` and
 * names them by hash in `reference` — zero circuit-object pseudo-IR (`part:`/`placement:`).
 * The host takes no "pass" from this run that an entry here speaks against (#452); a check in
 * `skipped` speaks only against the whole (`dependsOn: []`). `exports` is `[{ path, sha256 }]`.
 */
export function suggestedEvidence(findings, exports = [], { unlisted = 0, skipped = [] } = {}) {
  const read = exports.map(e => `${e.path.split(/[\\/]/).pop()}:${String(e.sha256).slice(0, 12)}`).join(', ');
  const of = reference => (read ? `${reference} (${read})` : reference);
  const files = exports.map(e => e.path);
  const whole = { reference: of('mfg_cross_check'), files };
  const entries = findings.map(f => ({
    subject: f.title,
    verdict: 'fail',
    reference: of(`mfg_cross_check ${f.ruleId}`),
    files,
  }));
  if (unlisted > 0) entries.push({ subject: `另有 ${unlisted} 条 P0/P1 发现没列在这里，见 diff.json`, verdict: 'fail', ...whole });
  if (skipped.length > 0) {
    const ids = [...new Set(skipped.map(s => s.checkId))].join('、');
    entries.push({ subject: `没做的检查：${ids}`, verdict: 'unverified', ...whole, dependsOn: [] });
  }
  return [...entries, whole];
}

/**
 * Structured zero-IR `ToolObservation` items ingested directly into the host Evidence DAG (#588).
 */
export function observationsFromCrossCheck(findings, exports = [], { unlisted = 0, skipped = [] } = {}) {
  const artifactRefs = exports.map(e => e.path);
  const observations = findings.map(f => ({
    subject: f.title,
    verdict: 'fail',
    summary: `mfg_cross_check ${f.ruleId}`,
    artifactRefs,
    detail: { ruleId: f.ruleId, designators: [...new Set(f.designators ?? [])].sort() },
  }));
  if (unlisted > 0) {
    observations.push({
      subject: `另有 ${unlisted} 条 P0/P1 发现没列在这里，见 diff.json`,
      verdict: 'fail',
      summary: `mfg_cross_check reported ${unlisted} additional severe finding(s)`,
      artifactRefs,
    });
  }
  if (skipped.length > 0) {
    const ids = [...new Set(skipped.map(s => s.checkId))].join('、');
    observations.push({
      subject: `没做的检查：${ids}`,
      verdict: 'unverified',
      summary: `mfg_cross_check skipped checks: ${ids}`,
      artifactRefs,
    });
  }
  if (observations.length === 0) {
    observations.push({
      subject: '制造文件交叉校验无 P0/P1 冲突',
      verdict: 'pass',
      summary: 'mfg_cross_check passed with 0 severe findings and 0 skipped checks',
      artifactRefs,
    });
  }
  return observations;
}

/** The export files a cross-check read, each with its SHA-256; a Gerber directory gives its files. */
export function exportsRead(inputs) {
  const out = [];
  const add = file => out.push({ path: file, sha256: crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex') });
  for (const [key, value] of Object.entries(inputs)) {
    if (!value) continue;
    if (key !== 'gerberDir') add(value);
    else for (const entry of fs.readdirSync(value, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      if (entry.isFile()) add(path.join(value, entry.name));
    }
  }
  return out;
}
