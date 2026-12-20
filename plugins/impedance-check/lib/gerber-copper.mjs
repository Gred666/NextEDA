// Self-contained ZIP + Gerber copper primitive reader for all-layer antenna keepout checks (SI-003).
// Enforces ZIP security (no path traversal, no symlinks, 64 MiB cap) with zero external dependencies.
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const MAX_BYTES = 64 * 1024 * 1024;
const SIG_EOCD = 0x06054b50;
const SIG_CD = 0x02014b50;
const SIG_LFH = 0x04034b50;

function sanitizeZipPath(raw) {
  if (!raw || raw.includes('\0')) throw new Error(`invalid ZIP member name: ${JSON.stringify(raw)}`);
  const norm = raw.replace(/\\/g, '/');
  if (norm.startsWith('/') || /^[A-Za-z]:/.test(norm)) throw new Error(`absolute ZIP path rejected: ${raw}`);
  const parts = norm.split('/');
  if (parts.includes('..')) throw new Error(`ZIP path traversal rejected: ${raw}`);
  return parts.filter(p => p && p !== '.').join('/');
}

const NON_COPPER_EXTS = new Set([
  '.gts', '.gbs', '.gto', '.gbo', '.gtp', '.gbp', '.gko', '.gm1', '.gm2', '.gm3',
  '.drl', '.xln', '.txt', '.json', '.csv', '.md', '.pdf', '.png', '.svg', '.xml',
]);

function readZip(filePath) {
  const st = fs.statSync(filePath);
  if (!st.isFile() || st.size > MAX_BYTES) throw new Error(`invalid or oversized ZIP: ${filePath}`);
  const buf = fs.readFileSync(filePath);
  if (buf.length < 22) throw new Error('ZIP buffer too small');
  let eocd = -1;
  for (let i = buf.length - 22; i >= Math.max(0, buf.length - 22 - 65535); i--) {
    if (buf.readUInt32LE(i) === SIG_EOCD && i + 22 + buf.readUInt16LE(i + 20) === buf.length) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) throw new Error('ZIP EOCD not found');
  const count = buf.readUInt16LE(eocd + 10);
  const cdSize = buf.readUInt32LE(eocd + 12);
  const cdOff = buf.readUInt32LE(eocd + 16);
  if (cdOff + cdSize > eocd) throw new Error('ZIP Central Directory out of bounds');

  const files = new Map();
  let cur = cdOff;
  let total = 0;
  for (let k = 0; k < count; k++) {
    if (cur + 46 > cdOff + cdSize || buf.readUInt32LE(cur) !== SIG_CD) throw new Error('corrupt ZIP CD');
    const flags = buf.readUInt16LE(cur + 8);
    const method = buf.readUInt16LE(cur + 10);
    const expectedCrc = buf.readUInt32LE(cur + 16);
    const compSize = buf.readUInt32LE(cur + 20);
    const uncompSize = buf.readUInt32LE(cur + 24);
    const nameLen = buf.readUInt16LE(cur + 28);
    const extraLen = buf.readUInt16LE(cur + 30);
    const commentLen = buf.readUInt16LE(cur + 32);
    const extAttr = buf.readUInt32LE(cur + 38);
    const lfhOff = buf.readUInt32LE(cur + 42);
    const rawName = buf.subarray(cur + 46, cur + 46 + nameLen).toString('utf8');
    cur += 46 + nameLen + extraLen + commentLen;
    if ((flags & 1) !== 0) throw new Error(`encrypted ZIP entry rejected: ${rawName}`);
    if (((extAttr >>> 16) & 0o170000) === 0o120000) throw new Error(`symlink ZIP entry rejected: ${rawName}`);
    if (rawName.endsWith('/') || rawName.endsWith('\\')) continue;
    const safe = sanitizeZipPath(rawName);
    if (!safe) continue;
    if (files.has(safe)) throw new Error(`duplicate ZIP entry rejected: ${safe}`);
    if (uncompSize > MAX_BYTES || total + uncompSize > MAX_BYTES) throw new Error('ZIP uncompressed cap exceeded');
    if (lfhOff + 30 > buf.length || buf.readUInt32LE(lfhOff) !== SIG_LFH) throw new Error(`bad LFH for ${safe}`);
    const dataStart = lfhOff + 30 + buf.readUInt16LE(lfhOff + 26) + buf.readUInt16LE(lfhOff + 28);
    if (dataStart > buf.length || dataStart + compSize > buf.length) throw new Error(`truncated ZIP entry data for ${safe}`);
    const comp = buf.subarray(dataStart, dataStart + compSize);
    let data;
    if (method === 0) {
      if (compSize !== uncompSize) throw new Error(`ZIP uncompressed size mismatch for ${safe}`);
      data = Buffer.from(comp);
    } else if (method === 8) {
      data = zlib.inflateRawSync(comp, { maxOutputLength: MAX_BYTES - total });
      if (data.length !== uncompSize) throw new Error(`ZIP uncompressed size mismatch for ${safe}`);
    } else {
      throw new Error(`unsupported ZIP compression method ${method}`);
    }
    if (zlib.crc32(data) !== expectedCrc) {
      throw new Error(`ZIP CRC-32 mismatch for ${safe}`);
    }
    total += data.length;
    if (total > MAX_BYTES) throw new Error('ZIP uncompressed cap exceeded');
    files.set(safe, data);
  }
  return files;
}

