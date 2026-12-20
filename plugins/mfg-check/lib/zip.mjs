// Zero-dependency ZIP Central Directory reader & safe directory loader for manufacturing packs.
// Enforces path traversal rejection, symlink rejection, and a hard uncompressed byte budget.
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

export const MAX_UNCOMPRESSED_BYTES = 64 * 1024 * 1024; // 64 MiB hard cap against ZIP bombs
export const MAX_ENTRY_COUNT = 2048;

const SIG_EOCD = 0x06054b50;
const SIG_CD = 0x02014b50;
const SIG_LFH = 0x04034b50;

// Shared IEEE 802.3 CRC-32 table (used for both verification on read and archive building).
const CRC32_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  CRC32_TABLE[i] = c >>> 0;
}

function crc32(data) {
  let c = 0xffffffff;
  for (let i = 0; i < data.length; i++) c = CRC32_TABLE[(c ^ data[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

export class ZipSecurityError extends Error {
  constructor(message) {
    super(message);
    this.name = 'ZipSecurityError';
  }
}

/** Validate and normalize a ZIP member name to forward-slash relative path. */
export function sanitizeMemberPath(rawName) {
  if (typeof rawName !== 'string' || !rawName.length) {
    throw new ZipSecurityError('empty archive member name');
  }
  if (rawName.includes('\0')) {
    throw new ZipSecurityError(`archive member contains NUL byte: ${JSON.stringify(rawName)}`);
  }
  const normalized = rawName.replace(/\\/g, '/');
  if (normalized.startsWith('/') || /^[A-Za-z]:/.test(normalized)) {
    throw new ZipSecurityError(`absolute archive member path rejected: ${rawName}`);
  }
  const parts = normalized.split('/');
  for (const part of parts) {
    if (part === '..') {
      throw new ZipSecurityError(`path traversal archive member rejected: ${rawName}`);
    }
  }
  const clean = parts.filter(p => p.length > 0 && p !== '.').join('/');
  if (!clean) return '';
  return clean;
}

function findEocd(buf) {
  const minPos = Math.max(0, buf.length - 22 - 65535);
  for (let i = buf.length - 22; i >= minPos; i--) {
    if (buf.readUInt32LE(i) === SIG_EOCD) {
      const commentLen = buf.readUInt16LE(i + 20);
      if (i + 22 + commentLen === buf.length) return i;
    }
  }
  throw new ZipSecurityError('invalid ZIP: End of Central Directory record not found');
}

/**
 * Parse a ZIP buffer via its Central Directory and return Map<normalizedRelPath, Buffer>.
 * Rejects path traversal, duplicate paths, unsupported compression methods, and ZIP bombs.
 */
export function readZipBuffer(buf, opts = {}) {
  const maxBytes = opts.maxBytes ?? MAX_UNCOMPRESSED_BYTES;
  const maxEntries = opts.maxEntries ?? MAX_ENTRY_COUNT;
  if (!Buffer.isBuffer(buf) || buf.length < 22) {
    throw new ZipSecurityError('invalid ZIP: buffer too small');
  }

  const eocdOff = findEocd(buf);
  const diskNumber = buf.readUInt16LE(eocdOff + 4);
  const cdStartDisk = buf.readUInt16LE(eocdOff + 6);
  const entriesOnDisk = buf.readUInt16LE(eocdOff + 8);
  const entryCount = buf.readUInt16LE(eocdOff + 10);
  const cdSize = buf.readUInt32LE(eocdOff + 12);
  const cdOffset = buf.readUInt32LE(eocdOff + 16);

  if (diskNumber !== 0 || cdStartDisk !== 0 || entriesOnDisk !== entryCount) {
    throw new ZipSecurityError('multi-disk ZIP archives are not supported');
  }
  if (entryCount === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    throw new ZipSecurityError('ZIP64 archives exceed supported manufacturing pack limits');
  }
  if (entryCount > maxEntries) {
    throw new ZipSecurityError(`ZIP entry count ${entryCount} exceeds limit ${maxEntries}`);
  }
  if (cdOffset + cdSize > eocdOff) {
    throw new ZipSecurityError('invalid ZIP: Central Directory extends past EOCD');
  }

  const files = new Map();
  let totalBytes = 0;
  let cursor = cdOffset;

  for (let idx = 0; idx < entryCount; idx++) {
    if (cursor + 46 > cdOffset + cdSize) {
      throw new ZipSecurityError('invalid ZIP: truncated Central Directory entry');
    }
    if (buf.readUInt32LE(cursor) !== SIG_CD) {
      throw new ZipSecurityError(`invalid ZIP: bad Central Directory signature at offset ${cursor}`);
    }
    const flags = buf.readUInt16LE(cursor + 8);
    const method = buf.readUInt16LE(cursor + 10);
    const expectedCrc = buf.readUInt32LE(cursor + 16);
    const compSize = buf.readUInt32LE(cursor + 20);
    const uncompSize = buf.readUInt32LE(cursor + 24);
    const nameLen = buf.readUInt16LE(cursor + 28);
    const extraLen = buf.readUInt16LE(cursor + 30);
    const commentLen = buf.readUInt16LE(cursor + 32);
    const externalAttr = buf.readUInt32LE(cursor + 38);
    const lfhOffset = buf.readUInt32LE(cursor + 42);

    const nameStart = cursor + 46;
    const nameEnd = nameStart + nameLen;
    if (nameEnd + extraLen + commentLen > cdOffset + cdSize) {
      throw new ZipSecurityError('invalid ZIP: Central Directory header overflow');
    }

    const rawName = buf.subarray(nameStart, nameEnd).toString('utf8');
    cursor = nameEnd + extraLen + commentLen;

    // Reject encrypted entries (bit 0) and Unix symlink entries (0o120000 in upper 16 bits).
    if (flags & 0x0001) {
      throw new ZipSecurityError(`encrypted ZIP entry not supported: ${rawName}`);
    }
    const unixMode = (externalAttr >>> 16) & 0o170000;
    if (unixMode === 0o120000) {
      throw new ZipSecurityError(`symlink ZIP entry rejected: ${rawName}`);
    }

    const isDir = rawName.endsWith('/') || rawName.endsWith('\\');
    const safeName = sanitizeMemberPath(rawName);
    if (isDir || !safeName) continue;

    if (files.has(safeName)) {
      throw new ZipSecurityError(`duplicate archive member rejected: ${safeName}`);
    }

    if (uncompSize > maxBytes || totalBytes + uncompSize > maxBytes) {
      throw new ZipSecurityError(`ZIP uncompressed size exceeds ${maxBytes} byte cap`);
    }

    if (lfhOffset + 30 > buf.length || buf.readUInt32LE(lfhOffset) !== SIG_LFH) {
      throw new ZipSecurityError(`invalid ZIP: bad local file header for ${safeName}`);
    }
    const lfhNameLen = buf.readUInt16LE(lfhOffset + 26);
    const lfhExtraLen = buf.readUInt16LE(lfhOffset + 28);
    const dataStart = lfhOffset + 30 + lfhNameLen + lfhExtraLen;
    const dataEnd = dataStart + compSize;
    if (dataEnd > buf.length) {
      throw new ZipSecurityError(`invalid ZIP: truncated entry payload for ${safeName}`);
    }

    const compressed = buf.subarray(dataStart, dataEnd);
    let content;
    const remainingBudget = maxBytes - totalBytes;
    if (method === 0) {
      if (compSize !== uncompSize) {
        throw new ZipSecurityError(`ZIP stored entry size mismatch for ${safeName}`);
      }
      if (compressed.length > remainingBudget) {
        throw new ZipSecurityError(`ZIP uncompressed size exceeds ${maxBytes} byte cap`);
      }
      content = Buffer.from(compressed);
    } else if (method === 8) {
      try {
        content = zlib.inflateRawSync(compressed, { maxOutputLength: remainingBudget });
      } catch (err) {
        if (err.code === 'ERR_BUFFER_TOO_LARGE' || /maxOutputLength/i.test(String(err.message))) {
          throw new ZipSecurityError(`ZIP uncompressed output exceeds ${maxBytes} byte cap for ${safeName}`);
        }
        throw new ZipSecurityError(`failed to inflate ${safeName}: ${err.message}`);
      }
    } else {
      throw new ZipSecurityError(`unsupported ZIP compression method ${method} for ${safeName}`);
    }

    if (content.length !== uncompSize) {
      throw new ZipSecurityError(`ZIP uncompressed size mismatch for ${safeName}: header=${uncompSize}, actual=${content.length}`);
    }
    if (crc32(content) !== expectedCrc) {
      throw new ZipSecurityError(`ZIP CRC-32 mismatch for ${safeName}`);
    }

    totalBytes += content.length;
    if (totalBytes > maxBytes) {
      throw new ZipSecurityError(`ZIP uncompressed size exceeds ${maxBytes} byte cap`);
    }
    files.set(safeName, content);
  }

  return files;
}

export function readZipFile(filePath, opts = {}) {
  const maxBytes = opts.maxBytes ?? MAX_UNCOMPRESSED_BYTES;
  const stat = fs.lstatSync(filePath);
  if (stat.isSymbolicLink() || !stat.isFile()) {
    throw new ZipSecurityError(`not a regular file: ${filePath}`);
  }
  if (stat.size > maxBytes) {
    throw new ZipSecurityError(`ZIP file size ${stat.size} exceeds ${maxBytes} byte cap`);
  }
  return readZipBuffer(fs.readFileSync(filePath), opts);
}

/** Load an unpacked Gerber directory safely (no symlinks, bounded size & entry count). */
export function readGerberDirectory(dirPath, opts = {}) {
  const maxBytes = opts.maxBytes ?? MAX_UNCOMPRESSED_BYTES;
  const maxEntries = opts.maxEntries ?? MAX_ENTRY_COUNT;
  const rootStat = fs.lstatSync(dirPath);
  if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) {
    throw new ZipSecurityError(`gerberDir must be a real directory: ${dirPath}`);
  }
  const files = new Map();
  let totalBytes = 0;

  function walk(absDir, relPrefix) {
    const entries = fs.readdirSync(absDir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const absPath = path.join(absDir, entry.name);
      const st = fs.lstatSync(absPath);
      if (st.isSymbolicLink()) {
        throw new ZipSecurityError(`symlink rejected in gerberDir: ${entry.name}`);
      }
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (st.isDirectory()) {
        walk(absPath, rel);
      } else if (st.isFile()) {
        if (files.size >= maxEntries) {
          throw new ZipSecurityError(`directory entry count exceeds limit ${maxEntries}`);
        }
        if (st.size > maxBytes || totalBytes + st.size > maxBytes) {
          throw new ZipSecurityError(`gerberDir total size exceeds ${maxBytes} byte cap`);
        }
        const safeRel = sanitizeMemberPath(rel);
        files.set(safeRel, fs.readFileSync(absPath));
        totalBytes += st.size;
      }
    }
  }

  walk(dirPath, '');
  return files;
}

/** Build a deterministic Store-or-Deflate ZIP buffer (used by tests and fixtures). */
export function buildZipBuffer(entries, { deflate = true } = {}) {
  const localParts = [];
  const cdParts = [];
  let offset = 0;

  for (const [name, raw] of entries) {
    const nameBuf = Buffer.from(name, 'utf8');
    const dataBuf = Buffer.isBuffer(raw) ? raw : Buffer.from(raw, 'utf8');
    const crc = crc32(dataBuf);
    const compBuf = deflate ? zlib.deflateRawSync(dataBuf) : dataBuf;
    const method = deflate ? 8 : 0;

    const lfh = Buffer.alloc(30);
    lfh.writeUInt32LE(SIG_LFH, 0);
    lfh.writeUInt16LE(20, 4);
    lfh.writeUInt16LE(0x0800, 6); // UTF-8 flag
    lfh.writeUInt16LE(method, 8);
    lfh.writeUInt32LE(crc, 14);
    lfh.writeUInt32LE(compBuf.length, 18);
    lfh.writeUInt32LE(dataBuf.length, 22);
    lfh.writeUInt16LE(nameBuf.length, 26);

    const cd = Buffer.alloc(46);
    cd.writeUInt32LE(SIG_CD, 0);
    cd.writeUInt16LE(20, 4);
    cd.writeUInt16LE(20, 6);
    cd.writeUInt16LE(0x0800, 8);
    cd.writeUInt16LE(method, 10);
    cd.writeUInt32LE(crc, 16);
    cd.writeUInt32LE(compBuf.length, 20);
    cd.writeUInt32LE(dataBuf.length, 24);
    cd.writeUInt16LE(nameBuf.length, 28);
    cd.writeUInt32LE(offset, 42);

    localParts.push(lfh, nameBuf, compBuf);
    cdParts.push(cd, nameBuf);
    offset += lfh.length + nameBuf.length + compBuf.length;
  }

  const cdBuf = Buffer.concat(cdParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(SIG_EOCD, 0);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(cdBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);

  return Buffer.concat([...localParts, cdBuf, eocd]);
}
