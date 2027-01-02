// Zero-dependency Excellon NC Drill parser (metric/inch, LZ/TZ, explicit decimals, G85 slots).
import path from 'node:path';

export function classifyDrillFile(filePath) {
  const lower = path.posix.basename(filePath).toLowerCase();
  if (/npth|non.?plated/.test(lower)) return 'npth';
  if (/via/.test(lower)) return 'via';
  if (/pth|plated/.test(lower)) return 'pth';
  return 'mixed';
}

function parseLayerToken(raw) {
  const tok = String(raw ?? '').trim().toLowerCase();
  if (!tok) return null;
  if (/^(?:f[._]?cu|top(?:layer)?|gtl)$/.test(tok)) return { kind: 'top' };
  if (/^(?:b[._]?cu|bot(?:tom)?(?:layer)?|gbl)$/.test(tok)) return { kind: 'bottom' };
  const innerM = tok.match(/^(?:in(\d+)[._]?cu|inner(?:layer)?(\d+))$/);
  if (innerM) {
    const n = Number(innerM[1] ?? innerM[2]);
    if (Number.isInteger(n) && n >= 1) return { kind: 'inner', index: n };
  }
  const absM = tok.match(/^l(\d+)$/);
  if (absM) {
    const n = Number(absM[1]);
    if (Number.isInteger(n) && n >= 1) return { kind: 'layer', index: n };
  }
  return null;
}

/**
 * Parse drill layer-pair metadata from authoritative header comments (Gerber/Excellon X2
 * `; #@! TF.FileFunction,...`, JLCEDA `;Layer:`, `;LAYER_PAIR=`) or explicit anchored filenames
 * (KiCad `getDrillFileName` `-F_Cu-In1_Cu.drl`, JLCEDA/Altium `Drill_PTH_L1_L2.drl`).
 * Never guesses when a partial-drill hint or unmarked file cannot be decoded unambiguously.
 */
