// Zero-dependency BOM/CPL CSV (UTF-16LE/BE, UTF-8, GB18030; tab/comma) and PADS netlist parser.

/** Decode raw bytes with automatic encoding detection: UTF-16LE, UTF-16BE, UTF-8, GB18030. */
export function decodeTableBytes(buf) {
  if (!Buffer.isBuffer(buf) || buf.length === 0) {
    return { text: '', encoding: 'utf-8' };
  }
  if (buf.length >= 2 && buf[0] === 0xff && buf[1] === 0xfe) {
    return { text: new TextDecoder('utf-16le').decode(buf.subarray(2)), encoding: 'utf-16le' };
  }
  if (buf.length >= 2 && buf[0] === 0xfe && buf[1] === 0xff) {
    return { text: new TextDecoder('utf-16be').decode(buf.subarray(2)), encoding: 'utf-16be' };
  }
  if (buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf) {
    return { text: new TextDecoder('utf-8').decode(buf.subarray(3)), encoding: 'utf-8-bom' };
  }
  // Heuristic UTF-16LE without BOM: alternating zero high-bytes in ASCII prefix
  if (buf.length >= 8 && buf.length % 2 === 0) {
    let oddZeros = 0;
    const sample = Math.min(buf.length, 64);
    for (let i = 1; i < sample; i += 2) {
      if (buf[i] === 0) oddZeros++;
    }
    if (oddZeros >= sample / 4) {
      return { text: new TextDecoder('utf-16le').decode(buf), encoding: 'utf-16le' };
    }
  }
  try {
    return { text: new TextDecoder('utf-8', { fatal: true }).decode(buf), encoding: 'utf-8' };
  } catch {
    return { text: new TextDecoder('gb18030').decode(buf), encoding: 'gb18030' };
  }
}

function detectDelimiter(headerLine) {
  let tabs = 0, commas = 0, semis = 0;
  let inQuotes = false;
  for (let i = 0; i < headerLine.length; i++) {
    const c = headerLine[i];
    if (c === '"') inQuotes = !inQuotes;
    else if (!inQuotes) {
      if (c === '\t') tabs++;
      else if (c === ',') commas++;
      else if (c === ';') semis++;
    }
  }
  if (tabs >= commas && tabs >= semis && tabs > 0) return '\t';
  if (commas >= semis && commas > 0) return ',';
  if (semis > 0) return ';';
  return ',';
}

/** RFC 4180 CSV/TSV parser supporting quoted fields, embedded newlines, and escaped double quotes. */
export function parseDelimitedText(text) {
  const clean = text.replace(/\r\n/g, '\n').replace(/\r/g, '\n');
  let headerLine = '';
  for (const candidate of clean.split('\n')) {
    if (candidate.trim().length > 0) {
      headerLine = candidate;
      break;
    }
  }
  const delimiter = detectDelimiter(headerLine);

  const rows = [];
  let row = [];
  let field = '';
  let inQuotes = false;

  for (let i = 0; i < clean.length; i++) {
    const c = clean[i];
    if (inQuotes) {
      if (c === '"') {
        if (clean[i + 1] === '"') {
          field += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        field += c;
      }
    } else if (c === '"' && field.trim().length === 0) {
      field = '';
      inQuotes = true;
    } else if (c === delimiter) {
      row.push(field.trim());
      field = '';
    } else if (c === '\n') {
      row.push(field.trim());
      if (row.some(cell => cell.length > 0)) rows.push(row);
      row = [];
      field = '';
    } else {
      field += c;
    }
  }
  if (field.length > 0 || row.length > 0) {
    row.push(field.trim());
    if (row.some(cell => cell.length > 0)) rows.push(row);
  }

  if (rows.length === 0) return { delimiter, headers: [], records: [] };
  const headers = rows[0].map(h => h.replace(/^\ufeff/, '').trim());
  const records = rows.slice(1).map((cols, idx) => {
    const obj = { _rowNumber: idx + 2 };
    for (let j = 0; j < headers.length; j++) {
      obj[headers[j]] = cols[j] ?? '';
    }
    return obj;
  });
  return { delimiter, headers, records };
}

function findColumn(headers, candidates) {
  const norm = s => s.toLowerCase().replace(/[^a-z0-9\u4e00-\u9fa5]/g, '');
  const map = new Map(headers.map(h => [norm(h), h]));
  for (const cand of candidates) {
    const hit = map.get(norm(cand));
    if (hit) return hit;
  }
  return null;
}

export function parseLengthMm(raw, defaultUnit = 'mm') {
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    if (defaultUnit === 'mil') return raw * 0.0254;
    if (defaultUnit === 'in' || defaultUnit === 'inch') return raw * 25.4;
    return raw;
  }
  const s = String(raw ?? '').trim();
  if (!s) return null;
  const m = s.match(/^([+-]?\d+(?:\.\d+)?)\s*(mm|mil|in|inch)?$/i);
  if (!m) return null;
  const val = Number(m[1]);
  const unit = (m[2] || defaultUnit || 'mm').toLowerCase();
  if (unit === 'mil') return val * 0.0254;
  if (unit === 'in' || unit === 'inch') return val * 25.4;
  return val;
}

