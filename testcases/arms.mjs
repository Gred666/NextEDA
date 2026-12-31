#!/usr/bin/env node
// The three-arm comparison of #356 (docs/模型对照实验.md): the same model, prompt and limits, with
//   A  a general agent (no host, no plugins, local commands only),
//   B  A plus the skill packs as text,
//   C  the full NextEDA.
//
//   node testcases/arms.mjs --arms A,B,C --cases 1,3,5 --runs 3 --vendor <v> --model <m> [--fake-transport]
//        [--price-in <usd/Mtok> --price-out <usd/Mtok>] --record <dir>
//   node testcases/arms.mjs --summarize <dir>
//
// The grading, limits and the rule for calling a difference are fixed in testcases/arms/criteria.json
// before any run; the files that hold the prompts, judges and reference answers are pinned there by hash,
// and a run refuses to start when one changed. Every run, failed or interrupted, leaves a record.
// Exit code: 0 done, 2 usage or setup error (nothing run).
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { ARMS, VENDORS } from './lib/agent-run.mjs';
import { readPluginManifests } from './lib/context.mjs';
import { resolveHostBinary } from './lib/host.mjs';
import { workDirty } from './lib/records.mjs';
import { discoverCases, git, runCase, selectCases } from './run.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const CRITERIA = path.join(HERE, 'arms', 'criteria.json');
const USAGE =
  'usage: node testcases/arms.mjs --arms A,B,C --cases 1,3,5 --runs <n> --vendor <vendor> --model <id> [--fake-transport] [--price-in <usd per Mtok> --price-out <usd per Mtok>] --record <dir>\n' +
  '       node testcases/arms.mjs --summarize <dir>';

export class UsageError extends Error {}

export function parseArgs(argv) {
  const opts = { arms: null, cases: null, runs: null, vendor: null, model: null, fake: false, priceIn: null, priceOut: null, record: null, summarize: null, criteria: CRITERIA, casesDir: HERE };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) throw new UsageError(`${arg} needs a value`);
      i += 1;
      return argv[i];
    };
    if (arg === '--arms') opts.arms = value().split(',').map(s => s.trim()).filter(Boolean);
    else if (arg === '--cases') opts.cases = value().split(',').map(s => s.trim()).filter(Boolean);
    else if (arg === '--runs') opts.runs = Number(value());
    else if (arg === '--vendor') opts.vendor = value();
    else if (arg === '--model') opts.model = value();
    else if (arg === '--fake-transport') opts.fake = true;
    else if (arg === '--price-in') opts.priceIn = Number(value());
    else if (arg === '--price-out') opts.priceOut = Number(value());
    else if (arg === '--record') opts.record = path.resolve(value());
    else if (arg === '--summarize') opts.summarize = path.resolve(value());
    else if (arg === '--criteria') opts.criteria = path.resolve(value()); // for the runner's own tests
    else if (arg === '--cases-dir') opts.casesDir = path.resolve(value()); // for the runner's own tests
    else throw new UsageError(`unknown option ${arg}`);
  }
  if (opts.summarize) return opts;
  if (!opts.arms?.length) throw new UsageError('missing --arms');
  for (const a of opts.arms) if (!Object.hasOwn(ARMS, a)) throw new UsageError(`--arms takes ${Object.keys(ARMS).join(', ')}; got ${a}`);
  if (new Set(opts.arms).size !== opts.arms.length) throw new UsageError('an arm is listed twice');
  if (!opts.cases?.length) throw new UsageError('missing --cases');
  if (!Number.isInteger(opts.runs) || opts.runs < 1) throw new UsageError('--runs must be a positive integer');
  if (!opts.vendor || !Object.hasOwn(VENDORS, opts.vendor)) throw new UsageError(`--vendor must be one of ${Object.keys(VENDORS).join(', ')}`);
  if (!opts.model) throw new UsageError('missing --model');
  if (!opts.record) throw new UsageError('missing --record <dir>: every run leaves a record');
  if ((opts.priceIn === null) !== (opts.priceOut === null)) throw new UsageError('--price-in and --price-out go together');
  for (const [flag, v] of [['--price-in', opts.priceIn], ['--price-out', opts.priceOut]]) if (v !== null && !(v >= 0)) throw new UsageError(`${flag} must be a number >= 0`);
  if (!opts.fake && opts.priceIn === null) throw new UsageError('a model run needs --price-in and --price-out (look the prices up on the vendor site the day of the run)');
  return opts;
}

