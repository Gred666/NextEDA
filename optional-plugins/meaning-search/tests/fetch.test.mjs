// Against a server on this computer: nothing here reaches the internet.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { fetchPinned } from '../lib/fetch.mjs';

const body = Buffer.from('the pinned bytes\n'.repeat(1000));
const sha256 = createHash('sha256').update(body).digest('hex');
const integrity = `sha512-${createHash('sha512').update(body).digest('base64')}`;
let asked = 0;
const answers = {
  '/good': (response) => response.end(body),
  '/changed': (response) => response.end(Buffer.concat([Buffer.from('T'), body.subarray(1)])),
  '/longer': (response) => response.end(Buffer.concat([body, body])),
  '/short': (response) => response.end(body.subarray(0, 100)),
  // Says it sends everything, then the connection drops.
  '/cut': (response) => {
    response.writeHead(200, { 'content-length': body.length });
    response.write(body.subarray(0, 100), () => response.socket.destroy());
  },
};
const server = http.createServer((request, response) => {
  asked++;
  const answer = answers[request.url];
  if (answer) return answer(response);
  response.writeHead(404).end();
});
let base;
const temporary = [];
const emptyDir = () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'meaning-fetch-'));
  temporary.push(dir);
  return dir;
};

before(async () => {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  base = `http://127.0.0.1:${server.address().port}`;
});
after(() => {
  server.close();
  server.closeAllConnections();
  for (const dir of temporary) fs.rmSync(dir, { recursive: true, force: true });
});

for (const [kind, hash] of [['sha256', { sha256 }], ['npm integrity', { integrity }]]) {
  const pin = { name: 'file.bin', size: body.length, ...hash };

  test(`downloads once and then uses the good copy (${kind})`, async () => {
    const cache = path.join(emptyDir(), 'not-yet-there');
    asked = 0;
    const file = await fetchPinned(`${base}/good`, pin, cache);
    assert.deepEqual(fs.readFileSync(file), body);
    assert.equal(await fetchPinned(`${base}/good`, pin, cache), file);
    assert.equal(asked, 1);
  });

  test(`leaves nothing behind when the download is wrong (${kind})`, async () => {
    for (const [url, reason] of [
      ['/changed', new RegExp(`${hash.integrity ? 'sha512' : 'sha256'} is .*, expected`)],
      ['/longer', /more than the expected 17000 bytes/],
      ['/short', /100 bytes, expected 17000/],
      ['/cut', /could not download .*\/cut: /],
      ['/missing', /the server answered 404/],
    ]) {
      const cache = emptyDir();
      await assert.rejects(fetchPinned(`${base}${url}`, pin, cache), reason, url);
      assert.deepEqual(fs.readdirSync(cache), [], url);
    }
  });
}

test('downloads again over a damaged copy of the right size', async () => {
  const cache = emptyDir();
  fs.writeFileSync(path.join(cache, 'file.bin'), Buffer.alloc(body.length));
  const file = await fetchPinned(`${base}/good`, { name: 'file.bin', size: body.length, sha256 }, cache);
  assert.deepEqual(fs.readFileSync(file), body);
});
