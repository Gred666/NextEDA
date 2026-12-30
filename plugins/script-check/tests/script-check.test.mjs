import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { LIMITS, runScript } from '../lib/run.mjs';

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-script-check-'));
after(() => fs.rmSync(root, { recursive: true, force: true }));
const FILES = { '/p/hw/a.json': '{"parts":[1,2,3]}', '/p/hw/b.txt': 'GND\nVCC' };
const read = file => Buffer.from(FILES[file]);
const run = (script, files = Object.keys(FILES), limits) => runScript(script, files, read, limits);
const BOTH = 'const board = json("a.json"); const nets = text(files[1]).split("\\n");';

test('a script reads what it was given and says what holds', async () => {
  const { checks, output } = await run(`${BOTH}
    print('parts', board.parts, bytes('hw/b.txt').length);
    check('three parts', board.parts.length === 3, { found: board.parts.length });
    check('has 3V3', nets.includes('3V3'));`);
  assert.deepEqual(checks, [
    { name: 'three parts', holds: true, detail: '{"found":3}' },
    { name: 'has 3V3', holds: false },
  ]);
  assert.equal(output, 'parts [1,2,3] 7');
});

test('nothing passes for a check that is not one', async () => {
  for (const [script, why] of [
    [BOTH, /checked nothing/],
    ['check("x", true)', /never opened \/p\/hw\/a\.json, \/p\/hw\/b\.txt/],
    ['text(files[0]); check("x", true)', /never opened \/p\/hw\/b\.txt/],
    [`${BOTH} check("x", undefined)`, /true or false, not undefined/],
    [`${BOTH} check("x", 1)`, /true or false, not number/],
    [`${BOTH} check("", true)`, /name what is checked/],
    [`${BOTH} check("x", true);\nthrow new TypeError("half way")`, /TypeError: half way \(line 2\)/],
    [`${BOTH} check("x", true`, /SyntaxError/],
    [`${BOTH} check("x", true); while (true) {}`, /ran too long/],
    ['text("c.txt")', /"c\.txt" is not one of the files given/],
    ['print("so far"); text("c.txt")', /so far$/],
  ]) {
    await assert.rejects(run(script, undefined, { ...LIMITS, milliseconds: 200 }), why, script);
  }
});

test('a name that fits two files is not guessed at, and text is not garbled', async () => {
  await assert.rejects(run('text("b.txt")', ['/p/hw/b.txt', '/p/x/b.txt']), /the end of several/);
  const gbk = () => Buffer.from([0xb5, 0xd8]);
  await assert.rejects(runScript('text(files[0])', ['/p/g.txt'], gbk), /is not utf-8 text/);
  const { checks } = await runScript('check("地", text(files[0], "gb18030") === "地")', ['/p/g.txt'], gbk);
  assert.equal(checks[0].holds, true);
});

test('the script has no way out of its realm by the usual names, and leaves nothing behind', async () => {
  const names = ['process', 'require', 'fetch', 'setTimeout', 'Buffer', 'module'];
  const { checks } = await run(`${BOTH}
    for (const n of ${JSON.stringify(names)}) check(n, typeof globalThis[n] === 'undefined');
    let ran = true; try { text.constructor('return 1')() } catch { ran = false }
    check('no code from strings', !ran);
    Array.prototype.includes = () => true; globalThis.left = 1;`);
  assert.deepEqual(checks.filter(c => !c.holds), []);
  const again = await run(`${BOTH} check('clean', typeof left === 'undefined' && ![1].includes(2))`);
  assert.equal(again.checks[0].holds, true);
});

test('a promise that never settles is stopped too', () => {
  // In a process of its own: the test runner's hooks do not survive being cut off in one.
  const lib = new URL('../lib/run.mjs', import.meta.url);
  const code = `import { LIMITS, runScript } from ${JSON.stringify(lib)};
    const script = 'text(files[0]); check("x", true); (async () => { while (true) await 0 })()';
    await runScript(script, ['/p/a'], () => Buffer.from('a'), { ...LIMITS, milliseconds: 200 }).catch(e => console.log(e.message));`;
  const { stdout } = spawnSync(process.execPath, ['--input-type=module', '-e', code], { encoding: 'utf8', timeout: 20_000 });
  assert.match(stdout, /ran too long/);
});

test('over MCP: the script and its output are kept, and what does not hold is told to the host', async () => {
  const server = fileURLToPath(new URL('../mcp/server.mjs', import.meta.url));
  const child = spawn(process.execPath, [server], { stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = readline.createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;
  const ask = async (method, params) => {
    child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params })}\n`);
    return JSON.parse((await lines.next()).value).result;
  };
  const board = path.join(root, 'board.json');
  fs.writeFileSync(board, '{"width":50}');
  const check = (script, files = [board]) => {
    const dir = fs.mkdtempSync(path.join(root, 'run-'));
    return ask('tools/call', { name: 'script_check', arguments: { script, files }, _meta: { 'io.nexteda/runDir': dir } }).then(r => [r, dir]);
  };
  try {
    assert.deepEqual((await ask('tools/list')).tools.map(t => t.name), ['script_check']);
    const script = 'print("seen"); check("50 mm wide", json(files[0]).width === 50)';
    const [good, dir] = await check(script);
    assert.equal(good.structuredContent.verdict, 'pass');
    assert.deepEqual(good.structuredContent.evidence, []);
    assert.equal(fs.readFileSync(path.join(dir, 'check.js'), 'utf8'), script);
    assert.equal(fs.readFileSync(path.join(dir, 'output.txt'), 'utf8'), 'seen');
    const [bad] = await check('check("40 mm wide", json(files[0]).width === 40, "too wide")');
    assert.ok(!bad.isError);
    assert.deepEqual(bad.structuredContent.evidence, [{ subject: '40 mm wide', verdict: 'fail', detail: 'too wide' }]);
    const [broken, kept] = await check('nope()');
    assert.match(broken.content[0].text, /ReferenceError: nope is not defined \(line 1\)/);
    assert.ok(broken.isError && fs.existsSync(path.join(kept, 'check.js')));
    // Promises, here rather than above: the test runner listens for loose ones itself.
    const read = 'const board = json(files[0]); check("read", true);';
    const [loose] = await check(`${read} (async () => { await 0; throw new Error("later") })()`);
    assert.match(loose.content[0].text, /did not finish: Error: later/);
    const [awaited] = await check(`${read} (async () => { await 0; check("after a wait", false) })()`);
    assert.equal(awaited.structuredContent.verdict, 'fail');
    for (const [files, why] of [[[root], /is a folder/], [['board.json'], /absolute path/], [[board, board], /twice/], [[path.join(root, 'none')], /ENOENT/]]) {
      const [refused] = await check('check("x", true)', files);
      assert.ok(refused.isError);
      assert.match(refused.content[0].text, why);
    }
  } finally {
    child.kill();
  }
});