function unitFromHeader(headerName) {
  const s = String(headerName ?? '').toLowerCase();
  if (/\(mil\)|\bmil\b/.test(s)) return 'mil';
  if (/\(in\)|\(inch\)|\binch\b/.test(s)) return 'in';
  return 'mm';
}

export function normalizeSide(raw) {
  const s = String(raw ?? '').trim().toLowerCase().replace(/\s+/g, '');
  if (s === 't' || s === 'top' || s === 'toplayer' || s === 'f' || s === 'front' || s === 'f.cu' || s === '1' || s === '顶层' || s === '正面') {
    return 'T';
  }
  if (s === 'b' || s === 'bottom' || s === 'bottomlayer' || s === 'back' || s === 'b.cu' || s === '2' || s === '底层' || s === '背面') {
    return 'B';
  }
  return null;
}

export function parseBomBuffer(buf) {
  const { text, encoding } = decodeTableBytes(buf);
  const { delimiter, headers, records } = parseDelimitedText(text);
  const colDes = findColumn(headers, ['Designator', 'RefDes', 'Reference', '位号']);
  const colQty = findColumn(headers, ['Quantity', 'Qty', '数量']);
  const colPart = findColumn(headers, ['Supplier Part', 'LCSC Part #', 'LCSC Part', 'LCSC', '立创编号', '供应商编号']);
  const colFootprint = findColumn(headers, ['Footprint', 'Package', '封装']);
  const colValue = findColumn(headers, ['Comment', 'Value', 'Name', 'Device', '值', '名称']);

  if (!colDes) {
    throw new Error(`BOM missing required Designator column (found headers: ${headers.join(', ')})`);
  }

  const rows = [];
  for (const rec of records) {
    const rawDes = rec[colDes] || '';
    const designators = rawDes.split(/[,;，\s]+/).map(s => s.trim()).filter(Boolean);
    const qtyRaw = colQty ? rec[colQty] : '';
    const quantity = qtyRaw === '' ? null : Number(qtyRaw);
    rows.push({
      rowNumber: rec._rowNumber,
      designators,
      quantity: Number.isFinite(quantity) ? quantity : null,
      supplierPart: colPart ? (rec[colPart] || '').trim() : '',
      footprint: colFootprint ? (rec[colFootprint] || '').trim() : '',
      value: colValue ? (rec[colValue] || '').trim() : '',
    });
  }

  return {
    encoding,
    delimiter: delimiter === '\t' ? 'tab' : delimiter,
    headers,
    columns: { designator: colDes, quantity: colQty, supplierPart: colPart, footprint: colFootprint, value: colValue },
    rows,
  };
}