/** SHA-256 of a text file with line ends made LF, so a Windows checkout hashes the same. */
export function textSha256(file) {
  return createHash('sha256').update(fs.readFileSync(file, 'utf8').replace(/\r\n/g, '\n')).digest('hex');
}

/** The criteria and its hash; throws a UsageError naming every pinned file that changed since. */
export function loadCriteria(file, repoRoot) {
  const criteria = JSON.parse(fs.readFileSync(file, 'utf8'));
  const changed = Object.entries(criteria.pinnedFiles ?? {}).filter(([rel, sha]) => {
    const full = path.join(repoRoot, ...rel.split('/'));
    return !fs.existsSync(full) || textSha256(full) !== sha;
  });
  if (changed.length) {
    throw new UsageError(
      `the grading changed after the criteria were fixed: ${changed.map(([rel]) => rel).join(', ')}. ` +
        'Fix the criteria again in a commit of its own (testcases/arms/criteria.json), never during a comparison.',
    );
  }
  return { criteria, sha256: textSha256(file) };
}

const FIELDS = ['inputTokens', 'outputTokens', 'cacheReadTokens', 'cacheCreationTokens', 'reasoningTokens'];
const safe = s => String(s).replace(/[^A-Za-z0-9._-]+/g, '_');

/** One arm × case × run, as a record. */
async function runOne({ opts, repoRoot, criteria, criteriaSha256, dir, arm, run, hostBin, plugins }) {
  const outDir = fs.mkdtempSync(path.join(opts.record, `.work-${safe(dir)}-${arm}-${run}-`));
  const cleanup = [];
  const usage = [];
  const started = new Date();
  let result;
  try {
    result = await runCase(dir, {
      casesDir: opts.casesDir, repoRoot, outDir, hostBin, plugins, env: process.env, cleanup,
      offlineOnly: false, liveOnly: true,
      live: { vendor: opts.vendor, model: opts.model, fake: opts.fake, arm },
      onUsage: u => usage.push(u),
    });
  } finally {
    for (const fn of cleanup) fn();
  }
  const spec = criteria.cases[dir];
  const evidenceRel = result.checks.flatMap(c => c.evidence ?? []).find(e => e.endsWith('live-transcript.json'));
  const transcript = evidenceRel ? JSON.parse(fs.readFileSync(path.join(outDir, evidenceRel), 'utf8')) : null;
  const base = `${safe(dir)}--${arm}--run${run}`;
  if (transcript) fs.writeFileSync(path.join(opts.record, `${base}.transcript.json`), `${JSON.stringify(transcript, null, 2)}\n`);
  fs.rmSync(outDir, { recursive: true, force: true });
  const total = Object.fromEntries(FIELDS.map(f => [f, usage.reduce((n, u) => n + (u[f] ?? 0), 0)]));
  const priced = opts.priceIn !== null;
  const notRun = result.checks.every(c => c.status === 'unverified' && /^未运行/.test(c.reason ?? ''));
  const record = {
    schema: 1,
    comparison: '#356',
    criteriaSha256,
    work: { commit: git(repoRoot, 'rev-parse', 'HEAD'), dirty: workDirty(repoRoot) },
    command: `node testcases/arms.mjs ${process.argv.slice(2).join(' ')}`,
    platform: { os: process.platform, arch: process.arch, node: process.versions.node },
    vendor: opts.vendor,
    model: opts.model,
    effort: criteria.effort,
    // A scripted transport runs the whole chain but is not a model: the record must never read as a model result.
    transport: opts.fake ? 'scripted' : 'official-sdk',
    modelRun: !opts.fake && !notRun,
    arm,
    case: dir,
    run,
    limits: spec.limits,
    startedAt: started.toISOString(),
    durationMs: transcript?.durationMs ?? null,
    status: notRun ? 'not-run' : transcript?.stopped ? 'stopped' : 'finished',
    ...(notRun ? { notRunReason: (result.checks[0]?.reason ?? '').replace(/^未运行：/, '') || null } : {}),
    ...(transcript?.stopped ? { stoppedAt: transcript.stopped } : {}),
    checks: result.checks.map(c => ({ id: c.id, status: c.status, scored: c.scored !== false, actual: c.actual, ...(c.reason ? { reason: c.reason } : {}) })),
    missedErrors: transcript?.metrics?.missedErrors ?? null,
    falsePositives: transcript?.metrics?.falsePositives ?? null,
    confirmations: transcript?.confirmations ? { asked: transcript.confirmations.length, declined: transcript.confirmations.filter(c => !c.approved).length } : null,
    usage: total,
    pricing: priced ? { inputUsdPerMTok: opts.priceIn, outputUsdPerMTok: opts.priceOut } : null,
    costUsd: priced ? Number(((total.inputTokens * opts.priceIn + total.outputTokens * opts.priceOut) / 1e6).toFixed(6)) : null,
    transcript: transcript ? `${base}.transcript.json` : null,
  };
  fs.writeFileSync(path.join(opts.record, `${base}.json`), `${JSON.stringify(record, null, 2)}\n`);
  return record;
}