function copperLayerLabel(filePath, fileFunction, layerCount = 4) {
  const base = path.posix.basename(filePath).toLowerCase();
  const ext = path.posix.extname(base);
  const botLabel = `L${layerCount}`;
  if (fileFunction) {
    if (!/^copper,/i.test(fileFunction)) return null;
    const m = fileFunction.match(/,l(\d+)/i);
    if (m) return `L${m[1]}`;
    if (/,top/i.test(fileFunction)) return 'L1';
    if (/,bot/i.test(fileFunction)) return botLabel;
    return 'Inner';
  }
  if (NON_COPPER_EXTS.has(ext)) return null;
  if (ext === '.gtl' || /toplayer|f_cu|f\.cu/.test(base)) return 'L1';
  if (ext === '.gbl' || /bottomlayer|b_cu|b\.cu/.test(base)) return botLabel;
  const mExt = ext.match(/^\.gp?(\d+)$/);
  if (mExt) return `L${Number(mExt[1]) + 1}`;
  const mIn = base.match(/innerlayer(\d+)|in(\d+)_cu|in(\d+)\.cu/);
  if (mIn) return `L${Number(mIn[1] || mIn[2] || mIn[3]) + 1}`;
  return null;
}

function parseCoord(raw, intD, decD, zeroMode) {
  let sign = 1;
  let d = raw;
  if (d.startsWith('-')) { sign = -1; d = d.slice(1); }
  else if (d.startsWith('+')) { d = d.slice(1); }
  const tot = intD + decD;
  d = zeroMode === 'T' ? d.padEnd(tot, '0') : d.padStart(tot, '0');
  return sign * (Number(d) / Math.pow(10, decD));
}

function discretizeArc(x1, y1, x2, y2, iOff, jOff, cw, multiQuad) {
  let cx = x1 + iOff;
  let cy = y1 + jOff;
  if (!multiQuad) {
    // Single-quadrant G74: pick sign combination of (|iOff|, |jOff|) whose arc is <= 90 deg and matches radii
    const ax = Math.abs(iOff);
    const ay = Math.abs(jOff);
    let bestErr = Infinity;
    for (const sx of [-1, 1]) {
      for (const sy of [-1, 1]) {
        const tx = x1 + sx * ax;
        const ty = y1 + sy * ay;
        const r1 = Math.hypot(x1 - tx, y1 - ty);
        const r2 = Math.hypot(x2 - tx, y2 - ty);
        if (r1 < 1e-9) continue;
        const a1 = Math.atan2(y1 - ty, x1 - tx);
        const a2 = Math.atan2(y2 - ty, x2 - tx);
        let d = cw ? a1 - a2 : a2 - a1;
        while (d < 0) d += 2 * Math.PI;
        if (d > Math.PI / 2 + 1e-3) continue;
        const err = Math.abs(r1 - r2);
        if (err < bestErr) {
          bestErr = err;
          cx = tx;
          cy = ty;
        }
      }
    }
  }
  const r = Math.hypot(x1 - cx, y1 - cy);
  if (r < 1e-9) return [{ xMm: x2, yMm: y2 }];
  const a1 = Math.atan2(y1 - cy, x1 - cx);
  const a2 = Math.atan2(y2 - cy, x2 - cx);
  const sameEnd = Math.hypot(x2 - x1, y2 - y1) < 1e-6;
  let sweep;
  if (sameEnd) {
    sweep = multiQuad ? (cw ? -2 * Math.PI : 2 * Math.PI) : 0;
  } else if (cw) {
    sweep = a2 - a1;
    while (sweep >= 0) sweep -= 2 * Math.PI;
  } else {
    sweep = a2 - a1;
    while (sweep <= 0) sweep += 2 * Math.PI;
  }
  const steps = Math.max(8, Math.ceil(Math.abs(sweep) / (Math.PI / 16)));
  const pts = [];
  for (let s = 1; s < steps; s++) {
    const ang = a1 + (sweep * s) / steps;
    pts.push({ xMm: cx + r * Math.cos(ang), yMm: cy + r * Math.sin(ang) });
  }
  pts.push({ xMm: x2, yMm: y2 });
  return pts;
}

