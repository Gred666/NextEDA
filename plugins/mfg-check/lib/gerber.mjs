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
  const innerExt = ext.match(/^\.g(\d+)$/);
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

function parseGerberCoord(raw, intDigits, decDigits, zeroMode) {
  let sign = 1;
  let digits = raw;
  if (digits.startsWith('-')) {
    sign = -1;
    digits = digits.slice(1);
  } else if (digits.startsWith('+')) {
    digits = digits.slice(1);
  }
  const total = intDigits + decDigits;
  if (zeroMode === 'T') {
    digits = digits.padEnd(total, '0');
  } else {
    digits = digits.padStart(total, '0');
  }
  return sign * (Number(digits) / Math.pow(10, decDigits));
}

function apertureRadius(def) {
  if (!def) return 0;
  const nums = def.params || [];
  if (def.type === 'C' && nums.length >= 1) return Math.abs(nums[0]) / 2;
  if ((def.type === 'R' || def.type === 'O') && nums.length >= 2) {
    return Math.max(Math.abs(nums[0]), Math.abs(nums[1])) / 2;
  }
  if (def.type === 'P' && nums.length >= 1) return Math.abs(nums[0]) / 2;
  if (nums.length >= 1) return Math.abs(nums[0]) / 2;
  return 0;
}

