// Zero-dependency Gerber RS-274X / X2 parser for manufacturing cross-checking.
// Extracts format spec, units, X2 attributes, apertures/macros, copper/mask/outline primitives,
// bounding boxes, flash pad coordinates, and board outline loop closure.
import path from 'node:path';

/** Classify a Gerber/Excellon filename and optional X2 FileFunction into a semantic layer role. */
export function classifyLayer(filePath, fileFunction = null) {
  const base = path.posix.basename(filePath);
  const lower = base.toLowerCase();
  const ext = path.posix.extname(lower);

  if (fileFunction) {
    const fn = fileFunction.toLowerCase();
    if (fn.startsWith('copper,')) {
      if (fn.includes(',top')) return { role: 'top_copper', copperIndex: 1 };
      if (fn.includes(',bot')) return { role: 'bottom_copper', copperIndex: -1 };
      const m = fn.match(/^copper,l(\d+)/);
      return { role: 'inner_copper', copperIndex: m ? Number(m[1]) : 2 };
    }
    if (fn.startsWith('profile')) return { role: 'board_outline', copperIndex: null };
    if (fn.startsWith('soldermask,top')) return { role: 'top_soldermask', copperIndex: null };
    if (fn.startsWith('soldermask,bot')) return { role: 'bottom_soldermask', copperIndex: null };
    if (fn.startsWith('legend,top')) return { role: 'top_silkscreen', copperIndex: null };
    if (fn.startsWith('legend,bot')) return { role: 'bottom_silkscreen', copperIndex: null };
    if (fn.startsWith('paste,top')) return { role: 'top_paste', copperIndex: null };
    if (fn.startsWith('paste,bot')) return { role: 'bottom_paste', copperIndex: null };
    if (fn.includes('plated') || fn.includes('nonplated')) return { role: 'drill', copperIndex: null };
  }

  if (ext === '.drl' || ext === '.xln' || ext === '.exc' || lower.includes('drill_')) {
    return { role: 'drill', copperIndex: null };
  }
  if (ext === '.gtl' || /toplayer|f_cu|f\.cu/.test(lower)) return { role: 'top_copper', copperIndex: 1 };
  if (ext === '.gbl' || /bottomlayer|b_cu|b\.cu/.test(lower)) return { role: 'bottom_copper', copperIndex: -1 };
  const innerExt = ext.match(/^\.gp?(\d+)$/);
  if (innerExt) return { role: 'inner_copper', copperIndex: Number(innerExt[1]) };
  const innerName = lower.match(/innerlayer(\d+)|in(\d+)_cu|in(\d+)\.cu/);
  if (innerName) {
    const idx = Number(innerName[1] || innerName[2] || innerName[3]);
    return { role: 'inner_copper', copperIndex: idx };
  }
  if (ext === '.gko' || ext === '.gm1' || /boardoutline|edge_cuts|edge\.cuts|outline/.test(lower)) {
    return { role: 'board_outline', copperIndex: null };
  }
  if (ext === '.gts' || /topsoldermask|f_mask|f\.mask/.test(lower)) return { role: 'top_soldermask', copperIndex: null };
  if (ext === '.gbs' || /bottomsoldermask|b_mask|b\.mask/.test(lower)) return { role: 'bottom_soldermask', copperIndex: null };
  if (ext === '.gto' || /topsilkscreen|f_silks|f\.silks/.test(lower)) return { role: 'top_silkscreen', copperIndex: null };
  if (ext === '.gbo' || /bottomsilkscreen|b_silks|b\.silks/.test(lower)) return { role: 'bottom_silkscreen', copperIndex: null };
  if (ext === '.gtp' || /toppaste|f_paste|f\.paste/.test(lower)) return { role: 'top_paste', copperIndex: null };
  if (ext === '.gbp' || /bottompaste|b_paste|b\.paste/.test(lower)) return { role: 'bottom_paste', copperIndex: null };
  return { role: 'unknown', copperIndex: null };
}

function parseGerberCoord(raw, intDigits, decDigits, zeroMode, scaleDiv) {
  let sign = 1;
  let digits = raw;
  const c0 = digits.charCodeAt(0);
  if (c0 === 45) { // '-'
    sign = -1;
    digits = digits.slice(1);
  } else if (c0 === 43) { // '+'
    digits = digits.slice(1);
  }
  const total = intDigits + decDigits;
  if (zeroMode === 'T') {
    if (digits.length < total) digits = digits.padEnd(total, '0');
  } else if (digits.length < total) {
    digits = digits.padStart(total, '0');
  }
  return sign * (Number(digits) / scaleDiv);
}

