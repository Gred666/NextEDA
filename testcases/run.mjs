#!/usr/bin/env node
// NextEDA acceptance test case runner (see testcases/README.md).
//
//   node testcases/run.mjs <case number|name|all> [--offline] [--out <dir>] [--jobs <n>] [--strict]
//        [--vendor anthropic|openai|gemini|deepseek|qwen --model <id> [--fake-transport] [--price-in <usd/Mtok> --price-out <usd/Mtok>] [--record <dir>]]
//
// Each case lives in testcases/<number>-<name>/case.mjs and exports
//   { id, title, offline(ctx), live?(ctx) }
// returning checks { id, title, expected, actual, status: "pass"|"fail"|"unverified", source, evidence }.
// Exit code: 0 no failure, 1 a check failed (or, with --strict, was unverified), 2 usage or setup error.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createContext, normalizeCheck, readPluginManifests } from './lib/context.mjs';
import { HostMissingError, resolveHostBinary, sha256File } from './lib/host.mjs';
import { count, renderCase, renderSummary } from './lib/report.mjs';
import { VENDORS, redact } from './lib/agent-run.mjs';
import { liveTarget, runRecord, workDirty, writeRecord } from './lib/records.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const USAGE =
  'usage: node testcases/run.mjs <case number|name|all> [--offline] [--out <dir>] [--jobs <n>] [--strict]\n' +
  `       [--vendor ${Object.keys(VENDORS).join('|')} --model <id> [--fake-transport] [--price-in <usd per Mtok> --price-out <usd per Mtok>] [--record <dir>]]`;
const DEFAULT_JOBS = 4;

class UsageError extends Error {}

export function parseArgs(argv) {
  const opts = { selector: null, offline: false, strict: false, out: null, jobs: DEFAULT_JOBS, casesDir: HERE, vendor: null, model: null, fake: false, priceIn: null, priceOut: null, record: null };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) throw new UsageError(`${arg} needs a value`);
      i += 1;
      return argv[i];
    };
    if (arg === '--offline') opts.offline = true;
    else if (arg === '--strict') opts.strict = true;
    else if (arg === '--out') opts.out = path.resolve(value());
    else if (arg === '--jobs') opts.jobs = Number.parseInt(value(), 10);
    else if (arg === '--vendor') opts.vendor = value();
    else if (arg === '--model') opts.model = value();
    else if (arg === '--fake-transport') opts.fake = true;
    else if (arg === '--price-in') opts.priceIn = Number(value());
    else if (arg === '--price-out') opts.priceOut = Number(value());
    else if (arg === '--record') opts.record = path.resolve(value());
    else if (arg === '--cases-dir') opts.casesDir = path.resolve(value()); // for the runner's own tests
    else if (arg.startsWith('--')) throw new UsageError(`unknown option ${arg}`);
    else if (opts.selector === null) opts.selector = arg;
    else throw new UsageError(`unexpected argument ${arg}`);
  }
  if (!opts.selector) throw new UsageError('missing case selector');
  if (!Number.isInteger(opts.jobs) || opts.jobs < 1) throw new UsageError('--jobs must be a positive integer');
  if (opts.vendor && !Object.hasOwn(VENDORS, opts.vendor)) throw new UsageError(`--vendor must be one of ${Object.keys(VENDORS).join(', ')}`);
  if (opts.vendor && !opts.model) throw new UsageError('--vendor needs --model <model id>');
  if ((opts.model || opts.fake || opts.record) && !opts.vendor) throw new UsageError('--model, --fake-transport and --record need --vendor');
  if (opts.vendor && opts.offline) throw new UsageError('--vendor runs the live parts; it cannot be combined with --offline');
  if ((opts.priceIn === null) !== (opts.priceOut === null)) throw new UsageError('--price-in and --price-out go together');
  for (const [flag, v] of [['--price-in', opts.priceIn], ['--price-out', opts.priceOut]]) {
    if (v !== null && !(v >= 0)) throw new UsageError(`${flag} must be a number >= 0`);
  }
  return opts;
}

export function discoverCases(casesDir) {
  return fs
    .readdirSync(casesDir, { withFileTypes: true })
    .filter(e => e.isDirectory() && fs.existsSync(path.join(casesDir, e.name, 'case.mjs')))
    .map(e => e.name)
    .sort();
}

export function selectCases(dirs, selector) {
  if (selector === 'all') return dirs;
  const number = /^\d+$/.test(selector) ? Number(selector) : null;
  const picked = dirs.filter(d => d === selector || (number !== null && Number(/^(\d+)-/.exec(d)?.[1]) === number) || d.startsWith(`${selector}-`));
  if (!picked.length) throw new UsageError(`no case matches ${JSON.stringify(selector)}; available: ${dirs.join(', ')}`);
  return picked;
}

export function git(repoRoot, ...args) {
  try {
    return execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return null;
  }
}

async function runPart(part, dir, base) {
  const started = Date.now();
  const checks = [];
  try {
    const raw = await part.fn(part.ctx.ctx);
    if (!Array.isArray(raw)) throw new Error(`${part.mode}() must return an array of checks`);
    const seen = new Set();
    for (const item of raw) {
      const check = normalizeCheck(item, base.id, part.mode);
      if (seen.has(check.id)) {
        check.status = 'fail';
        check.actual = `duplicate check id ${check.id}`;
      }
      seen.add(check.id);
      checks.push(check);
    }
    if (!checks.length) checks.push(normalizeCheck({}, base.id, part.mode));
  } catch (err) {
    if (err instanceof HostMissingError) throw err;
    checks.push({
      id: `${base.id}-${part.mode}-crashed`,
      title: `${part.mode} part threw`,
      expected: 'the case returns its checks',
      actual: redact(err?.stack ?? err).split('\n').slice(0, 6).join('\n'),
      status: 'fail',
      source: `testcases/${dir}/case.mjs`,
      evidence: [],
      mode: part.mode,
    });
  }
  return { checks, durationMs: Date.now() - started };
}

