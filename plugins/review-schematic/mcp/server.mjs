#!/usr/bin/env node
// NextEDA MCP entry for the review engine (not an upstream file; see PATCHES.md).
//
// A zero-dependency MCP stdio server: newline-delimited JSON-RPC 2.0 on stdin/stdout. The NextEDA
// host starts it as `node --permission` with read access to this plugin and the project, and read and
// write access to the plugin's own run directories only (docs/进程插件宿主.md). Every tools/call gets
// a fresh, empty run directory in `_meta["io.nexteda/runDir"]`; the engine writes only there and the
// host links the files back to the caller.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { format } from 'node:util';
import { engineMode, rulesNotRun } from './rules.mjs';

export const RUN_DIR_META_KEY = 'io.nexteda/runDir';
/** Written into every run directory this server fills; a later call continues only from a run that has it. */
export const RUN_RECORD = 'nexteda-run.json';
/** The host's run id (crates/host/src/runs.rs `new_run_id`): 13 digits of milliseconds, '-', 8 hex digits. */
export const RUN_ID_PATTERN = /^[0-9]{13}-[0-9a-f]{8}$/;
const AI_MODES = ['standard', 'strict'];
const MODES = ['rules', 'quick', ...AI_MODES];
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const TOP_FINDINGS = 10;
/** What the engine takes as arguments, and what it looks for in the run directory under the same name. */
const EXPORT_ARGS = { netlist: 'board.enet', bom: 'bom.csv', drc: 'drc.json' };
const EXPORT_COPIES = ['pins.json', 'wiring.json', 'geometry.json'];
const PAGE_DRAWING = /^page-[0-9]+\.svg$/;
const PASS_NOTICE =
  'A passing rule only means that no known pattern fired on the netlist; it does not mean the assembled board works.';

// stdout carries the protocol, so whatever the engine prints goes to stderr.
const toStderr = (...args) => process.stderr.write(`${format(...args)}\n`);
console.log = toStderr;
console.info = toStderr;
console.debug = toStderr;
globalThis.__nextedaReviewEmbedded = true;
const { commandRun, normalizeOpts } = await import('../scripts/review.mjs');
const { createLogger, skillVersion } = await import('../scripts/lib/util.mjs');
const { validateEvidence } = await import('../scripts/merge-findings.mjs');
const { findingDependsOn } = await import('./depends.mjs');
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/** What a run was made with: a later call refuses to continue from another engine or patch set. */
function engineIdentity() {
  let contentSha256 = null;
  try {
    contentSha256 = JSON.parse(fs.readFileSync(path.join(ROOT, 'nexteda-plugin.json'), 'utf8')).contentSha256 ?? null;
  } catch {
    // An unpackaged checkout has no hash; the engine version still has to match.
  }
  return { engineVersion: skillVersion(), contentSha256 };
}