const TWO_PI = Math.PI * 2;
const CARDINAL_ANGLES = [0, Math.PI / 2, Math.PI, (Math.PI * 3) / 2];

function normRad(a) {
  const r = a % TWO_PI;
  return r < 0 ? r + TWO_PI : r;
}

/** Expand bounds for a G02 (CW) / G03 (CCW) circular arc in G75 (multi-quadrant) or G74 (single-quadrant) mode. */
function expandArcBounds(bounds, x1, y1, x2, y2, iOff, jOff, isCw, multiQuadrant, r) {
  let cx;
  let cy;
  let arcR;
  if (multiQuadrant) {
    cx = x1 + iOff;
    cy = y1 + jOff;
    arcR = Math.hypot(iOff, jOff);
  } else {
    // G74 single-quadrant: I and J are unsigned magnitudes; select the center giving <= 90 deg sweep in isCw direction.
    const ai = Math.abs(iOff);
    const aj = Math.abs(jOff);
    arcR = Math.hypot(ai, aj);
    if (!(arcR > 0)) return;
    let bestErr = Infinity;
    for (const sx of [-1, 1]) {
      for (const sy of [-1, 1]) {
        const candX = x1 + sx * ai;
        const candY = y1 + sy * aj;
        const rErr = Math.abs(Math.hypot(x2 - candX, y2 - candY) - arcR);
        const a1 = normRad(Math.atan2(y1 - candY, x1 - candX));
        const a2 = normRad(Math.atan2(y2 - candY, x2 - candX));
        const sweep = isCw ? normRad(a1 - a2) : normRad(a2 - a1);
        if (sweep <= Math.PI / 2 + 1e-3 && rErr < bestErr) {
          bestErr = rErr;
          cx = candX;
          cy = candY;
        }
      }
    }
    if (cx === undefined) return;
  }

  if (!(arcR > 0)) return;
  if (multiQuadrant && Math.hypot(x2 - x1, y2 - y1) < 1e-4) {
    expandBounds(bounds, cx, cy, arcR + r);
    return;
  }
  const a1 = normRad(Math.atan2(y1 - cy, x1 - cx));
  const a2 = normRad(Math.atan2(y2 - cy, x2 - cx));
  const sweep = isCw ? normRad(a1 - a2) : normRad(a2 - a1);
  for (const c of CARDINAL_ANGLES) {
    const off = isCw ? normRad(a1 - c) : normRad(c - a1);
    if (off > 1e-9 && off < sweep - 1e-9) {
      expandBounds(bounds, cx + arcR * Math.cos(c), cy + arcR * Math.sin(c), r);
    }
  }
}

/** Half extents of a standard aperture along X and Y (rectangles and obrounds are not square). */
function apertureExtent(def) {
  if (!def) return { rx: 0, ry: 0 };
  const nums = def.params || [];
  if ((def.type === 'R' || def.type === 'O') && nums.length >= 2) {
    return { rx: Math.abs(nums[0]) / 2, ry: Math.abs(nums[1]) / 2 };
  }
  // Circle and polygon: first parameter is the (outer) diameter. Macros: best effort.
  const r = nums.length >= 1 ? Math.abs(nums[0]) / 2 : 0;
  return { rx: r, ry: r };
}

function expandBounds(bounds, x, y, r = 0, ry = r) {
  if (!Number.isFinite(x) || !Number.isFinite(y)) return;
  if (x - r < bounds.minX) bounds.minX = x - r;
  if (x + r > bounds.maxX) bounds.maxX = x + r;
  if (y - ry < bounds.minY) bounds.minY = y - ry;
  if (y + ry > bounds.maxY) bounds.maxY = y + ry;
  bounds.empty = false;
}

function finalizeBounds(bounds) {
  if (bounds.empty) return null;
  return {
    minX: Number(bounds.minX.toFixed(6)),
    minY: Number(bounds.minY.toFixed(6)),
    maxX: Number(bounds.maxX.toFixed(6)),
    maxY: Number(bounds.maxY.toFixed(6)),
    widthMm: Number((bounds.maxX - bounds.minX).toFixed(4)),
    heightMm: Number((bounds.maxY - bounds.minY).toFixed(4)),
  };
}

/**
 * Evaluate board outline closure from line/arc segments.
 * Endpoints are snapped to a 0.01 mm grid so sub-micron rounding never causes false open vertices.
 * Every vertex in a set of closed loops must have an even degree >= 2.
 */