function parseCopperLayerPrimitives(text, filePath, layerCount = 4) {
  let zeroMode = 'L', coordMode = 'A', xInt = 3, xDec = 6, yInt = 3, yDec = 6;
  let scale = 1;
  let fileFunction = null;
  let polarity = 'D'; // 'D' = dark copper, 'C' = clear cutout
  let interpMode = 'G01';
  let multiQuad = true;
  let inRegion = false;
  let curX = 0, curY = 0;
  let curPoly = [];
  let curAp = null;
  const apertures = new Map();
  const segments = [];
  const flashes = [];
  const polygons = [];

  const src = text.replace(/\r/g, '');
  let i = 0;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '\n' || ch === ' ' || ch === '\t') { i++; continue; }
    if (ch === '%') {
      const end = src.indexOf('%', i + 1);
      if (end < 0) break;
      const parts = src.slice(i + 1, end).split('*').map(s => s.trim()).filter(Boolean);
      i = end + 1;
      for (const p of parts) {
        const fsM = p.match(/^FS([LT])([AI])X(\d)(\d)Y(\d)(\d)$/);
        if (fsM) { zeroMode = fsM[1]; coordMode = fsM[2]; xInt = +fsM[3]; xDec = +fsM[4]; yInt = +fsM[5]; yDec = +fsM[6]; }
        else if (p === 'MOMM') scale = 1;
        else if (p === 'MOIN') scale = 25.4;
        else if (p === 'LPD') polarity = 'D';
        else if (p === 'LPC') polarity = 'C';
        else if (p.startsWith('TF.FileFunction,')) fileFunction = p.slice('TF.FileFunction,'.length);
        else if (p.startsWith('ADD')) {
          const am = p.match(/^ADD(\d+)[A-Za-z_.$][A-Za-z0-9_.$]*(?:,([0-9.]+)(?:[Xx]([0-9.]+))?)?/);
          if (am) {
            const rx = am[2] ? Number(am[2]) * scale * 0.5 : 0;
            const ry = am[3] ? Number(am[3]) * scale * 0.5 : rx;
            apertures.set(Number(am[1]), { rx, ry, r: Math.max(rx, ry) });
          }
        }
      }
      continue;
    }
    const end = src.indexOf('*', i);
    if (end < 0) break;
    const cmd = src.slice(i, end).replace(/\n/g, '').trim();
    i = end + 1;
    if (!cmd || cmd.startsWith('G04')) continue;
    if (cmd === 'G36') { inRegion = true; curPoly = []; continue; }
    if (cmd === 'G37') {
      if (polarity === 'D' && curPoly.length >= 3) polygons.push(curPoly);
      inRegion = false;
      curPoly = [];
      continue;
    }
    if (cmd === 'G74') { multiQuad = false; continue; }
    if (cmd === 'G75') { multiQuad = true; continue; }

    let rest = cmd;
    const gPrefix = rest.match(/^G0?([123])(.*)$/);
    if (gPrefix) {
      interpMode = `G0${gPrefix[1]}`;
      rest = gPrefix[2];
      if (!rest) continue;
    } else {
      rest = rest.replace(/^G\d{1,2}/, '');
    }

    const apM = rest.match(/^D(\d+)$/);
    if (apM && Number(apM[1]) >= 10) { curAp = Number(apM[1]); continue; }
    const cm = rest.match(/^(?:X([+-]?\d+))?(?:Y([+-]?\d+))?(?:I([+-]?\d+))?(?:J([+-]?\d+))?(?:D0?([123]))?$/);
    if (!cm || (!cm[1] && !cm[2] && !cm[3] && !cm[4] && !cm[5])) continue;
    const prevX = curX, prevY = curY;
    if (cm[1] !== undefined) {
      const v = parseCoord(cm[1], xInt, xDec, zeroMode) * scale;
      curX = coordMode === 'A' ? v : curX + v;
    }
    if (cm[2] !== undefined) {
      const v = parseCoord(cm[2], yInt, yDec, zeroMode) * scale;
      curY = coordMode === 'A' ? v : curY + v;
    }
    const iOff = cm[3] !== undefined ? parseCoord(cm[3], xInt, xDec, zeroMode) * scale : null;
    const jOff = cm[4] !== undefined ? parseCoord(cm[4], yInt, yDec, zeroMode) * scale : null;
    const dCode = cm[5];
    const ap = apertures.get(curAp) ?? { rx: 0, ry: 0, r: 0 };

    if (dCode === '1') {
      const isArc = (interpMode === 'G02' || interpMode === 'G03') && (iOff !== null || jOff !== null);
      const pts = isArc
        ? discretizeArc(prevX, prevY, curX, curY, iOff ?? 0, jOff ?? 0, interpMode === 'G02', multiQuad)
        : [{ xMm: curX, yMm: curY }];
      if (polarity === 'D') {
        if (inRegion) {
          if (curPoly.length === 0) curPoly.push({ xMm: prevX, yMm: prevY });
          for (const pt of pts) curPoly.push(pt);
        } else {
          let lx = prevX, ly = prevY;
          for (const pt of pts) {
            segments.push({ x1Mm: lx, y1Mm: ly, x2Mm: pt.xMm, y2Mm: pt.yMm, radiusMm: ap.r });
            lx = pt.xMm;
            ly = pt.yMm;
          }
        }
      }
    } else if (dCode === '2') {
      if (inRegion) {
        if (polarity === 'D' && curPoly.length >= 3) polygons.push(curPoly);
        curPoly = [{ xMm: curX, yMm: curY }];
      }
    } else if (dCode === '3') {
      if (polarity === 'D') {
        flashes.push({ xMm: curX, yMm: curY, rxMm: ap.rx, ryMm: ap.ry, radiusMm: ap.r });
      }
    }
  }

  const layer = copperLayerLabel(filePath, fileFunction, layerCount);
  if (!layer) return null;
  return { file: filePath, layer, segments, flashes, polygons };
}