export function parseCplBuffer(buf) {
  const { text, encoding } = decodeTableBytes(buf);
  const { delimiter, headers, records } = parseDelimitedText(text);
  const colDes = findColumn(headers, ['Designator', 'RefDes', 'Ref', '位号']);
  const colX = findColumn(headers, ['Ref X', 'Ref X(mm)', 'Ref X(mil)', 'Mid X', 'Mid X(mm)', 'Mid X(mil)', 'Center-X(mm)', 'Center-X(mil)', 'Center-X', 'PosX', 'X']);
  const colY = findColumn(headers, ['Ref Y', 'Ref Y(mm)', 'Ref Y(mil)', 'Mid Y', 'Mid Y(mm)', 'Mid Y(mil)', 'Center-Y(mm)', 'Center-Y(mil)', 'Center-Y', 'PosY', 'Y']);
  const colLayer = findColumn(headers, ['Layer', 'Side', '层', '正反面']);
  const colRot = findColumn(headers, ['Rotation', 'Rot', 'Angle', '角度', '旋转']);
  const colFootprint = findColumn(headers, ['Footprint', 'Package', '封装']);
  const colPins = findColumn(headers, ['Pins']);

  if (!colDes || !colX || !colY || !colLayer || !colRot) {
    throw new Error(
      `CPL missing required columns (need Designator/X/Y/Layer/Rotation; found: ${headers.join(', ')})`,
    );
  }

  const xUnit = unitFromHeader(colX);
  const yUnit = unitFromHeader(colY);

  const rows = [];
  for (const rec of records) {
    const designator = (rec[colDes] || '').trim();
    if (!designator) continue;
    const xMm = parseLengthMm(rec[colX], xUnit);
    const yMm = parseLengthMm(rec[colY], yUnit);
    const side = normalizeSide(rec[colLayer]);
    const rotStr = String(rec[colRot] ?? '').replace(/deg|°/gi, '').trim();
    const rotationDeg = rotStr === '' ? null : Number(rotStr);
    rows.push({
      rowNumber: rec._rowNumber,
      designator,
      xMm,
      yMm,
      side,
      rawLayer: rec[colLayer],
      rotationDeg: Number.isFinite(rotationDeg) ? rotationDeg : null,
      withoutPads: String(rec[colPins] ?? '').trim() === '0',
      footprint: colFootprint ? (rec[colFootprint] || '').trim() : '',
    });
  }

  return {
    encoding,
    delimiter: delimiter === '\t' ? 'tab' : delimiter,
    headers,
    columns: { designator: colDes, x: colX, y: colY, layer: colLayer, rotation: colRot, footprint: colFootprint },
    rows,
  };
}

/** Parse a PADS ASCII netlist (*PART* and *NET* / *SIGNAL*) into parts and net->endpoints maps. */
export function parsePadsNetlist(text) {
  const parts = new Map();
  const nets = new Map();
  let section = null;
  let currentNet = null;

  for (const rawLine of text.replace(/\r/g, '').split('\n')) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.startsWith('*END*')) break;
    if (line.startsWith('*PART*')) {
      section = 'part';
      continue;
    }
    if (line.startsWith('*NET*')) {
      section = 'net';
      currentNet = null;
      continue;
    }
    if (line.startsWith('*SIGNAL*')) {
      section = 'net';
      currentNet = line.slice('*SIGNAL*'.length).trim();
      if (currentNet && !nets.has(currentNet)) nets.set(currentNet, []);
      continue;
    }
    if (line.startsWith('*')) {
      section = null;
      continue;
    }
    if (section === 'part') {
      const tokens = line.split(/\s+/);
      if (tokens.length >= 2) parts.set(tokens[0], tokens.slice(1).join(' '));
    } else if (section === 'net' && currentNet) {
      for (const token of line.split(/\s+/)) {
        if (token.includes('.')) nets.get(currentNet).push(token);
      }
    }
  }
  return { parts, nets };
}
