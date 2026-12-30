// Stands in for `nexteda-pkg web-call`, which reaches no server on this computer.
import { writeSync } from 'node:fs';
import readline from 'node:readline';

const say = (line) => writeSync(1, `${JSON.stringify(line)}\n`);
let n = 0;
readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const { id, want: { url } } = JSON.parse(line);
  const request = { url, sent: true, durationMs: 0, error: 'not answered' };
  const step = n++;
  say({ entry: { n: step, entry: request } });
  if (url.endsWith('/silent')) return;
  if (url.endsWith('/quit')) process.exit(1);
  if (url.endsWith('/babble')) return writeSync(1, 'no JSON\n');
  say({ entry: { n: step, entry: { url, sent: true, durationMs: 1, status: 200 } } });
  if (url.endsWith('/no')) say({ refused: { id, why: 'said no' } });
  else say({ answer: { id, answer: { status: 200, url, body: process.argv.slice(2).join(' ') } } });
});
