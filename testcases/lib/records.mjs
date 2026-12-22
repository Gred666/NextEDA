// Per-vendor run records: one file per (vendor, model) with the same work version and the same cases,
// so the vendors can be compared line by line (testcases/compare.mjs).
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { VENDORS } from './agent-run.mjs';

/** The model a live part should use, from flags or (for plain `node run.mjs 3`) from the environment. */
export function liveTarget(opts, env) {
  if (opts.vendor) return { vendor: opts.vendor, model: opts.model, fake: opts.fake };
  if (env.NEXTEDA_LIVE_VENDOR || env.NEXTEDA_LIVE_MODEL) {
    return { vendor: env.NEXTEDA_LIVE_VENDOR || 'anthropic', model: env.NEXTEDA_LIVE_MODEL || null, fake: false };
  }
  return null;
}

/**
 * Whether the code under test has uncommitted changes (null without git). Records under testcases/records
 * are output: counting them would mark every vendor after the first one as run on a modified tree.
 */
export function workDirty(repoRoot) {
  try {
    const args = ['status', '--porcelain', '--', '.', ':(exclude)testcases/records'];
    return execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim().length > 0;
  } catch {
    return null;
  }
}

const FIELDS = ['inputTokens', 'outputTokens', 'cacheReadTokens', 'cacheCreationTokens', 'reasoningTokens'];

/**
 * The `run` section of result.json. Cost needs prices per million tokens from the caller: they change,
 * so none are built in. The key is never read here; only the name of the variable that holds it is recorded.
 */
export function runRecord(opts, usages) {
  const total = Object.fromEntries(FIELDS.map(f => [f, usages.reduce((n, u) => n + (u[f] ?? 0), 0)]));
  const models = [...new Set(usages.flatMap(u => u.models ?? []))].sort();
  const priced = opts.priceIn !== null && opts.priceOut !== null;
  return {
    vendor: opts.vendor,
    requestedModel: opts.model,
    modelsReportedByRuntime: models,
    // A scripted transport runs the whole chain but is not a model: the record must never read as a model result.
    transport: opts.fake ? 'scripted' : 'official-sdk',
    modelRun: !opts.fake && usages.length > 0,
    keyEnv: VENDORS[opts.vendor].keyEnv,
    usage: total,
    pricing: priced ? { inputUsdPerMTok: opts.priceIn, outputUsdPerMTok: opts.priceOut } : null,
    costUsd: priced ? Number(((total.inputTokens * opts.priceIn + total.outputTokens * opts.priceOut) / 1e6).toFixed(6)) : null,
    costNote: priced ? 'cache and reasoning tokens are counted inside input/output as reported by the runtime' : 'no --price-in/--price-out given: cost not computed',
  };
}

const safe = s => s.replace(/[^A-Za-z0-9._-]+/g, '_');

/** How a record's run went, for file names and the comparison: a model run, a scripted transport, or no model ran (no key, no build). */
export function runKind(run) {
  if (run.transport === 'scripted') return 'scripted';
  return run.modelRun ? 'model' : 'not-run';
}

export function writeRecord(dir, record) {
  fs.mkdirSync(dir, { recursive: true });
  const kind = runKind(record.run);
  const file = path.join(dir, `${safe(record.run.vendor)}--${safe(record.run.requestedModel)}${kind === 'model' ? '' : `--${kind}`}.json`);
  fs.writeFileSync(file, `${JSON.stringify(record, null, 2)}\n`);
  return file;
}
