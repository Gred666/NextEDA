// Tests of the runner itself, against throwaway cases and the real nexteda-host.
// Needs the host binary: cargo build --locked -p nexteda-host (or NEXTEDA_HOST_BIN).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { discoverCases, parseArgs, selectCases } from '../run.mjs';
import { hostEnv } from './host.mjs';

const RUN = fileURLToPath(new URL('../run.mjs', import.meta.url));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-runner-test-'));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

const check = (id, status, extra = '') => `{ id: '${id}', title: 't', expected: 'e', actual: 'a', status: '${status}', source: 's', evidence: [] ${extra} }`;

function makeCases(name, cases) {
  const root = path.join(tmp, name);
  for (const [dir, body] of Object.entries(cases)) {
    fs.mkdirSync(path.join(root, dir), { recursive: true });
    fs.writeFileSync(path.join(root, dir, 'case.mjs'), body);
  }
  return root;
}

function run(casesDir, args, env = process.env) {
  const out = path.join(tmp, `out-${Math.random().toString(36).slice(2)}`);
  const r = spawnSync(process.execPath, [RUN, ...args, '--cases-dir', casesDir, '--out', out], { encoding: 'utf8', env });
  const resultFile = path.join(out, 'result.json');
  return { ...r, result: fs.existsSync(resultFile) ? JSON.parse(fs.readFileSync(resultFile, 'utf8')) : null };
}

test('selectors accept number, padded number, name prefix and all', () => {
  const dirs = ['01-a', '02-b', '10-c'];
  assert.deepEqual(selectCases(dirs, '1'), ['01-a']);
  assert.deepEqual(selectCases(dirs, '02'), ['02-b']);
  assert.deepEqual(selectCases(dirs, '10-c'), ['10-c']);
  assert.deepEqual(selectCases(dirs, 'all'), dirs);
  assert.throws(() => selectCases(dirs, '3'), /no case matches/);
  assert.deepEqual(discoverCases(makeCases('discover', { '01-x': 'export const id = "x";' })), ['01-x']);
});

test('options: unknown flags and missing values are usage errors', () => {
  assert.throws(() => parseArgs(['all', '--bogus']), /unknown option/);
  assert.throws(() => parseArgs(['--out']), /needs a value|missing case/);
  assert.throws(() => parseArgs(['all', '--jobs', '0']), /positive/);
});

test('pass only: exit 0; summary counts are separate; result.json records the run', () => {
  const dir = makeCases('pass', { '01-ok': `export const id='c01'; export const title='ok'; export const offline = async () => [${check('c01-a', 'pass')}];` });
  const r = run(dir, ['all', '--offline']);
  assert.equal(r.status, 0, r.stdout + r.stderr);
  assert.deepEqual(r.result.summary, { pass: 1, fail: 0, unverified: 0 });
  assert.match(r.result.command, /run\.mjs all --offline/);
  assert.equal(r.result.platform.os, process.platform);
  assert.match(r.result.work.commit ?? '', /^[0-9a-f]{40}$/);
  assert.match(r.result.host.sha256, /^[0-9a-f]{64}$/);
});

test('a failing check exits 1; unverified does not fail but --strict does; reason is required', () => {
  const dir = makeCases('mixed', {
    '01-bad': `export const offline = async () => [${check('x-fail', 'fail')}, ${check('x-pass', 'pass')}];`,
    '02-unv': `export const offline = async () => [${check('y-unv', 'unverified', ", reason: 'needs ANTHROPIC_API_KEY'")}];`,
  });
  const r = run(dir, ['all', '--offline']);
  assert.equal(r.status, 1);
  assert.deepEqual(r.result.summary, { pass: 1, fail: 1, unverified: 1 });
  assert.match(r.stdout, /needs ANTHROPIC_API_KEY/);

  const only = makeCases('only-unv', { '01-unv': `export const offline = async () => [${check('y-unv', 'unverified', ", reason: 'no key'")}];` });
  assert.equal(run(only, ['all', '--offline']).status, 0);
  assert.equal(run(only, ['all', '--offline', '--strict']).status, 1);

  const noReason = makeCases('no-reason', { '01-unv': `export const offline = async () => [${check('y-unv', 'unverified')}];` });
  const bad = run(noReason, ['all', '--offline']);
  assert.equal(bad.status, 1);
  assert.match(bad.result.cases[0].checks[0].actual, /needs a reason/);
});

test('malformed checks, duplicate ids and thrown errors fail instead of vanishing', () => {
  const dir = makeCases('broken', {
    '01-malformed': `export const offline = async () => [{ id: 'm', status: 'pass' }];`,
    '02-dup': `export const offline = async () => [${check('d', 'pass')}, ${check('d', 'pass')}];`,
    '03-throw': `export const offline = async () => { throw new Error('boom'); };`,
    '04-empty': `export const offline = async () => [];`,
  });
  const r = run(dir, ['all', '--offline']);
  assert.equal(r.status, 1);
  const byCase = Object.fromEntries(r.result.cases.map(c => [c.dir, c.checks]));
  assert.equal(byCase['01-malformed'][0].status, 'fail');
  assert.equal(byCase['02-dup'][1].status, 'fail');
  assert.equal(byCase['03-throw'][0].status, 'fail');
  assert.match(byCase['03-throw'][0].actual, /boom/);
  assert.equal(byCase['04-empty'][0].status, 'fail');
});

