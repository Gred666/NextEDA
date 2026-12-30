// Runs one script over the files it was given and notes which of them it opened. The script gets a
// realm of its own and the few functions below, no `process`, `require` or `fetch`. That keeps an
// honest script honest; what holds a hostile one is the host around this process.
import vm from 'node:vm';

export class InputError extends Error {}

export const LIMITS = { script: 48 * 1024, files: 200, checks: 500, output: 200_000, detail: 2000, milliseconds: 60_000 };

/** Built inside the script's realm, so that nothing of ours is reachable from it. */
const SETUP = `(ours) => {
  const ask = (name, ...given) => {
    const answer = ours[name](...given);
    if (answer.refused !== undefined) throw new Error(answer.refused);
    return answer.value;
  };
  const show = v => {
    if (typeof v === 'string') return v;
    try { return JSON.stringify(v) ?? String(v); } catch { return String(v); }
  };
  globalThis.files = Object.freeze(Array.from({ length: ours.count }, (_, i) => ask('path', i)));
  globalThis.text = (file, encoding) => ask('text', file, encoding);
  globalThis.json = file => JSON.parse(ask('text', file));
  globalThis.bytes = file => new Uint8Array(ask('bytes', file));
  globalThis.print = (...values) => ask('print', values.map(show).join(' '));
  globalThis.console = { log: globalThis.print, info: globalThis.print, warn: globalThis.print, error: globalThis.print };
  globalThis.check = (name, holds, detail) => ask('check', name, holds, detail === undefined ? undefined : show(detail));
}`;

const slashes = path => path.replaceAll('\\', '/');

/**
 * `files` are the paths given, `read` returns the bytes of one. Throws an InputError unless the
 * script ran to its end, checked something and opened every file. One at a time: a promise the
 * script leaves rejected is told to the whole process.
 */
export async function runScript(script, files, read, limits = LIMITS) {
  const opened = new Set();
  const checks = [];
  const output = [];
  let printed = 0;
  let cut = false;

  const find = asked => {
    if (typeof asked !== 'string') return { refused: `name a file from \`files\`, not ${typeof asked}` };
    if (files.includes(asked)) return { path: asked };
    const tail = `/${slashes(asked).replace(/^(\.?\/)+/, '')}`;
    const found = files.filter(f => `/${slashes(f)}`.endsWith(tail));
    if (found.length === 1) return { path: found[0] };
    return { refused: `${JSON.stringify(asked)} is ${found.length ? 'the end of several' : 'not one'} of the files given: ${files.join(', ')}` };
  };
  const open = asked => {
    const { path, refused } = find(asked);
    if (refused) return { refused };
    try {
      const value = read(path);
      opened.add(path);
      return { value };
    } catch (err) {
      return { refused: `${path}: ${err.message}` };
    }
  };
  const ours = {
    count: files.length,
    path: i => ({ value: files[i] }),
    bytes: open,
    text: (asked, encoding = 'utf-8') => {
      const got = open(asked);
      if (got.refused) return got;
      try {
        return { value: new TextDecoder(encoding, { fatal: true }).decode(got.value) };
      } catch (err) {
        return { refused: `${asked} is not ${encoding} text (${err.message}); pass another encoding, such as "gb18030" or "utf-16le", or use bytes()` };
      }
    },
    print: line => {
      printed += line.length + 1;
      if (printed <= limits.output) output.push(line);
      else cut = true;
      return {};
    },
    check: (name, holds, detail) => {
      if (typeof name !== 'string' || !name.trim()) return { refused: 'check(name, holds, detail): name what is checked' };
      if (typeof holds !== 'boolean') return { refused: `check(${JSON.stringify(name)}): holds must be true or false, not ${holds === null ? 'null' : typeof holds}` };
      if (checks.length >= limits.checks) return { refused: `more than ${limits.checks} checks; sum them up` };
      checks.push({ name: name.trim().slice(0, 300), holds, ...(detail !== undefined && { detail: detail.slice(0, limits.detail) }) });
      return {};
    },
  };

  const context = vm.createContext(Object.create(null), {
    codeGeneration: { strings: false, wasm: false },
    // Promises are settled before the script counts as done, inside its time limit.
    microtaskMode: 'afterEvaluate',
  });
  vm.runInContext(SETUP, context)(ours);
  const failed = why => new InputError([why, ...output.slice(-20)].join('\n'));
  try {
    const compiled = new vm.Script(script, { filename: 'check.js' });
    await settled(() => compiled.runInContext(context, { timeout: limits.milliseconds }));
  } catch (err) {
    throw failed(`the script did not finish: ${told(err)}`);
  }
  if (checks.length === 0) throw failed('the script checked nothing: call check(name, holds, detail) for each thing that has to hold');
  const unopened = files.filter(f => !opened.has(f));
  if (unopened.length) throw failed(`the script never opened ${unopened.join(', ')}: read it, or leave it out of \`files\``);
  return { checks, output: output.join('\n') + (cut ? '\n[more output left out]' : '') };
}

/** Runs `run`; throws what it throws, or the first promise it leaves rejected. */
async function settled(run) {
  const left = [];
  const note = reason => left.push(reason);
  process.on('unhandledRejection', note);
  try {
    run();
    await new Promise(setImmediate);
  } finally {
    process.off('unhandledRejection', note);
  }
  if (left.length) throw left[0];
}

function told(err) {
  if (err?.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT') return 'it ran too long';
  const at = /check\.js:(\d+)/.exec(String(err?.stack ?? ''));
  return `${err?.name ?? 'Error'}: ${err?.message ?? err}${at ? ` (line ${at[1]})` : ''}`;
}
