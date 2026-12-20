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
    const method = buf.readUInt16LE(cur + 10);
    const compSize = buf.readUInt32LE(cur + 20);
    const uncompSize = buf.readUInt32LE(cur + 24);
    const nameLen = buf.readUInt16LE(cur + 28);
    const extraLen = buf.readUInt16LE(cur + 30);
    const commentLen = buf.readUInt16LE(cur + 32);
    const extAttr = buf.readUInt32LE(cur + 38);
    const lfhOff = buf.readUInt32LE(cur + 42);
    const rawName = buf.subarray(cur + 46, cur + 46 + nameLen).toString('utf8');
    cur += 46 + nameLen + extraLen + commentLen;
    if (((extAttr >>> 16) & 0o170000) === 0o120000) throw new Error(`symlink ZIP entry rejected: ${rawName}`);
    if (rawName.endsWith('/') || rawName.endsWith('\\')) continue;
    const safe = sanitizeZipPath(rawName);
    if (!safe) continue;
    if (uncompSize > MAX_BYTES || total + uncompSize > MAX_BYTES) throw new Error('ZIP uncompressed cap exceeded');
    if (lfhOff + 30 > buf.length || buf.readUInt32LE(lfhOff) !== SIG_LFH) throw new Error(`bad LFH for ${safe}`);
    const dataStart = lfhOff + 30 + buf.readUInt16LE(lfhOff + 26) + buf.readUInt16LE(lfhOff + 28);
    const comp = buf.subarray(dataStart, dataStart + compSize);
    const data = method === 0 ? Buffer.from(comp) : method === 8 ? zlib.inflateRawSync(comp, { maxOutputLength: MAX_BYTES - total }) : null;
    if (!data) throw new Error(`unsupported ZIP compression method ${method}`);
    total += data.length;
    files.set(safe, data);
  }
  return files;
}

function copperLayerLabel(filePath, fileFunction) {
  const base = path.posix.basename(filePath).toLowerCase();
  const ext = path.posix.extname(base);
  if (fileFunction && /^copper,/i.test(fileFunction)) {
    if (/,top/i.test(fileFunction)) return 'L1';
    if (/,bot/i.test(fileFunction)) return 'L4';
    const m = fileFunction.match(/,l(\d+)/i);
    return m ? `L${m[1]}` : 'Inner';
  }
  if (ext === '.gtl' || /toplayer|f_cu|f\.cu/.test(base)) return 'L1';
  if (ext === '.gbl' || /bottomlayer|b_cu|b\.cu/.test(base)) return 'L4';
  const mExt = ext.match(/^\.g(\d+)$/);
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

function parseCopperLayerPrimitives(text, filePath) {
  let zeroMode = 'L', coordMode = 'A', xInt = 3, xDec = 6, yInt = 3, yDec = 6;
  let scale = 1;
  let fileFunction = null;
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
        else if (p.startsWith('TF.FileFunction,')) fileFunction = p.slice('TF.FileFunction,'.length);
        else if (p.startsWith('ADD')) {
          const am = p.match(/^ADD(\d+)[A-Za-z_.$][A-Za-z0-9_.$]*(?:,([0-9.]+))?/);
          if (am) apertures.set(Number(am[1]), am[2] ? Number(am[2]) * scale * 0.5 : 0);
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
      if (curPoly.length >= 3) polygons.push(curPoly);
      inRegion = false;
      curPoly = [];
      continue;
    }
    const rest = cmd.replace(/^G\d{1,2}/, '');
    const apM = rest.match(/^D(\d+)$/);
    if (apM && Number(apM[1]) >= 10) { curAp = Number(apM[1]); continue; }
    const cm = rest.match(/^(?:X([+-]?\d+))?(?:Y([+-]?\d+))?(?:I[+-]?\d+)?(?:J[+-]?\d+)?(?:D0?([123]))?$/);
    if (!cm || (!cm[1] && !cm[2] && !cm[3])) continue;
    const prevX = curX, prevY = curY;
    if (cm[1] !== undefined) {
      const v = parseCoord(cm[1], xInt, xDec, zeroMode) * scale;
      curX = coordMode === 'A' ? v : curX + v;
    }
    if (cm[2] !== undefined) {
      const v = parseCoord(cm[2], yInt, yDec, zeroMode) * scale;
      curY = coordMode === 'A' ? v : curY + v;
    }
    const dCode = cm[3];
    if (dCode === '1') {
      if (inRegion) {
        if (curPoly.length === 0) curPoly.push({ xMm: prevX, yMm: prevY });
        curPoly.push({ xMm: curX, yMm: curY });
      } else {
        segments.push({ x1Mm: prevX, y1Mm: prevY, x2Mm: curX, y2Mm: curY, radiusMm: apertures.get(curAp) ?? 0 });
      }
    } else if (dCode === '2') {
      if (inRegion) {
        if (curPoly.length >= 3) polygons.push(curPoly);
        curPoly = [{ xMm: curX, yMm: curY }];
      }
    } else if (dCode === '3') {
      flashes.push({ xMm: curX, yMm: curY, radiusMm: apertures.get(curAp) ?? 0 });
    }
  }

  const layer = copperLayerLabel(filePath, fileFunction);
  if (!layer) return null;
  return { file: filePath, layer, segments, flashes, polygons };
}

/** Extract copper primitives for all copper layers in a Gerber ZIP. */
export function extractCopperFromGerberZip(zipPath) {
  const entries = readZip(zipPath);
  const layers = [];
  for (const [rel, buf] of entries.entries()) {
    const parsed = parseCopperLayerPrimitives(buf.toString('utf8'), rel);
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
    const lfh = Buffer.alloc(30);
    lfh.writeUInt32LE(SIG_LFH, 0);
    lfh.writeUInt16LE(20, 4);
    lfh.writeUInt16LE(8, 8);
    lfh.writeUInt32LE(cb.length, 18);
    lfh.writeUInt32LE(db.length, 22);
    lfh.writeUInt16LE(nb.length, 26);
    const c = Buffer.alloc(46);
    c.writeUInt32LE(SIG_CD, 0);
    c.writeUInt16LE(20, 4);
    c.writeUInt16LE(20, 6);
    c.writeUInt16LE(8, 10);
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