export const TOOLS = [
  {
    name: 'schreview_run',
    title: 'Schematic review (offline)',
    description:
      'Review a schematic offline with the official easyeda-schematic-review rules. ' +
      'Give exportDir, the folder jlceda_export_schematic wrote: then no-connect marks and names that lead nowhere are judged and the report shows each finding on the drawing. ' +
      'With only a .enet netlist, give netlist instead (plus bom and drc if you have them). ' +
      'Paths must be absolute and inside what the host lets this plugin read (the project, normally a host workcopy); a nexteda://run/ link from an earlier tool result works as a path. ' +
      'mode rules (default) runs every deterministic rule of the standard set without a model and writes findings.final.json, report.json, report.html and lint.json into the host run directory; ' +
      'it returns finding counts per severity, omitted (only when the report leaves something out for length: how many P2/P3 findings, by rule, and how many open questions; the files in allIn have them all), the first P0/P1 findings, skippedRules (rules that lacked an input such as the BOM, the DRC result or the wiring) and rulesNotRun (rules this mode leaves out). ' +
      'mode quick is a small subset of the rules (rulesNotRun lists the rest), for a first look only. ' +
      'mode standard or strict runs the rules, returns their first P0/P1 findings at once, writes review packets and stops: read each one to its end with read_run_file (in another client, resources/read), at this run\'s link plus packets[].file, that is nexteda://run/<plugin>/<runId>/packets/<fileKey>.json. ' +
      'Then call schreview_merge with this runId and your findings. ' +
      'The host links the written files. A passing rule does not mean the board works.',
    inputSchema: {
      type: 'object',
      properties: {
        exportDir: { type: 'string', description: 'The folder jlceda_export_schematic wrote: an absolute path, or the nexteda://run/ link of a file in it without the file name (nexteda://run/nexteda_eda_jlceda/<runId>/<outputDir>). Brings the netlist, the BOM and the DRC result, so leave those out.' },
        netlist: { type: 'string', description: 'Absolute path of the .enet netlist, when there is no exportDir. R064 and R065 are then skipped.' },
        bom: { type: 'string', description: 'Absolute path of a BOM CSV (UTF-8, UTF-16LE or GBK). Without it R026 is skipped.' },
        drc: { type: 'string', description: 'Absolute path of a JLCEDA DRC JSON. Without it R005 is skipped.' },
        scope: { type: 'string', description: 'Limit the review: page:P1, net:VCC, designator:U1 or category:power.' },
        lang: { type: 'string', enum: ['zh', 'en'], description: 'Report language (default zh).' },
        mode: {
          type: 'string',
          enum: MODES,
          description: 'rules (default): all standard rules, no model. quick: a subset of the rules. standard / strict: rules plus review packets for a model; finish with schreview_merge.',
        },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'schreview_merge',
    title: 'Schematic review: merge model findings into a standard / strict run',
    description:
      'Finish a standard or strict review started by schreview_run. previousRunId is the runId it returned. ' +
      'The plugin copies that run into this call\'s run directory, adds your findings per packet, merges them with the rule findings and writes the report. ' +
      'Findings without evidence (pin, net, component or DRC references that exist in the netlist) are not kept as findings: ' +
      'a P0 or P1 becomes an open question for the user to check (aiQuestioned), anything else is rejected and counted (aiRejected). ' +
      'Fails if the earlier run is gone (the host keeps the last 20 runs per plugin): run schreview_run again.',
    inputSchema: {
      type: 'object',
      required: ['previousRunId', 'packets'],
      properties: {
        previousRunId: { type: 'string', pattern: RUN_ID_PATTERN.source, description: 'runId returned by schreview_run in standard / strict mode.' },
        packets: {
          type: 'array',
          description: 'One entry per packet you reviewed or could not review.',
          items: {
            type: 'object',
            required: ['fileKey', 'status'],
            properties: {
              fileKey: { type: 'string', description: 'fileKey from the packet list.' },
              status: { type: 'string', enum: ['done', 'failed'] },
              findings: { type: 'array', items: { type: 'object' }, description: 'Findings in the upstream AI finding format (see the packet).' },
              openQuestions: { type: 'array', items: { type: 'object' } },
            },
            additionalProperties: false,
          },
        },
        lang: { type: 'string', enum: ['zh', 'en'], description: 'Report language (default zh).' },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
];

class ToolError extends Error {}

/** The host run directory: absolute, an existing real directory, and still empty. */
function runDirOf(meta) {
  const dir = meta?.[RUN_DIR_META_KEY];
  if (typeof dir !== 'string' || !dir) {
    throw new ToolError(`no run directory: the NextEDA host passes one in _meta["${RUN_DIR_META_KEY}"]`);
  }
  if (!path.isAbsolute(dir)) throw new ToolError(`run directory ${dir} is not an absolute path`);
  let stat;
  try {
    stat = fs.lstatSync(dir);
  } catch (err) {
    throw new ToolError(`run directory ${dir}: ${err.code || err.message}`);
  }
  if (!stat.isDirectory()) throw new ToolError(`run directory ${dir} is not a directory`);
  if (fs.readdirSync(dir).length) throw new ToolError(`run directory ${dir} is not empty`);
  return dir;
}

/** An optional input: an absolute path this process may read, and what is there. */
function inputPath(args, key) {
  const file = args[key];
  if (file === undefined) return null;
  if (typeof file !== 'string' || !path.isAbsolute(file)) {
    throw new ToolError(`${key} must be an absolute path or the nexteda://run/ link an earlier tool result gave`);
  }
  try {
    return { file, stat: fs.statSync(file) };
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`${key} ${file} is outside what this plugin may read (the project and its own directory)`);
    }
    throw new ToolError(`${key} ${file}: ${err.code || err.message}`);
  }
}

function inputFile(args, key) {
  const input = inputPath(args, key);
  if (input && !input.stat.isFile()) throw new ToolError(`${key} ${input.file} is not a file`);
  return input?.file ?? null;
}

/**
 * The folder jlceda_export_schematic wrote, as the engine's inputs and the files it finds in its run directory.
 * It is taken whole: with a file missing, the rules that need it would be left out of a review that looks complete.
 */
function exportFolder(args) {
  const input = inputPath(args, 'exportDir');
  if (!input) return null;
  const twice = Object.keys(EXPORT_ARGS).filter(k => args[k] !== undefined);
  if (twice.length) throw new ToolError(`exportDir already brings the netlist, the BOM and the DRC result; leave out ${twice.join(', ')}`);
  if (!input.stat.isDirectory()) throw new ToolError(`exportDir ${input.file} is not a folder`);
  const dir = input.file;
  const missing = names => names.filter(name => !fs.lstatSync(path.join(dir, name), { throwIfNoEntry: false })?.isFile());
  const refuse = names => {
    if (names.length) throw new ToolError(`exportDir ${dir} is not a complete jlceda_export_schematic folder: ${names.join(', ')} missing; export the schematic again`);
  };
  refuse(missing([...Object.values(EXPORT_ARGS), ...EXPORT_COPIES]));
  let drawings;
  try {
    drawings = Object.values(JSON.parse(fs.readFileSync(path.join(dir, 'geometry.json'), 'utf8')).pages).map(p => p.svgPath);
  } catch (err) {
    throw new ToolError(`exportDir ${dir}: geometry.json is not readable (${err.message}); export the schematic again`);
  }
  const strange = drawings.filter(name => !PAGE_DRAWING.test(name));
  if (strange.length) throw new ToolError(`exportDir ${dir}: geometry.json names a drawing ${JSON.stringify(strange[0])} outside the folder's own page-N.svg files`);
  refuse(missing(drawings));
  return {
    args: Object.fromEntries(Object.entries(EXPORT_ARGS).map(([key, name]) => [key, path.join(dir, name)])),
    copies: [...EXPORT_COPIES, ...drawings].map(name => ({ from: path.join(dir, name), name })),
  };
}

function rejectUnknown(tool, args) {
  const known = new Set(Object.keys(tool.inputSchema.properties));
  const unknown = Object.keys(args).filter(k => !known.has(k));
  if (unknown.length) throw new ToolError(`unknown arguments: ${unknown.join(', ')}`);
}

function writeRunRecord(runDir, record) {
  fs.writeFileSync(path.join(runDir, RUN_RECORD), `${JSON.stringify({ schema: 1, ...engineIdentity(), ...record }, null, 2)}\n`);
}

function readModel(runDir) {
  try {
    return JSON.parse(fs.readFileSync(path.join(runDir, 'model.json'), 'utf8'));
  } catch {
    return null;
  }
}

/**
 * Evidence to record from a run: one `fail` per listed P0/P1 finding that names its objects, and
 * the review as a whole with no `dependsOn`. A clean review covers parts added later too, which no
 * list of today's objects can name, so it is judged by whole files.
 */
function suggestedEvidence(top, mode) {
  const findings = top
    .filter(f => f.dependsOn)
    .map(f => ({
      subject: f.title,
      verdict: 'fail',
      reference: `schreview ${f.ruleId} ${f.findingKey}`,
      dependsOn: f.dependsOn,
    }));
  return [...findings, { reference: `schreview_run mode=${mode}` }];
}

/** The first P0/P1 findings, in the engine's order, in the shape the tools return. */
function topFindings(findings, model) {
  return findings
    .filter(f => f.severity === 'P0' || f.severity === 'P1')
    .slice(0, TOP_FINDINGS)
    .map(f => ({
      id: f.id,
      findingKey: f.findingKey,
      ruleId: f.ruleId,
      severity: f.severity,
      confidence: f.confidence,
      title: f.title,
      observation: f.observation,
      suggestion: f.suggestion,
      designators: f.location?.designators ?? [],
      nets: f.location?.nets ?? [],
      ...(findingDependsOn(f, model) ? { dependsOn: findingDependsOn(f, model) } : {}),
    }));
}

/**
 * What the report leaves out: the engine shows 30 findings and 15 questions, and drops P2 and P3 only. Nothing
 * when it shows everything.
 */
function omittedFrom(coverage) {
  const findings = coverage?.omittedFindings ?? 0;
  const openQuestions = coverage?.omittedQuestions ?? 0;
  if (!findings && !openQuestions) return {};
  // What the packets asked is only in ai/.
  const allIn = coverage.packetsReviewed?.length ? ['lint.json', 'ai/'] : ['lint.json'];
  return { omitted: { findings, byRule: coverage.omittedByRule, openQuestions, allIn } };
}

/** Counts, top P0/P1 findings and files of a finished run directory. */
function summarize(runDir, exitCode, mode) {
  const final = JSON.parse(fs.readFileSync(path.join(runDir, 'findings.final.json'), 'utf8'));
  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of final.findings) counts[f.severity] = (counts[f.severity] || 0) + 1;
  const top = topFindings(final.findings, readModel(runDir));
  return {
    engineVersion: final.skillVersion,
    mode: mode ?? final.mode,
    stats: final.stats,
    counts,
    findings: final.findings.length,
    openQuestions: final.openQuestions.length,
    ...omittedFrom(final.coverage),
    skippedRules: final.coverage?.skippedRules ?? [],
    ...(mode ? { rulesNotRun: rulesNotRun(mode) } : {}),
    warnings: final.warnings ?? [],
    top,
    evidence: suggestedEvidence(top, mode ?? final.mode),
    exitCode,
    files: fs.readdirSync(runDir, { recursive: true }).map(f => String(f).split(path.sep).join('/')).sort(),
    pathsRelativeToRunDir: true,
    notice: PASS_NOTICE,
  };
}

async function schreviewRun(args, meta) {
  rejectUnknown(TOOLS[0], args);
  const exported = exportFolder(args);
  const files = exported?.args ?? { netlist: inputFile(args, 'netlist'), bom: inputFile(args, 'bom'), drc: inputFile(args, 'drc') };
  if (!files.netlist) throw new ToolError('give exportDir (the folder jlceda_export_schematic wrote) or netlist');
  const mode = args.mode ?? 'rules';
  if (!MODES.includes(mode)) throw new ToolError('mode must be rules, quick, standard or strict');
  const runDir = runDirOf(meta);
  const argv = ['--mode', engineMode(mode), '--out', runDir];
  if (mode === 'rules') argv.push('--no-ai');
  for (const [key, file] of Object.entries(files)) if (file) argv.push(`--${key}`, file);
  for (const key of ['scope', 'lang']) {
    if (args[key] === undefined) continue;
    if (typeof args[key] !== 'string') throw new ToolError(`${key} must be a string`);
    if (key === 'lang' && !['zh', 'en'].includes(args.lang)) throw new ToolError('lang must be zh or en');
    argv.push(`--${key}`, args[key]);
  }
  for (const { from, name } of exported?.copies ?? []) fs.copyFileSync(from, path.join(runDir, name), fs.constants.COPYFILE_EXCL);
  const exitCode = await commandRun(normalizeOpts(argv), createLogger());
  if (!AI_MODES.includes(mode)) {
    writeRunRecord(runDir, { mode, status: 'done' });
    return summarize(runDir, exitCode, mode);
  }
  writeRunRecord(runDir, { mode, status: 'awaiting_ai' });
  const manifest = JSON.parse(fs.readFileSync(path.join(runDir, 'packets', 'manifest.json'), 'utf8'));
  const lint = JSON.parse(fs.readFileSync(path.join(runDir, 'lint.json'), 'utf8'));
  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of lint.findings ?? []) counts[f.severity] = (counts[f.severity] || 0) + 1;
  const ruleTop = topFindings(lint.findings ?? [], readModel(runDir));
  return {
    engineVersion: skillVersion(),
    mode,
    status: 'awaiting_ai',
    runId: path.basename(runDir),
    ruleCounts: counts,
    // What the rules found is already certain: shown now, not only after the model's merge (which may never come).
    ruleTop,
    // The rule findings stand on their own; the review as a whole is not finished yet.
    evidence: suggestedEvidence(ruleTop, mode).filter(e => e.dependsOn),
    skippedRules: lint.coverage?.skippedRules ?? [],
    rulesNotRun: rulesNotRun(mode),
    packets: manifest.packets.map(p => ({
      fileKey: p.fileKey,
      packetId: p.packet_id,
      tier: p.tier,
      subject: p.subject,
      estimatedTokens: p.estimated_tokens,
      file: `packets/${p.fileKey}.json`,
    })),
    next: 'Read each packet to its end with read_run_file: its uri is this run\'s link, nexteda://run/<plugin>/<runId>/, followed by packets[].file. Then call schreview_merge with previousRunId set to runId and one entry per packet; a packet you could not read is status failed.',
    files: fs.readdirSync(runDir, { recursive: true }).map(f => String(f).split(path.sep).join('/')).sort(),
    pathsRelativeToRunDir: true,
    notice: PASS_NOTICE,
  };
}

/**
 * The run that schreview_run left awaiting the model, next to this call's run directory: same parent,
 * named by the host's run id. Every entry in it is checked before anything is copied (no links, nothing
 * but files and directories), so a refused call writes nothing.
 */
function previousRun(runDir, runId) {
  if (typeof runId !== 'string' || !RUN_ID_PATTERN.test(runId)) {
    throw new ToolError('previousRunId must be the runId schreview_run returned (13 digits, "-", 8 hex digits)');
  }
  const dir = path.join(path.dirname(runDir), runId);
  let stat;
  try {
    stat = fs.lstatSync(dir);
  } catch (err) {
    if (err.code === 'ENOENT') {
      throw new ToolError(`run ${runId} no longer exists (the host keeps only the latest runs of each plugin); call schreview_run again`);
    }
    throw new ToolError(`run ${runId}: ${err.code || err.message}`);
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) throw new ToolError(`run ${runId} is not a run directory`);
  const entries = [];
  const walk = rel => {
    for (const name of fs.readdirSync(path.join(dir, rel)).sort()) {
      const sub = rel ? path.join(rel, name) : name;
      const st = fs.lstatSync(path.join(dir, sub));
      if (st.isSymbolicLink()) throw new ToolError(`run ${runId} contains a link (${sub.split(path.sep).join('/')}); not continuing from it`);
      if (st.isDirectory()) {
        entries.push({ rel: sub, dir: true });
        walk(sub);
      } else if (st.isFile()) entries.push({ rel: sub, dir: false });
      else throw new ToolError(`run ${runId} contains ${sub.split(path.sep).join('/')}, which is not a file`);
    }
  };
  walk('');
  const recordEntry = entries.find(e => e.rel === RUN_RECORD && !e.dir);
  if (!recordEntry) throw new ToolError(`run ${runId} was not started by schreview_run`);
  let record;
  try {
    record = JSON.parse(fs.readFileSync(path.join(dir, RUN_RECORD), 'utf8'));
  } catch (err) {
    throw new ToolError(`run ${runId}: unreadable ${RUN_RECORD} (${err.message})`);
  }
  if (!AI_MODES.includes(record.mode) || record.status !== 'awaiting_ai') {
    throw new ToolError(`run ${runId} is a ${record.mode ?? 'unknown'} run with status ${record.status ?? 'unknown'}; only a standard or strict run awaiting the model can be merged`);
  }
  const now = engineIdentity();
  if (record.engineVersion !== now.engineVersion || record.contentSha256 !== now.contentSha256) {
    throw new ToolError(
      `run ${runId} was made by engine ${record.engineVersion} (plugin ${String(record.contentSha256).slice(0, 12)}), ` +
        `this is ${now.engineVersion} (plugin ${String(now.contentSha256).slice(0, 12)}); call schreview_run again`,
    );
  }
  return { dir, entries, record };
}

/** P0 and P1 are the levels a reader acts on first, so an unbacked one is asked about rather than dropped. */
const QUESTIONED_SEVERITIES = new Set(['P0', 'P1']);

const uniqueStrings = values => [...new Set(values.filter(v => typeof v === 'string' && v))];
const listOf = value => (Array.isArray(value) ? value : []);

/**
 * The engine puts questions carrying this field first, P0 before P1 (patch 0009), so its cut to 15 never drops
 * them for lower-stakes rule questions. Only this wrapper sets it: a packet's own questions lose it.
 */
const UNBACKED = 'unbackedSeverity';

/**
 * Design 3.5: the engine rejects a model finding whose evidence the netlist does not back. A rejected P0 / P1
 * must not vanish into a count, so it goes to the packet's open questions instead, with the reason; lower
 * levels still go to the engine, which rejects and counts them. Uses the engine's own evidence check, so the
 * two can never disagree about which findings are backed.
 */
function questionUnbacked(fileKey, findings, model, lang) {
  const kept = [];
  const questions = [];
  const questioned = [];
  for (const raw of findings) {
    const severity = raw.severity || 'P2';
    const errors = validateEvidence({ ...raw, evidence: raw.evidence || [] }, model);
    if (!errors.length || !QUESTIONED_SEVERITIES.has(severity)) {
      kept.push(raw);
      continue;
    }
    const reason = errors.join('; ');
    const title = String(raw.title || raw.observation || raw.id || (lang === 'en' ? 'untitled finding' : '未命名的发现'));
    const related = uniqueStrings([
      ...listOf(raw.location?.designators),
      ...listOf(raw.location?.nets),
      ...listOf(raw.evidence).flatMap(e => [e?.designator, e?.net]),
    ]);
    // The engine drops a question whose text it has seen, so the parts named go into the text: the same title on
    // two parts is two concerns.
    questions.push(
      lang === 'en'
        ? {
            question: `The model reported "${title}" (${severity}${related.length ? `, on ${related.join(', ')}` : ''}), but its evidence does not match the netlist. Please check it against the schematic.`,
            related,
            why: `Not listed as a finding because the evidence did not check out: ${reason}`,
            [UNBACKED]: severity,
          }
        : {
            question: `模型认为「${title}」（${severity}${related.length ? `，涉及 ${related.join('、')}` : ''}），但它给的证据在网表里对不上，请对照原理图确认。`,
            related,
            why: `证据核对不上，没有列为发现：${reason}`,
            [UNBACKED]: severity,
          },
    );
    questioned.push({ fileKey, id: raw.id ?? null, severity, title, reason });
  }
  return { kept, questions, questioned };
}

async function schreviewMerge(args, meta) {
  rejectUnknown(TOOLS[1], args);
  if (!Array.isArray(args.packets)) throw new ToolError('packets must be an array');
  if (args.lang !== undefined && !['zh', 'en'].includes(args.lang)) throw new ToolError('lang must be zh or en');
  const runDir = runDirOf(meta);
  const previous = previousRun(runDir, args.previousRunId);
  const manifest = JSON.parse(fs.readFileSync(path.join(previous.dir, 'packets', 'manifest.json'), 'utf8'));
  const known = new Set(manifest.packets.map(p => p.fileKey));
  const seen = new Set();
  for (const entry of args.packets) {
    const extra = Object.keys(entry ?? {}).filter(k => !['fileKey', 'status', 'findings', 'openQuestions'].includes(k));
    if (extra.length) throw new ToolError(`unknown packet fields: ${extra.join(', ')}`);
    if (!known.has(entry.fileKey)) throw new ToolError(`unknown packet ${JSON.stringify(entry.fileKey)}; the run has ${[...known].join(', ')}`);
    if (seen.has(entry.fileKey)) throw new ToolError(`packet ${entry.fileKey} is listed twice`);
    seen.add(entry.fileKey);
    if (!['done', 'failed'].includes(entry.status)) throw new ToolError(`packet ${entry.fileKey}: status must be done or failed`);
    for (const key of ['findings', 'openQuestions']) {
      if (entry[key] !== undefined && (!Array.isArray(entry[key]) || entry[key].some(x => !x || typeof x !== 'object' || Array.isArray(x)))) {
        throw new ToolError(`packet ${entry.fileKey}: ${key} must be an array of objects`);
      }
    }
  }

  // Copy, never reference: every run directory stays complete when the host removes older ones.
  for (const { rel, dir } of previous.entries) {
    const target = path.join(runDir, rel);
    if (dir) fs.mkdirSync(target, { recursive: true });
    else fs.copyFileSync(path.join(previous.dir, rel), target, fs.constants.COPYFILE_EXCL);
  }
  fs.mkdirSync(path.join(runDir, 'ai'), { recursive: true });
  const progressFile = path.join(runDir, 'progress.json');
  const progress = fs.existsSync(progressFile) ? JSON.parse(fs.readFileSync(progressFile, 'utf8')) : {};
  const model = JSON.parse(fs.readFileSync(path.join(runDir, 'model.json'), 'utf8'));
  const aiQuestioned = [];
  for (const entry of args.packets) {
    if (entry.status === 'done') {
      const split = questionUnbacked(entry.fileKey, entry.findings ?? [], model, args.lang === 'en' ? 'en' : 'zh');
      aiQuestioned.push(...split.questioned);
      // Ahead of the packet's own questions; the engine also puts them ahead of the rules' (patch 0009).
      const own = (entry.openQuestions ?? []).map(({ [UNBACKED]: _, ...q }) => q);
      const body = { findings: split.kept, open_questions: [...split.questions, ...own] };
      fs.writeFileSync(path.join(runDir, 'ai', `findings.ai.${entry.fileKey}.json`), `${JSON.stringify(body, null, 2)}\n`);
    }
    progress[entry.fileKey] = { status: entry.status, at: new Date().toISOString() };
  }
  fs.writeFileSync(progressFile, `${JSON.stringify(progress, null, 2)}\n`);

  const argv = ['--resume', '--out', runDir];
  if (args.lang) argv.push('--lang', args.lang);
  const exitCode = await commandRun(normalizeOpts(argv), createLogger());
  writeRunRecord(runDir, { mode: previous.record.mode, status: 'done', previousRunId: args.previousRunId });
  const final = JSON.parse(fs.readFileSync(path.join(runDir, 'findings.final.json'), 'utf8'));
  return {
    ...summarize(runDir, exitCode, previous.record.mode),
    previousRunId: args.previousRunId,
    aiAccepted: final.findings.filter(f => f.source === 'ai').length,
    aiRejected: final.coverage?.aiRejected ?? [],
    aiQuestioned,
    packetsReviewed: final.coverage?.packetsReviewed ?? [],
    packetsFailed: final.coverage?.packetsFailed ?? [],
    packetsSkipped: final.coverage?.packetsSkipped ?? [],
    partial: final.coverage?.partial ?? false,
  };
}

const HANDLERS = { schreview_run: schreviewRun, schreview_merge: schreviewMerge };

const send = msg => process.stdout.write(`${JSON.stringify(msg)}\n`);

async function handle(msg) {
  const reply = result => send({ jsonrpc: '2.0', id: msg.id, result });
  const fail = (code, message) => send({ jsonrpc: '2.0', id: msg.id, error: { code, message } });
  switch (msg.method) {
    case 'initialize': {
      const asked = msg.params?.protocolVersion;
      return reply({
        protocolVersion: PROTOCOL_VERSIONS.includes(asked) ? asked : PROTOCOL_VERSIONS.at(-1),
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'nexteda-review-schematic', version: skillVersion() },
      });
    }
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools: TOOLS });
    case 'tools/call': {
      const { name, arguments: args = {}, _meta: meta } = msg.params ?? {};
      if (typeof name !== 'string' || !Object.hasOwn(HANDLERS, name)) return fail(-32602, `unknown tool ${JSON.stringify(name)}`);
      const tool = HANDLERS[name];
      try {
        const out = await tool(args ?? {}, meta);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (err) {
        const text = err instanceof ToolError ? err.message : `review failed: ${err.message || err}`;
        return reply({ content: [{ type: 'text', text }], isError: true });
      }
    }
    default:
      return fail(-32601, `method not found: ${msg.method}`);
  }
}

// One call at a time: a review takes well under a second, and the engine keeps per-run state on disk.
let queue = Promise.resolve();
readline.createInterface({ input: process.stdin }).on('line', line => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
    return;
  }
  // Notifications (initialized, cancelled) need no answer; calls finish too fast to cancel.
  if (msg.id === undefined || msg.id === null) return;
  queue = queue.then(() => handle(msg)).catch(err => toStderr(err));
});
