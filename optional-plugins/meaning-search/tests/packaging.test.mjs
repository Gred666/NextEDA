import assert from 'node:assert/strict';
import { test } from 'node:test';
import { crc32, gzipSync, inflateRawSync } from 'node:zlib';
import { MAX_FILE_BYTES, checkLimits } from '../lib/limits.mjs';
import { readTarGz } from '../lib/tar.mjs';
import { zipFiles } from '../lib/zip.mjs';

function tarEntry(name, data) {
  const header = Buffer.alloc(512);
  header.write(name, 0);
  header.write(data.length.toString(8).padStart(11, '0'), 124);
  return Buffer.concat([header, data, Buffer.alloc((512 - (data.length % 512)) % 512)]);
}

test('reads only the named files out of a tarball', () => {
  const one = Buffer.from('x'.repeat(700));
  const tar = gzipSync(
    Buffer.concat([tarEntry('package/a.js', one), tarEntry('package/b.js', Buffer.from('b')), Buffer.alloc(1024)]),
  );
  assert.deepEqual(readTarGz(tar, ['package/b.js', 'package/a.js']), {
    'package/a.js': one,
    'package/b.js': Buffer.from('b'),
  });
  assert.throws(() => readTarGz(tar, ['package/c.js']), /no package\/c\.js/);
});

/** Reads a zip back through its central directory, as an unpacker does. */
function unzip(zip) {
  const end = zip.length - 22;
  assert.equal(zip.readUInt32LE(end), 0x06054b50);
  const files = {};
  let at = zip.readUInt32LE(end + 16);
  for (let left = zip.readUInt16LE(end + 10); left > 0; left--) {
    assert.equal(zip.readUInt32LE(at), 0x02014b50);
    const [packed, size, nameLength] = [zip.readUInt32LE(at + 20), zip.readUInt32LE(at + 24), zip.readUInt16LE(at + 28)];
    const name = zip.toString('utf8', at + 46, at + 46 + nameLength);
    const local = zip.readUInt32LE(at + 42);
    assert.equal(zip.readUInt32LE(local), 0x04034b50);
    const from = local + 30 + zip.readUInt16LE(local + 26);
    const data = inflateRawSync(zip.subarray(from, from + packed));
    assert.equal(data.length, size);
    assert.equal(crc32(data), zip.readUInt32LE(at + 16));
    files[name] = data;
    at += 46 + nameLength;
  }
  return files;
}

test('the zip holds the files and does not depend on their order', () => {
  const a = Buffer.from('a'.repeat(1000));
  const b = Buffer.from('second');
  const zip = zipFiles({ 'a.txt': a, 'b.txt': b });
  assert.deepEqual(unzip(zip), { 'a.txt': a, 'b.txt': b });
  assert.deepEqual(zipFiles({ 'b.txt': b, 'a.txt': a }), zip);
  // 1980-01-01 00:00, not the time of the build.
  assert.equal(zip.readUInt32LE(10), 0x00210000);
});

test('refuses a package the host would refuse', () => {
  const most = Buffer.alloc(MAX_FILE_BYTES);
  assert.equal(checkLimits({ a: most }, Buffer.alloc(1)), MAX_FILE_BYTES);
  assert.throws(() => checkLimits({ big: Buffer.alloc(MAX_FILE_BYTES + 1) }, Buffer.alloc(1)), /16 MiB a file: big/);
  const five = { a: most, b: most, c: most, d: most, e: Buffer.alloc(1) };
  assert.throws(() => checkLimits(five, Buffer.alloc(1)), /64 MiB/);
  assert.throws(() => checkLimits({}, Buffer.alloc(4 * MAX_FILE_BYTES + 1)), /64 MiB/);
});