/** The records of a directory; refuses records of different criteria, code, model or transport. */
export function readRecords(dir) {
  const records = fs
    .readdirSync(dir)
    .filter(n => n.endsWith('.json') && !n.endsWith('.transcript.json'))
    .sort()
    .map(n => JSON.parse(fs.readFileSync(path.join(dir, n), 'utf8')))
    .filter(r => r.comparison === '#356');
  if (!records.length) throw new UsageError(`no comparison records in ${dir}`);
  for (const key of ['criteriaSha256', 'vendor', 'model', 'transport']) {
    const values = [...new Set(records.map(r => r[key]))];
    if (values.length > 1) throw new UsageError(`records disagree on ${key} (${values.join(' / ')}): one comparison, one ${key}`);
  }
  const commits = [...new Set(records.map(r => r.work.commit))];
  if (commits.length > 1) throw new UsageError(`records come from different commits (${commits.join(' / ')})`);
  return records;
}

/**
 * Whether two arms differ on one check, by the rule fixed in the criteria: one passed every run and the
 * other at most `otherAtMost` of them, each with at least `minRuns` runs; a gap of one run or less is "too
 * few runs to tell".
 */
export function compareArms(a, b, rule) {
  if (!a.runs || !b.runs) return '有一组没运行，不能比';
  if (a.runs < rule.minRuns || b.runs < rule.minRuns) return `次数不够（要每组至少 ${rule.minRuns} 次）`;
  const clear = (x, y) => x.passed === x.runs && y.passed <= rule.otherAtMost;
  if (clear(a, b) || clear(b, a)) return '有差别';
  const gap = Math.abs(a.passed - b.passed);
  if (gap === 0) return '没有差别';
  if (gap === 1) return `样本太少，不能下结论（差 1 次，各加跑到 ${rule.retryRuns} 次再看）`;
  return '有差距但不够明确，不能下结论';
}

/**
 * What the arms stand for, in every summary (#356 plan and its review): A is our own runtime with the
 * NextEDA parts taken out, not a finished client, and A and B can only read the project, not write drafts.
 */
export const ARM_NOTES = [
  `- 三组：A ${ARMS.A}；B ${ARMS.B}；C ${ARMS.C}。`,
  '- A 组代表「同一运行时去掉 NextEDA 部件」，不代表 Claude Code 之类成品客户端的水平。',
  '- A、B 组只有工程目录里的本地命令，要审批的一律回答不：联网、写或删工程文件；macOS、Linux 上改普通文件也要审批，所以那里不能写草稿文件，Windows 上能写。这三个用例只要求在回复里给结论，不影响答题。',
];