export function analyzeOutlineClosure(segments) {
  if (!segments.length) {
    return { closed: false, segmentCount: 0, openVertexCount: 0, openVertices: [], areaEstimateMm2: 0 };
  }
  const snap = v => Math.round(v * 100); // 0.01 mm grid
  const degree = new Map();
  const coords = new Map();
  // A line drawn twice (often back and forth) is still one edge of the contour.
  const seen = new Set();

  for (const seg of segments) {
    const k1 = `${snap(seg.x1)},${snap(seg.y1)}`;
    const k2 = `${snap(seg.x2)},${snap(seg.y2)}`;
    if (!seg.isArc && k1 !== k2) {
      const edge = k1 < k2 ? `${k1}|${k2}` : `${k2}|${k1}`;
      if (seen.has(edge)) continue;
      seen.add(edge);
    }
    // Full-circle arc (x1 == x2 && y1 == y2) is itself a closed loop of degree +2.
    if (k1 === k2) {
      if (seg.isArc) {
        degree.set(k1, (degree.get(k1) || 0) + 2);
        coords.set(k1, { x: seg.x1, y: seg.y1 });
      }
      continue;
    }
    degree.set(k1, (degree.get(k1) || 0) + 1);
    degree.set(k2, (degree.get(k2) || 0) + 1);
    coords.set(k1, { x: seg.x1, y: seg.y1 });
    coords.set(k2, { x: seg.x2, y: seg.y2 });
  }

  const openVertices = [];
  for (const [key, deg] of degree.entries()) {
    if (deg % 2 !== 0) {
      const pt = coords.get(key);
      openVertices.push({ xMm: Number(pt.x.toFixed(4)), yMm: Number(pt.y.toFixed(4)), degree: deg });
    }
  }

  return {
    closed: degree.size > 0 && openVertices.length === 0,
    segmentCount: segments.length,
    openVertexCount: openVertices.length,
    openVertices: openVertices.slice(0, 20),
  };
}

/**
 * Parse a single Gerber RS-274X / X2 text file. `sink`, when given, receives what is drawn, in order:
 * `shape({ op: 'draw' | 'move' | 'flash' | 'region', ... })` (`region` ends a G36 region) and
 * `unsupported(what)` for syntax that would change the picture but is not modelled.
 */
