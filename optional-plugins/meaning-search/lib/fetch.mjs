// Download one pinned file into the cache. Nothing is used before its size and hash match.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';

/** A pin holds `sha256` in hex, or npm's `integrity` (`sha512-<base64>`). */
function hashOf(pin) {
  return pin.integrity
    ? { algorithm: 'sha512', encoding: 'base64', expected: pin.integrity.replace(/^sha512-/, '') }
    : { algorithm: 'sha256', encoding: 'hex', expected: pin.sha256 };
}

async function mismatch(file, pin) {
  const size = fs.statSync(file).size;
  if (size !== pin.size) return `${size} bytes, expected ${pin.size}`;
  const { algorithm, encoding, expected } = hashOf(pin);
  const hash = createHash(algorithm);
  await pipeline(fs.createReadStream(file), hash);
  const actual = hash.digest(encoding);
  return actual === expected ? undefined : `${algorithm} is ${actual}, expected ${expected}`;
}

/** The path of the file in `cache`, downloading it from `url` unless a good copy is there. */
export async function fetchPinned(url, pin, cache) {
  const file = path.join(cache, pin.name);
  if (fs.existsSync(file) && !(await mismatch(file, pin))) return file;
  fs.mkdirSync(cache, { recursive: true });
  const part = `${file}.part`;
  try {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`the server answered ${response.status}`);
    // Not a stream pipeline: that can report the failure before the file is closed, and the half
    // file then survives the removal below.
    const out = await fs.promises.open(part, 'w');
    try {
      let size = 0;
      for await (const chunk of response.body) {
        size += chunk.length;
        if (size > pin.size) throw new Error(`more than the expected ${pin.size} bytes`);
        await out.writeFile(chunk);
      }
    } finally {
      await out.close();
    }
    const wrong = await mismatch(part, pin);
    if (wrong) throw new Error(wrong);
  } catch (error) {
    fs.rmSync(part, { force: true });
    const reason = error.cause?.message ?? error.message;
    throw new Error(`could not download ${url}: ${reason}`, { cause: error });
  }
  fs.renameSync(part, file);
  return file;
}