/** Extract copper primitives for all copper layers in a Gerber ZIP. */
export function extractCopperFromGerberZip(zipPath, layerCount = 4) {
  const entries = readZip(zipPath);
  const layers = [];
  for (const [rel, buf] of entries.entries()) {
    const parsed = parseCopperLayerPrimitives(buf.toString('utf8'), rel, layerCount);
    if (parsed) layers.push(parsed);
  }
  return layers;
}

/** Build a deterministic ZIP buffer (helper for tests). */
export function buildTestZip(entries) {
  const local = [];
  const cd = [];
  let off = 0;
  for (const [name, content] of entries) {
    const nb = Buffer.from(name, 'utf8');
    const db = Buffer.isBuffer(content) ? content : Buffer.from(content, 'utf8');
    const cb = zlib.deflateRawSync(db);
    const crc = zlib.crc32(db);
    const lfh = Buffer.alloc(30);
    lfh.writeUInt32LE(SIG_LFH, 0);
    lfh.writeUInt16LE(20, 4);
    lfh.writeUInt16LE(8, 8);
    lfh.writeUInt32LE(crc, 14);
    lfh.writeUInt32LE(cb.length, 18);
    lfh.writeUInt32LE(db.length, 22);
    lfh.writeUInt16LE(nb.length, 26);
    const c = Buffer.alloc(46);
    c.writeUInt32LE(SIG_CD, 0);
    c.writeUInt16LE(20, 4);
    c.writeUInt16LE(20, 6);
    c.writeUInt16LE(8, 10);
    c.writeUInt32LE(crc, 16);
    c.writeUInt32LE(cb.length, 20);
    c.writeUInt32LE(db.length, 24);
    c.writeUInt16LE(nb.length, 28);
    c.writeUInt32LE(off, 42);
    local.push(lfh, nb, cb);
    cd.push(c, nb);
    off += lfh.length + nb.length + cb.length;
  }
  const cdBuf = Buffer.concat(cd);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(SIG_EOCD, 0);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdBuf.length, 12);
  eocd.writeUInt32LE(off, 16);
  return Buffer.concat([...local, cdBuf, eocd]);
}