test('--offline skips live(); without it live() runs and a missing key is reported as unverified', () => {
  const dir = makeCases('live', {
    '01-l': `export const offline = async () => [${check('o', 'pass')}];
export const live = async ctx => ctx.env('NEXTEDA_NO_SUCH_KEY') ? [] : [${check('l', 'unverified', ", reason: 'missing NEXTEDA_NO_SUCH_KEY'")}];`,
  });
  const off = run(dir, ['1', '--offline']);
  assert.equal(off.result.summary.unverified, 0);
  assert.match(off.stdout, /live 部分/);
  const on = run(dir, ['1']);
  assert.equal(on.result.summary.unverified, 1);
  assert.equal(on.result.cases[0].checks[1].mode, 'live');
});

test('cases run through the real host: pinning needs the human prompt, which only the named plugin gets', () => {
  const body = `
import fs from 'node:fs';
export const id = 'host';
export const offline = async ctx => {
  const netlist = ctx.repoRoot + '/plugins/review-schematic/tests/fixtures/projects/ne555.enet';
  const { host, project } = await ctx.startHost({ seed: { 'hardware/ne555.enet': netlist }, pin: ['nexteda.review-schematic'] });
  const before = ctx.treeHash(project);
  const out = await host.callPlugin('nexteda.review-schematic', 'schreview_run', { netlist: project.replace(/\\\\/g, '/') + '/hardware/ne555.enet' });
  const declined = await host.callTool('plugins_verify_tool_pins', { pluginId: 'nexteda.mfg-check' });
  return [
    { id: 'h-review', title: 'review ran', expected: 'ok', actual: out.isError ? 'error: ' + out.content?.[0]?.text : 'engine ' + out.structuredContent?.engineVersion, status: out.isError ? 'fail' : 'pass', source: 's', evidence: [] },
    { id: 'h-tree', title: 'project untouched', expected: 'same', actual: ctx.treeHash(project) === before ? 'same' : 'changed', status: ctx.treeHash(project) === before ? 'pass' : 'fail', source: 's', evidence: [] },
    { id: 'h-decline', title: 'other plugin not pinned', expected: 'error', actual: String(declined.isError), status: declined.isError ? 'pass' : 'fail', source: 's', evidence: [] },
    { id: 'h-prompts', title: 'prompts', expected: '1 approved', actual: JSON.stringify(host.elicitations.map(e => e.approved)), status: host.elicitations.filter(e => e.approved).length === 1 ? 'pass' : 'fail', source: 's', evidence: [] },
  ];
};`;
  const dir = makeCases('host', { '01-host': body });
  // Temp paths reach cases through an alias: Windows CI's is an 8.3 short name (RUNNER~1); give
  // POSIX a symlinked TMPDIR so the same mistake fails here too.
  const env = { ...process.env };
  if (process.platform !== 'win32') {
    const real = fs.mkdtempSync(path.join(tmp, 'real-tmp-'));
    env.TMPDIR = path.join(tmp, 'tmp-link');
    fs.symlinkSync(real, env.TMPDIR, 'dir');
  }
  const r = run(dir, ['all', '--offline'], env);
  assert.equal(r.status, 0, r.stdout + r.stderr);
  assert.deepEqual(r.result.plugins.map(p => p.id), ['nexteda.review-schematic']);
  assert.match(r.result.plugins[0].contentSha256, /^[0-9a-f]{64}$/);
});

test('the host, and so the plugins under it, is not handed the keys in this shell', () => {
  const env = hostEnv({ PATH: 'p', ANTHROPIC_API_KEY: 'k', GH_TOKEN: 't', CLIENT_SECRET: 's', DB_PASSWORD: 'w', AWS_CREDENTIAL_FILE: 'c' });
  assert.deepEqual(Object.keys(env).filter(name => !name.startsWith('NEXTEDA_')), ['PATH']);
});

test('a missing host binary fails with the build command, never a silent skip', () => {
  const dir = makeCases('nohost', { '01-x': `export const offline = async () => [${check('x', 'pass')}];` });
  const r = spawnSync(process.execPath, [RUN, 'all', '--offline', '--cases-dir', dir, '--out', path.join(tmp, 'out-nohost')], {
    encoding: 'utf8',
    env: { ...process.env, NEXTEDA_HOST_BIN: path.join(tmp, 'does-not-exist') },
  });
  assert.equal(r.status, 2);
  assert.match(r.stderr, /cargo build --locked -p nexteda-host/);
});