export function parseDrillSpan(text, filePath = '') {
  const head = String(text ?? '').replace(/\r/g, '').split('\n').slice(0, 80);
  let x2Plated = null;
  let headerPartialHint = false;

  for (const rawLine of head) {
    const line = rawLine.trim();
    if (!line) continue;

    // 1. Gerber X2 / KiCad Excellon X2 TF.FileFunction
    //    e.g. `; #@! TF.FileFunction,Plated,1,2,Blind` or `%TF.FileFunction,Plated,2,3,Buried,Drill*%`
    const x2 = line.match(
      /(?:TF\.FileFunction)\s*,\s*(Plated|NonPlated)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*(PTH|NPTH|Blind|Buried)\b/i,
    );
    if (x2) {
      x2Plated = x2[1].toLowerCase() === 'plated';
      const fromN = Number(x2[2]);
      const toN = Number(x2[3]);
      const fn = x2[4].toLowerCase();
      const declaredSpanKind = fn === 'blind' ? 'blind' : fn === 'buried' ? 'buried' : 'through';
      // KiCad exports controlled-depth backdrills as `NonPlated,<from>,<to>,Blind` (gendrill_writer_base.cpp).
      if (!x2Plated && declaredSpanKind !== 'through') {
        return {
          spanStatus: 'unknown_partial',
          spanSource: 'x2_header',
          declaredSpanKind: null,
          rawSpan: null,
          x2Plated,
        };
      }
      return {
        spanStatus: declaredSpanKind === 'through' ? 'through' : 'partial',
        spanSource: 'x2_header',
        declaredSpanKind,
        rawSpan: { from: { kind: 'layer', index: fromN }, to: { kind: 'layer', index: toN } },
        x2Plated,
      };
    }

    if (!line.startsWith(';')) continue;

    // 2. Explicit JLCEDA through-hole header comment (`;Layer: PTH_Through`, `;Layer: PTH_Through_Via`, `;Layer: NPTH_Through`)
    if (/^;\s*Layer\s*:\s*(?:PTH|NPTH)_Through(?:_Via)?\b/i.test(line)) {
      return {
        spanStatus: 'through',
        spanSource: 'header_comment',
        declaredSpanKind: 'through',
        rawSpan: null,
        x2Plated,
      };
    }

    // 3. Explicit `;LAYER_PAIR=a,b` or `;Layer: ... <L1>_to_<L2>`
    const lp = line.match(/^;\s*LAYER_PAIR\s*=\s*([A-Za-z0-9_.]+)\s*[,:-]\s*([A-Za-z0-9_.]+)/i);
    if (lp) {
      const from = parseLayerToken(lp[1]) ?? (/^\d+$/.test(lp[1]) ? { kind: 'layer', index: Number(lp[1]) } : null);
      const to = parseLayerToken(lp[2]) ?? (/^\d+$/.test(lp[2]) ? { kind: 'layer', index: Number(lp[2]) } : null);
      if (from && to) {
        return {
          spanStatus: 'partial',
          spanSource: 'header_comment',
          declaredSpanKind: null,
          rawSpan: { from, to },
          x2Plated,
        };
      }
      headerPartialHint = true;
    }

    const layerSpan = line.match(
      /^;\s*Layer\s*:\s*(?:(?:PTH|Via|Blind|Buried)[_-]+)*([A-Za-z0-9_.]+?)(?:[_-]+to[_-]+|[_-])([A-Za-z0-9_.]+)\s*$/i,
    );
    if (layerSpan) {
      const from = parseLayerToken(layerSpan[1]);
      const to = parseLayerToken(layerSpan[2]);
      if (from && to) {
        const declaredSpanKind = /blind/i.test(line) ? 'blind' : /buried/i.test(line) ? 'buried' : null;
        return {
          spanStatus: 'partial',
          spanSource: 'header_comment',
          declaredSpanKind,
          rawSpan: { from, to },
          x2Plated,
        };
      }
    }

    if (/\b(?:blind|buried|backdrill)\b/i.test(line)) {
      headerPartialHint = true;
    }
  }

  // 4. Explicit anchored filename layer pair (KiCad / JLCEDA / Altium)
  const base = path.posix.basename(filePath);
  const stem = base.replace(/\.[^.]+$/, '');
  const kicadPair = stem.match(
    /(?:^|[-_])(F[._]Cu|B[._]Cu|In\d+[._]Cu)[-_](F[._]Cu|B[._]Cu|In\d+[._]Cu)(?:[-_](?:Via|Blind|Buried|PTH))?$/i,
  );
  if (kicadPair) {
    const from = parseLayerToken(kicadPair[1]);
    const to = parseLayerToken(kicadPair[2]);
    if (from && to) {
      const declaredSpanKind = /blind/i.test(stem) ? 'blind' : /buried/i.test(stem) ? 'buried' : null;
      return {
        spanStatus: 'partial',
        spanSource: 'filename',
        declaredSpanKind,
        rawSpan: { from, to },
        x2Plated,
      };
    }
  }

  const namedPair = stem.match(
    /(?:^|[-_])(Top(?:Layer)?|Bottom(?:Layer)?|Bot|Inner(?:Layer)?\d+|L\d+)(?:[-_]+to[-_]+|[-_])(Top(?:Layer)?|Bottom(?:Layer)?|Bot|Inner(?:Layer)?\d+|L\d+)(?:[-_](?:Via|Blind|Buried|PTH))?$/i,
  );
  if (namedPair) {
    const from = parseLayerToken(namedPair[1]);
    const to = parseLayerToken(namedPair[2]);
    if (from && to) {
      const declaredSpanKind = /blind/i.test(stem) ? 'blind' : /buried/i.test(stem) ? 'buried' : null;
      return {
        spanStatus: 'partial',
        spanSource: 'filename',
        declaredSpanKind,
        rawSpan: { from, to },
        x2Plated,
      };
    }
  }

  if (headerPartialHint || /(?:^|[^a-z])(?:blind|buried|backdrill)(?:[^a-z]|$)/i.test(stem)) {
    return {
      spanStatus: 'unknown_partial',
      spanSource: headerPartialHint ? 'header_hint' : 'filename_hint',
      declaredSpanKind: null,
      rawSpan: null,
      x2Plated,
    };
  }

  if (/(?:^|[^a-z])(?:through|pth|npth)(?:[^a-z]|$)/i.test(stem)) {
    return {
      spanStatus: 'through',
      spanSource: 'filename',
      declaredSpanKind: 'through',
      rawSpan: null,
      x2Plated,
    };
  }

  return {
    spanStatus: 'unmarked',
    spanSource: 'none',
    declaredSpanKind: null,
    rawSpan: null,
    x2Plated,
  };
}