/** The summary of a directory of records, as Markdown: every run listed, then the rule's verdicts. */
export function summarize(dir, criteria) {
  const records = readRecords(dir);
  const first = records[0];
  const lines = [
    `# 三组对照汇总（#356）`,
    '',
    `- 模型：${first.vendor} / ${first.model}，effort ${first.effort ?? '-'}；${first.transport === 'scripted' ? '**脚本化假传输，不是模型实测**' : '真实模型'}`,
    `- 提交：${first.work.commit}${records.some(r => r.work.dirty) ? '（有运行时工作区不干净）' : ''}；判分标准 SHA-256 ${first.criteriaSha256.slice(0, 12)}…`,
    `- 共 ${records.length} 次运行；只代表这个模型、这些用例。`,
    ...ARM_NOTES,
    '',
  ];
  const cases = [...new Set(records.map(r => r.case))].sort();
  const arms = [...new Set(records.map(r => r.arm))].sort();
  for (const c of cases) {
    const runs = records.filter(r => r.case === c);
    lines.push(`## ${c}`, '');
    lines.push('| 组 | 次 | 状态 | 漏掉的错误 | 误报 | 确认/被拒 | 耗时 ms | 输入/输出 token | 费用 USD |', '|---|---|---|---|---|---|---|---|---|');
    for (const r of [...runs].sort((x, y) => x.arm.localeCompare(y.arm) || x.run - y.run)) {
      const dash = v => (v === null || v === undefined ? '-' : String(v));
      lines.push(`| ${r.arm} | ${r.run} | ${r.status === 'not-run' ? `未运行：${r.notRunReason}` : r.status === 'stopped' ? `中断：${r.stoppedAt}` : '跑完'} | ${dash(r.missedErrors)} | ${dash(r.falsePositives)} | ${r.confirmations ? `${r.confirmations.asked}/${r.confirmations.declined}` : '-'} | ${dash(r.durationMs)} | ${r.usage.inputTokens}/${r.usage.outputTokens} | ${dash(r.costUsd)} |`);
    }
    lines.push('');
    const ids = [...new Set(runs.flatMap(r => r.checks.filter(k => k.scored).map(k => k.id)))];
    const tally = (arm, id) => {
      const ran = runs.filter(r => r.arm === arm && r.status !== 'not-run');
      return { runs: ran.length, passed: ran.filter(r => r.checks.find(k => k.id === id)?.status === 'pass').length, marks: ran.map(r => ({ pass: '✓', fail: '✗', unverified: '?' })[r.checks.find(k => k.id === id)?.status] ?? '-').join('') };
    };
    lines.push(`| 检查项 | ${arms.map(a => `${a} 组（逐次）`).join(' | ')} | ${pairs(arms).map(([a, b]) => `${a} 比 ${b}`).join(' | ')} |`);
    lines.push(`|---|${arms.map(() => '---').join('|')}|${pairs(arms).map(() => '---').join('|')}|`);
    for (const id of ids) {
      const t = Object.fromEntries(arms.map(a => [a, tally(a, id)]));
      lines.push(`| ${id} | ${arms.map(a => (t[a].runs ? `${t[a].marks} ${t[a].passed}/${t[a].runs}` : '未运行')).join(' | ')} | ${pairs(arms).map(([a, b]) => compareArms(t[a], t[b], criteria.difference)).join(' | ')} |`);
    }
    lines.push('');
  }
  lines.push(`判定规则（跑之前写定）：${criteria.difference.text}`);
  return `${lines.join('\n')}\n`;
}

const pairs = arms => arms.flatMap((a, i) => arms.slice(i + 1).map(b => [a, b]));

export async function main(argv) {
  const opts = parseArgs(argv);
  const repoRoot = path.resolve(HERE, '..');
  const { criteria, sha256 } = loadCriteria(opts.criteria, repoRoot);
  if (opts.summarize) {
    const text = summarize(opts.summarize, criteria);
    fs.writeFileSync(path.join(opts.summarize, 'summary.md'), text);
    console.log(text);
    return 0;
  }
  const dirs = opts.cases.map(sel => selectCases(discoverCases(opts.casesDir), sel)).flat();
  for (const dir of dirs) if (!criteria.cases[dir]) throw new UsageError(`${dir} is not in the criteria's cases`);
  // The limits a case runs with are the ones fixed in the criteria.
  for (const dir of dirs) {
    const mod = await import(pathToFileURL(path.join(opts.casesDir, dir, criteria.cases[dir].limitsFrom)).href);
    if (JSON.stringify(mod.LIMITS) !== JSON.stringify(criteria.cases[dir].limits)) throw new UsageError(`${dir} runs with limits ${JSON.stringify(mod.LIMITS)}, the criteria say ${JSON.stringify(criteria.cases[dir].limits)}`);
  }
  if (!opts.fake && workDirty(repoRoot)) throw new UsageError('the working tree has uncommitted changes: a comparison runs on a committed tree');
  if (opts.runs < criteria.difference.minRuns) console.warn(`每组每个用例只跑 ${opts.runs} 次，少于判定规则要的 ${criteria.difference.minRuns} 次：汇总里会写「次数不够」。`);
  fs.mkdirSync(opts.record, { recursive: true });
  const hostBin = resolveHostBinary(repoRoot);
  const plugins = readPluginManifests(repoRoot);
  for (const dir of dirs) {
    for (const arm of opts.arms) {
      for (let run = 1; run <= opts.runs; run += 1) {
        const r = await runOne({ opts, repoRoot, criteria, criteriaSha256: sha256, dir, arm, run, hostBin, plugins });
        console.log(`${dir} ${arm} 组 第 ${run} 次：${r.status}${r.notRunReason ? `（${r.notRunReason}）` : ''}`);
      }
    }
  }
  const text = summarize(opts.record, criteria);
  fs.writeFileSync(path.join(opts.record, 'summary.md'), text);
  console.log(text);
  return 0;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main(process.argv.slice(2)).then(
    code => process.exit(code),
    err => {
      console.error(err instanceof UsageError ? `${err.message}\n${USAGE}` : (err?.stack ?? err));
      process.exit(2);
    },
  );
}