function expandBounds(bounds, x, y, r = 0) {
  if (!Number.isFinite(x) || !Number.isFinite(y)) return;
  if (x - r < bounds.minX) bounds.minX = x - r;
  if (x + r > bounds.maxX) bounds.maxX = x + r;
  if (y - r < bounds.minY) bounds.minY = y - r;
  if (y + r > bounds.maxY) bounds.maxY = y + r;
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

  for (const seg of segments) {
    const k1 = `${snap(seg.x1)},${snap(seg.y1)}`;
    const k2 = `${snap(seg.x2)},${snap(seg.y2)}`;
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

/** Parse a single Gerber RS-274X / X2 text file. */
export function parseGerber(text, filePath = '') {
  let hasFormatSpec = false;
  let hasEof = false;
  let zeroMode = 'L';
  let coordMode = 'A';
  let xInt = 3, xDec = 6, yInt = 3, yDec = 6;
  let unitScale = 1; // 1 for mm, 25.4 for inch
  let unit = 'mm';
  let fileFunction = null;
  let polarity = 'D';
  let inRegion = false;
  let interp = 'G01';
  let currentAperture = null;
  let curX = 0;
  let curY = 0;
  let lastOp = null;

  const apertures = new Map();
  const macros = new Map();
  const flashes = [];
  const outlineSegments = [];
  const bounds = { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity, empty: true };
  let drawCount = 0;
  let flashCount = 0;
  let regionCount = 0;
  let regionVertexCount = 0;
  let clearPolarityOps = 0;

  // Strip CR/LF and split into extended parameter blocks (%...%) and normal command words (*).
  const src = text.replace(/\r/g, '');
  let i = 0;
  const n = src.length;

  while (i < n) {
    const ch = src[i];
    if (ch === '\n' || ch === ' ' || ch === '\t') {
      i++;
      continue;
    }
    if (ch === '%') {
      const end = src.indexOf('%', i + 1);
      if (end < 0) break;
      const block = src.slice(i + 1, end).trim();
      i = end + 1;
      processExtendedParam(block);
      continue;
    }
    const end = src.indexOf('*', i);
    if (end < 0) break;
    const cmd = src.slice(i, end).replace(/\n/g, '').trim();
    i = end + 1;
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
          const params = m[3]
            ? m[3].split('X').map(v => Number(v) * unitScale).filter(Number.isFinite)
            : [];
          apertures.set(code, { code, type, params, isMacro: macros.has(type) });
        }
      } else if (p === 'LPD') {
        polarity = 'D';
      } else if (p === 'LPC') {
        polarity = 'C';
      } else if (p.startsWith('TF.FileFunction,')) {
        fileFunction = p.slice('TF.FileFunction,'.length);
      }
    }
  }

  function processCommand(cmd) {
    if (cmd.startsWith('G04')) return; // comment
    if (cmd === 'M02' || cmd === 'M00') {
      hasEof = true;
      return;
    }
    if (cmd === 'G36') {
      inRegion = true;
      regionVertexCount = 0;
      return;
    }
    if (cmd === 'G37') {
      if (inRegion && regionVertexCount >= 3) regionCount++;
      inRegion = false;
      return;
    }
    if (cmd === 'G70') {
      unit = 'in';
      unitScale = 25.4;
      return;
    }
    if (cmd === 'G71') {
      unit = 'mm';
      unitScale = 1;
      return;
    }
    if (cmd === 'G90') {
      coordMode = 'A';
      return;
    }
    if (cmd === 'G91') {
      coordMode = 'I';
      return;
    }

    // Handle leading G codes (e.g., G01X...Y...D01, G54D10)
    let rest = cmd;
    while (rest.length > 0) {
      const gm = rest.match(/^G(\d{1,2})/);
      if (!gm) break;
      const gnum = Number(gm[1]);
      if (gnum === 1) interp = 'G01';
      else if (gnum === 2) interp = 'G02';
      else if (gnum === 3) interp = 'G03';
      else if (gnum === 36) {
        inRegion = true;
        regionVertexCount = 0;
      } else if (gnum === 37) {
        if (inRegion && regionVertexCount >= 3) regionCount++;
        inRegion = false;
      }
      rest = rest.slice(gm[0].length);
    }

    // Aperture selection D10+
    const apSel = rest.match(/^D(\d+)$/);
    if (apSel && Number(apSel[1]) >= 10) {
      currentAperture = Number(apSel[1]);
      return;
    }

    // Coordinate + operation word: X..Y..I..J..D01/D02/D03
    const coordMatch = rest.match(/^(?:X([+-]?\d+))?(?:Y([+-]?\d+))?(?:I([+-]?\d+))?(?:J([+-]?\d+))?(?:D0?([123]))?$/);
    if (!coordMatch) return;
    const [, xRaw, yRaw, iRaw, jRaw, dRaw] = coordMatch;
    if (!xRaw && !yRaw && !dRaw) return;

    const prevX = curX;
    const prevY = curY;
    if (xRaw !== undefined) {
      const val = parseGerberCoord(xRaw, xInt, xDec, zeroMode) * unitScale;
      curX = coordMode === 'A' ? val : curX + val;
    }
    if (yRaw !== undefined) {
      const val = parseGerberCoord(yRaw, yInt, yDec, zeroMode) * unitScale;
      curY = coordMode === 'A' ? val : curY + val;
    }
    const op = dRaw ? `D0${dRaw}` : lastOp;
    if (dRaw) lastOp = op;

    const apDef = currentAperture != null ? apertures.get(currentAperture) : null;
    const r = inRegion ? 0 : apertureRadius(apDef);

    if (op === 'D01') {
      if (polarity === 'C') clearPolarityOps++;
      if (inRegion) {
        regionVertexCount++;
        expandBounds(bounds, prevX, prevY, 0);
        expandBounds(bounds, curX, curY, 0);
      } else {
        drawCount++;
        expandBounds(bounds, prevX, prevY, r);
        expandBounds(bounds, curX, curY, r);
        // For circular arcs with I/J center offsets, include arc radius conservatively.
        const isArc = interp === 'G02' || interp === 'G03';
        if (isArc && (iRaw !== undefined || jRaw !== undefined)) {
          const iOff = iRaw ? parseGerberCoord(iRaw, xInt, xDec, zeroMode) * unitScale : 0;
          const jOff = jRaw ? parseGerberCoord(jRaw, yInt, yDec, zeroMode) * unitScale : 0;
          const cx = prevX + iOff;
          const cy = prevY + jOff;
          const arcR = Math.hypot(iOff, jOff);
          if (Math.hypot(curX - prevX, curY - prevY) < 1e-4 && arcR > 0) {
            expandBounds(bounds, cx, cy, arcR + r);
          }
        }
        outlineSegments.push({ x1: prevX, y1: prevY, x2: curX, y2: curY, isArc });
      }
    } else if (op === 'D02') {
      if (inRegion) regionVertexCount = 1;
    } else if (op === 'D03') {
      if (polarity === 'C') clearPolarityOps++;
      flashCount++;
      expandBounds(bounds, curX, curY, r);
      flashes.push({
        xMm: Number(curX.toFixed(5)),
        yMm: Number(curY.toFixed(5)),
        aperture: currentAperture,
        radiusMm: Number(r.toFixed(5)),
      });
    }
  }

  const classification = classifyLayer(filePath, fileFunction);
  const primitiveCount = drawCount + flashCount + regionCount;
  const outline = classification.role === 'board_outline' ? analyzeOutlineClosure(outlineSegments) : null;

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