function parseExcellonCoord(raw, intDigits, decDigits, zeroMode) {
  if (raw.includes('.')) return Number(raw);
  let sign = 1;
  let digits = raw;
  if (digits.startsWith('-')) {
    sign = -1;
    digits = digits.slice(1);
  } else if (digits.startsWith('+')) {
    digits = digits.slice(1);
  }
  const total = intDigits + decDigits;
  if (zeroMode === 'LZ') {
    // Leading zeros kept, trailing zeros omitted
    digits = digits.padEnd(total, '0');
  } else {
    // Trailing zeros kept, leading zeros omitted (TZ default in JLCEDA / KiCad)
    digits = digits.padStart(total, '0');
  }
  return sign * (Number(digits) / Math.pow(10, decDigits));
}

export function parseExcellon(text, filePath = '') {
  let unit = 'mm';
  let unitScale = 1;
  let zeroMode = 'TZ';
  let intDigits = 3;
  let decDigits = 3;
  let hasExplicitFormat = false;
  let absolute = true;
  let currentTool = null;
  let curX = 0;
  let curY = 0;
  let hasEof = false;

  const tools = new Map();
  const holes = [];
  const slots = [];

  const lines = text.replace(/\r/g, '').split('\n');
  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.startsWith(';')) {
      // Parse KiCad / JLCEDA Excellon comment format hints like `;FILE_FORMAT=3:4` or `;FORMAT={3:4/...}`
      const cfmt = line.match(/FILE_FORMAT\s*=\s*(\d+):(\d+)|FORMAT\s*=\s*\{\s*(\d+):(\d+)/i);
      if (cfmt) {
        intDigits = Number(cfmt[1] ?? cfmt[3]);
        decDigits = Number(cfmt[2] ?? cfmt[4]);
        hasExplicitFormat = true;
      }
      continue;
    }

    if (line === 'M30' || line === 'M00' || line === 'M02') {
      hasEof = true;
      continue;
    }
    if (line === 'M48' || line === '%' || line === 'M95' || line === 'G05' || line.startsWith('FMAT')) {
      continue;
    }
    if (line === 'G90' || line === 'ICI,OFF') {
      absolute = true;
      continue;
    }
    if (line === 'G91' || line === 'ICI,ON') {
      absolute = false;
      continue;
    }
    if (line.startsWith('METRIC') || line === 'M71') {
      unit = 'mm';
      unitScale = 1;
      if (line.includes('LZ')) zeroMode = 'LZ';
      if (line.includes('TZ')) zeroMode = 'TZ';
      const fmt = line.match(/(0+)\.(0+)/);
      if (fmt) {
        intDigits = fmt[1].length;
        decDigits = fmt[2].length;
        hasExplicitFormat = true;
      } else if (!hasExplicitFormat) {
        intDigits = 3;
        decDigits = 3;
      }
      continue;
    }
    if (line.startsWith('INCH') || line === 'M72') {
      unit = 'in';
      unitScale = 25.4;
      if (line.includes('LZ')) zeroMode = 'LZ';
      if (line.includes('TZ')) zeroMode = 'TZ';
      const fmt = line.match(/(0+)\.(0+)/);
      if (fmt) {
        intDigits = fmt[1].length;
        decDigits = fmt[2].length;
        hasExplicitFormat = true;
      } else if (!hasExplicitFormat) {
        intDigits = 2;
        decDigits = 4;
      }
      continue;
    }

    // Tool definition: T01C0.300 or T1F00S00C0.300
    const toolDef = line.match(/^T0*(\d+)(?:[FS][0-9.+-]+)*C([0-9.]+)(?:[FS][0-9.+-]+)*$/i);
    if (toolDef) {
      const id = Number(toolDef[1]);
      const diamMm = Number(toolDef[2]) * unitScale;
      tools.set(id, { id, diameterMm: Number(diamMm.toFixed(4)) });
      continue;
    }

    // Tool selection: T01 or T0 (park)
    const toolSel = line.match(/^T0*(\d+)$/i);
    if (toolSel) {
      const id = Number(toolSel[1]);
      currentTool = id === 0 ? null : id;
      continue;
    }

    // G85 routed slot: X1Y1G85X2Y2
    if (line.includes('G85')) {
      const [startPart, endPart] = line.split('G85');
      const s = startPart.match(/^(?:X([+-]?[0-9.]+))?(?:Y([+-]?[0-9.]+))?$/i);
      const e = endPart.match(/^(?:X([+-]?[0-9.]+))?(?:Y([+-]?[0-9.]+))?$/i);
      if (s && e) {
        const sx = s[1] !== undefined ? parseExcellonCoord(s[1], intDigits, decDigits, zeroMode) * unitScale : null;
        const sy = s[2] !== undefined ? parseExcellonCoord(s[2], intDigits, decDigits, zeroMode) * unitScale : null;
        const x1 = sx !== null ? (absolute ? sx : curX + sx) : curX;
        const y1 = sy !== null ? (absolute ? sy : curY + sy) : curY;
        const ex = e[1] !== undefined ? parseExcellonCoord(e[1], intDigits, decDigits, zeroMode) * unitScale : null;
        const ey = e[2] !== undefined ? parseExcellonCoord(e[2], intDigits, decDigits, zeroMode) * unitScale : null;
        const x2 = ex !== null ? (absolute ? ex : x1 + ex) : x1;
        const y2 = ey !== null ? (absolute ? ey : y1 + ey) : y1;
        curX = x2;
        curY = y2;
        const tool = currentTool != null ? tools.get(currentTool) : null;
        slots.push({
          x1Mm: Number(x1.toFixed(5)),
          y1Mm: Number(y1.toFixed(5)),
          x2Mm: Number(x2.toFixed(5)),
          y2Mm: Number(y2.toFixed(5)),
          xMm: Number(((x1 + x2) / 2).toFixed(5)),
          yMm: Number(((y1 + y2) / 2).toFixed(5)),
          lengthMm: Number(Math.hypot(x2 - x1, y2 - y1).toFixed(4)),
          diameterMm: tool ? tool.diameterMm : null,
          tool: currentTool,
        });
      }
      continue;
    }

    // Standard drill hit: X...Y... (modal X or Y allowed)
    const hit = line.match(/^(?:X([+-]?[0-9.]+))?(?:Y([+-]?[0-9.]+))?$/i);
    if (hit && (hit[1] !== undefined || hit[2] !== undefined)) {
      if (hit[1] !== undefined) {
        const v = parseExcellonCoord(hit[1], intDigits, decDigits, zeroMode) * unitScale;
        curX = absolute ? v : curX + v;
      }
      if (hit[2] !== undefined) {
        const v = parseExcellonCoord(hit[2], intDigits, decDigits, zeroMode) * unitScale;
        curY = absolute ? v : curY + v;
      }
      const tool = currentTool != null ? tools.get(currentTool) : null;
      holes.push({
        xMm: Number(curX.toFixed(5)),
        yMm: Number(curY.toFixed(5)),
        diameterMm: tool ? tool.diameterMm : null,
        tool: currentTool,
      });
    }
  }

  const span = parseDrillSpan(text, filePath);
  let drillRole = classifyDrillFile(filePath);
  const hasInnerEndpoint =
    span.rawSpan && (span.rawSpan.from.kind === 'inner' || span.rawSpan.to.kind === 'inner');
  if (drillRole === 'mixed' && span.x2Plated === false) drillRole = 'npth';
  else if (
    drillRole === 'mixed' &&
    span.spanStatus === 'partial' &&
    span.x2Plated !== false &&
    (span.declaredSpanKind === 'blind' || span.declaredSpanKind === 'buried' || hasInnerEndpoint)
  ) {
    drillRole = 'via';
  }

  return {
    file: filePath,
    drillRole,
    spanStatus: span.spanStatus,
    spanSource: span.spanSource,
    declaredSpanKind: span.declaredSpanKind,
    rawSpan: span.rawSpan,
    unit,
    zeroMode,
    hasEof,
    tools: [...tools.values()].sort((a, b) => a.id - b.id),
    holes,
    slots,
    totalCount: holes.length + slots.length,
  };
}