/** One case: its offline part, then its live part; `shared.liveOnly` runs the live part alone (testcases/arms.mjs). */
export async function runCase(dir, shared) {
  const caseDir = path.join(shared.casesDir, dir);
  const mod = await import(pathToFileURL(path.join(caseDir, 'case.mjs')).href);
  const id = mod.id ?? dir;
  if (typeof mod.offline !== 'function') throw new Error(`${dir}/case.mjs must export offline(ctx)`);
  fs.rmSync(path.join(shared.outDir, id), { recursive: true, force: true });
  const parts = shared.liveOnly ? [] : [{ mode: 'offline', fn: mod.offline }];
  if (!shared.offlineOnly && typeof mod.live === 'function') parts.push({ mode: 'live', fn: mod.live });
  const checks = [];
  const used = new Set();
  const started = Date.now();
  for (const part of parts) {
    part.ctx = createContext({ ...shared, caseId: id, mode: part.mode, caseDir });
    try {
      const result = await runPart(part, dir, { id });
      checks.push(...result.checks);
    } finally {
      await part.ctx.closeSessions();
      for (const p of part.ctx.usedPlugins()) used.add(p);
    }
  }
  return {
    id,
    title: mod.title ?? dir,
    dir,
    durationMs: Date.now() - started,
    hasLive: typeof mod.live === 'function',
    plugins: [...used],
    checks,
  };
}

async function pool(items, jobs, work) {
  const results = new Array(items.length);
  let next = 0;
  const worker = async () => {
    while (next < items.length) {
      const i = next++;
      results[i] = await work(items[i]);
    }
  };
  await Promise.all(Array.from({ length: Math.min(jobs, items.length) }, worker));
  return results;
}

export async function main(argv) {
  const opts = parseArgs(argv);
  const repoRoot = path.resolve(HERE, '..');
  const found = discoverCases(opts.casesDir);
  if (!found.length) throw new UsageError(`no case.mjs found under ${opts.casesDir}`);
  const dirs = selectCases(found, opts.selector);
  const outDir = opts.out ?? path.join(HERE, '.out');
  fs.mkdirSync(outDir, { recursive: true });
  const plugins = readPluginManifests(repoRoot);
  const hostBin = resolveHostBinary(repoRoot);
  const warnings = [];
  if (Number(process.versions.node.split('.')[0]) < 25) {
    warnings.push(
      `Node ${process.versions.node} cannot block network under --permission (needs Node 25+); the runner sets NEXTEDA_ALLOW_NODE_NETWORK=1, so offline plugins are not network-isolated in this run.`,
    );
  }
  const cleanup = [];
  const started = new Date();
  const usage = [];
  const live = liveTarget(opts, process.env);
  const shared = { casesDir: opts.casesDir, repoRoot, outDir, hostBin, plugins, env: process.env, cleanup, offlineOnly: opts.offline, live, onUsage: u => usage.push(u) };
  let results;
  try {
    results = await pool(dirs, opts.jobs, dir => runCase(dir, shared));
  } finally {
    for (const fn of cleanup) fn();
  }
  results.sort((a, b) => a.dir.localeCompare(b.dir));
  for (const r of results) console.log(renderCase(r));
  console.log(renderSummary(results, { offlineOnly: opts.offline && results.some(r => r.hasLive) }));

  const summary = count(results);
  const record = {
    schema: 1,
    work: { name: 'NextEDA', version: /^version = "(.+)"$/m.exec(fs.readFileSync(path.join(repoRoot, 'Cargo.toml'), 'utf8'))?.[1] ?? null, commit: git(repoRoot, 'rev-parse', 'HEAD'), dirty: workDirty(repoRoot) },
    command: `node testcases/run.mjs ${argv.join(' ')}`,
    platform: { os: process.platform, arch: process.arch, node: process.versions.node },
    host: { binary: path.relative(repoRoot, hostBin).split(path.sep).join('/'), sha256: sha256File(hostBin) },
    startedAt: started.toISOString(),
    durationMs: Date.now() - started.getTime(),
    offlineOnly: opts.offline,
    warnings,
    summary,
    cases: results.map(({ dir, hasLive, plugins: used, ...r }) => ({ ...r, dir, plugins: used })),
    plugins: [...new Set(results.flatMap(r => r.plugins))].sort().map(id => {
      const p = plugins.get(id);
      return { id, version: p.version, contentSha256: p.contentSha256 };
    }),
  };
  if (opts.vendor) record.run = runRecord(opts, usage);
  const resultFile = path.join(outDir, 'result.json');
  fs.writeFileSync(resultFile, `${JSON.stringify(record, null, 2)}\n`);
  console.log(`结果：${resultFile}`);
  if (opts.record) console.log(`厂商记录：${writeRecord(opts.record, record)}`);
  return summary.fail > 0 || (opts.strict && summary.unverified > 0) ? 1 : 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then(
    code => process.exit(code),
    err => {
      console.error(err instanceof UsageError ? `${err.message}\n${USAGE}` : err.message ?? err);
      process.exit(2);
    },
  );
}