export function parseGerber(text, filePath = '', sink = null) {
  let hasFormatSpec = false;
  let hasEof = false;
  let zeroMode = 'L';
  let coordMode = 'A';
  let xInt = 3, xDec = 6, yInt = 3, yDec = 6;
  let xDiv = 1e6, yDiv = 1e6;
  let unitScale = 1; // 1 for mm, 25.4 for inch
  let unit = 'mm';
  let fileFunction = null;
  let polarity = 'D';
  let inRegion = false;
  let interp = 'G01';
  let multiQuadrant = true;
  let currentAperture = null;
  let curX = 0;
  let curY = 0;
  let lastOp = null;

  const preRole = classifyLayer(filePath).role;
  let isOutlineCandidate = preRole === 'board_outline' || preRole === 'unknown';

  const apertures = new Map();
  const macros = new Map();
  const flashes = [];
  const outlineSegments = [];
  const bounds = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity, empty: true };
  const outlineBounds = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity, empty: true };
  let drawCount = 0;
  let flashCount = 0;
  let regionCount = 0;
  let regionVertexCount = 0;
  let regionHasContour = false;
  let clearPolarityOps = 0;

  // Strip CR and split into extended parameter blocks (%...%) and normal command words (*).
  const src = text.includes('\r') ? text.replace(/\r/g, '') : text;
  let i = 0;
  const n = src.length;

  while (i < n) {
    const ch = src.charCodeAt(i);
    if (ch === 10 || ch === 32 || ch === 9) { // \n, ' ', \t
      i++;
      continue;
    }
    if (ch === 37) { // '%'
      const end = src.indexOf('%', i + 1);
      if (end < 0) break;
      const block = src.slice(i + 1, end).trim();
      i = end + 1;
      processExtendedParam(block);
      continue;
    }
    const end = src.indexOf('*', i);
    if (end < 0) break;
    let cmd = src.slice(i, end);
    i = end + 1;
    if (cmd.includes('\n')) cmd = cmd.replace(/\n/g, '');
    cmd = cmd.trim();
    if (cmd) processCommand(cmd);
  }

  function processExtendedParam(block) {
    if (block.startsWith('AM')) {
      const starIdx = block.indexOf('*');
      if (starIdx > 2) {
        const macroName = block.slice(2, starIdx).trim();
        macros.set(macroName, block.slice(starIdx + 1));
      }
      return;
    }
    // Multiple sub-parameters may sit inside one %...% block separated by '*'.
    const parts = block.split('*').map(s => s.trim()).filter(Boolean);
    for (const p of parts) {
      if (p.startsWith('FS')) {
        const m = p.match(/^FS([LT])([AI])X(\d)(\d)Y(\d)(\d)$/);
        if (m) {
          hasFormatSpec = true;
          zeroMode = m[1];
          coordMode = m[2];
          xInt = Number(m[3]);
          xDec = Number(m[4]);
          yInt = Number(m[5]);
          yDec = Number(m[6]);
          xDiv = Math.pow(10, xDec);
          yDiv = Math.pow(10, yDec);
        }
      } else if (p === 'MOMM') {
        unit = 'mm';
        unitScale = 1;
      } else if (p === 'MOIN') {
        unit = 'in';
        unitScale = 25.4;
      } else if (p.startsWith('ADD')) {
        const m = p.match(/^ADD(\d+)([A-Za-z_.$][A-Za-z0-9_.$]*)(?:,(.+))?$/);
        if (m) {
          const code = Number(m[1]);
          const type = m[2];
          const raw = m[3] ? m[3].split('X').map(Number).filter(Number.isFinite) : [];
          // `params` scales every number as a length; `raw` keeps counts and angles as written.
          apertures.set(code, { code, type, params: raw.map(v => v * unitScale), raw, scale: unitScale, isMacro: macros.has(type) });
        }
      } else if (p === 'LPD') {
        polarity = 'D';
      } else if (p === 'LPC') {
        polarity = 'C';
      } else if (p.startsWith('TF.FileFunction,')) {
        fileFunction = p.slice('TF.FileFunction,'.length);
        isOutlineCandidate = classifyLayer(filePath, fileFunction).role === 'board_outline';
      } else if (/^(SR(?!X1Y1(I0(\.0*)?J0(\.0*)?)?$)(?=X)|AB|LM[XY]|LR(?![-+]?0*(\.0*)?$)|LS(?!0*1(\.0*)?$)|IPNEG)/.test(p)) {
        sink?.unsupported(`Gerber command ${p}`);
      }
    }
  }

  function processCommand(cmd) {
    const c0 = cmd.charCodeAt(0);
    if (c0 === 71 && cmd.startsWith('G04')) return; // comment
    if (c0 === 77 && (cmd === 'M02' || cmd === 'M00')) {
      hasEof = true;
      return;
    }

    // Handle leading G codes (standalone or compound, e.g., G01X...Y...D01, G91X...D01, G54D10)
    let rest = cmd;
    while (rest.length > 0 && rest.charCodeAt(0) === 71) { // 'G'
      const gm = rest.match(/^G(\d{1,2})/);
      if (!gm) break;
      const gnum = Number(gm[1]);
      if (gnum === 1) interp = 'G01';
      else if (gnum === 2) interp = 'G02';
      else if (gnum === 3) interp = 'G03';
      else if (gnum === 36) {
        inRegion = true;
        regionVertexCount = 0;
        regionHasContour = false;
      } else if (gnum === 37) {
        if (inRegion && (regionHasContour || regionVertexCount >= 3)) regionCount++;
        inRegion = false;
        regionHasContour = false;
        sink?.shape({ op: 'region', polarity });
      } else if (gnum === 70) {
        unit = 'in';
        unitScale = 25.4;
      } else if (gnum === 71) {
        unit = 'mm';
        unitScale = 1;
      } else if (gnum === 74) {
        multiQuadrant = false;
      } else if (gnum === 75) {
        multiQuadrant = true;
      } else if (gnum === 90) {
        coordMode = 'A';
      } else if (gnum === 91) {
        coordMode = 'I';
      }
      rest = rest.slice(gm[0].length);
    }
    if (!rest) return;

    // Aperture selection D10+
    if (rest.charCodeAt(0) === 68) { // 'D'
      const apSel = rest.match(/^D(\d+)$/);
      if (apSel && Number(apSel[1]) >= 10) {
        currentAperture = Number(apSel[1]);
        return;
      }
    }

    // Coordinate + operation word: X..Y..I..J..D01/D02/D03
    const coordMatch = rest.match(/^(?:X([+-]?\d+))?(?:Y([+-]?\d+))?(?:I([+-]?\d+))?(?:J([+-]?\d+))?(?:D0?([123]))?$/);
    if (!coordMatch) return;
    const [, xRaw, yRaw, iRaw, jRaw, dRaw] = coordMatch;
    if (!xRaw && !yRaw && !dRaw) return;

    const prevX = curX;
    const prevY = curY;
    if (xRaw !== undefined) {
      const val = parseGerberCoord(xRaw, xInt, xDec, zeroMode, xDiv) * unitScale;
      curX = coordMode === 'A' ? val : curX + val;
    }
    if (yRaw !== undefined) {
      const val = parseGerberCoord(yRaw, yInt, yDec, zeroMode, yDiv) * unitScale;
      curY = coordMode === 'A' ? val : curY + val;
    }
    const op = dRaw ? `D0${dRaw}` : lastOp;
    if (dRaw) lastOp = op;

    const apDef = currentAperture != null ? apertures.get(currentAperture) : null;
    const { rx, ry } = inRegion ? { rx: 0, ry: 0 } : apertureExtent(apDef);
    const r = Math.max(rx, ry);
    if (sink && op) {
      const i = iRaw === undefined ? 0 : parseGerberCoord(iRaw, xInt, xDec, zeroMode, xDiv) * unitScale;
      const j = jRaw === undefined ? 0 : parseGerberCoord(jRaw, yInt, yDec, zeroMode, yDiv) * unitScale;
      sink.shape({
        op: op === 'D01' ? 'draw' : op === 'D02' ? 'move' : 'flash',
        x0: prevX, y0: prevY, x: curX, y: curY, i, j,
        arc: interp !== 'G01' && (iRaw !== undefined || jRaw !== undefined),
        clockwise: interp === 'G02', multiQuadrant, inRegion, polarity, aperture: apDef, macros,
      });
    }

    if (op === 'D01') {
      if (polarity === 'C') clearPolarityOps++;
      const isArc = interp === 'G02' || interp === 'G03';
      const hasArcCenter = isArc && (iRaw !== undefined || jRaw !== undefined);
      const iOff = hasArcCenter && iRaw !== undefined ? parseGerberCoord(iRaw, xInt, xDec, zeroMode, xDiv) * unitScale : 0;
      const jOff = hasArcCenter && jRaw !== undefined ? parseGerberCoord(jRaw, yInt, yDec, zeroMode, yDiv) * unitScale : 0;

      if (inRegion) {
        regionVertexCount++;
        if (regionVertexCount >= 3) regionHasContour = true;
        expandBounds(bounds, prevX, prevY, 0);
        expandBounds(bounds, curX, curY, 0);
        if (hasArcCenter) {
          expandArcBounds(bounds, prevX, prevY, curX, curY, iOff, jOff, interp === 'G02', multiQuadrant, 0);
        }
      } else {
        drawCount++;
        expandBounds(bounds, prevX, prevY, rx, ry);
        expandBounds(bounds, curX, curY, rx, ry);
        if (hasArcCenter) {
          expandArcBounds(bounds, prevX, prevY, curX, curY, iOff, jOff, interp === 'G02', multiQuadrant, r);
        }
        if (isOutlineCandidate) {
          expandBounds(outlineBounds, prevX, prevY, 0);
          expandBounds(outlineBounds, curX, curY, 0);
          if (hasArcCenter) {
            expandArcBounds(outlineBounds, prevX, prevY, curX, curY, iOff, jOff, interp === 'G02', multiQuadrant, 0);
          }
          outlineSegments.push({ x1: prevX, y1: prevY, x2: curX, y2: curY, isArc });
        }
      }
    } else if (op === 'D02') {
      if (inRegion) regionVertexCount = 1;
    } else if (op === 'D03') {
      if (polarity === 'C') clearPolarityOps++;
      flashCount++;
      expandBounds(bounds, curX, curY, rx, ry);
      flashes.push({
        xMm: Math.round(curX * 1e5) / 1e5,
        yMm: Math.round(curY * 1e5) / 1e5,
        aperture: currentAperture,
        radiusMm: Math.round(r * 1e5) / 1e5,
      });
    }
  }

  const classification = classifyLayer(filePath, fileFunction);
  const primitiveCount = drawCount + flashCount + regionCount;
  let outline = null;
  if (classification.role === 'board_outline') {
    outline = {
      ...analyzeOutlineClosure(outlineSegments),
      bounds: finalizeBounds(outlineBounds),
    };
  }

  return {
    file: filePath,
    role: classification.role,
    copperIndex: classification.copperIndex,
    fileFunction,
    unit,
    hasFormatSpec,
    hasEof,
    apertureCount: apertures.size,
    macroCount: macros.size,
    drawCount,
    flashCount,
    regionCount,
    primitiveCount,
    clearPolarityOps,
    isEmpty: primitiveCount === 0,
    bounds: finalizeBounds(bounds),
    flashes,
    outline,
  };
}
