// Read named files out of an npm tarball into memory. Nothing else in it is looked at and no path
// from it is ever written to disk.
import { gunzipSync } from 'node:zlib';

const BLOCK = 512;

/** `{ name: bytes }` for every one of `names` (paths inside the tarball). */
export function readTarGz(archive, names) {
  const tar = gunzipSync(archive);
  const found = {};
  const text = (from, length) => tar.toString('utf8', from, from + length).replace(/\0.*$/s, '');
  for (let at = 0; at + BLOCK <= tar.length; ) {
    const name = text(at, 100);
    if (!name) break;
    const size = Number.parseInt(text(at + 124, 12).trim(), 8);
    const prefix = text(at + 345, 155);
    const full = prefix ? `${prefix}/${name}` : name;
    if (names.includes(full)) found[full] = tar.subarray(at + BLOCK, at + BLOCK + size);
    at += BLOCK + Math.ceil(size / BLOCK) * BLOCK;
  }
  const missing = names.filter((name) => !found[name]);
  if (missing.length > 0) throw new Error(`the tarball has no ${missing.join(', ')}`);
  return found;
}
