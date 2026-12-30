// Stands in for `nexteda-pkg web-get`, which reaches no server on this computer.
import { closeSync, writeSync } from 'node:fs';
import readline from 'node:readline';

const say = (line) => writeSync(1, `${JSON.stringify(line)}\n`);
let n = 0;
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, url } = JSON.parse(line);
  const request = { url, sent: true, durationMs: 0, error: 'not answered' };
  const step = n++;
  say({ request: { n: step, request } });
  if (url.endsWith('/silent')) return;
  if (url.endsWith('/quit')) process.exit(1);
  if (url.endsWith('/hush')) return closeSync(1);
  say({ request: { n: step, request: { url, sent: true, durationMs: 1, status: 200 } } });
  if (url.endsWith('/no')) say({ refused: { id, why: 'said no' } });
  else say({ page: { id, page: { status: 200, url, body: process.argv.slice(2).join(' ') } } });
});
