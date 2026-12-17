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
import { format } from 'node:util';

export const RUN_DIR_META_KEY = 'io.nexteda/runDir';
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const TOP_FINDINGS = 10;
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

export const TOOLS = [
  {
    name: 'schreview_run',
    title: 'Schematic review (quick, offline netlist)',
    description:
      'Review a schematic offline from its JLCEDA .enet netlist with the official easyeda-schematic-review rules, in the deterministic quick mode (no AI step). ' +
      'Paths must be absolute and inside what the host lets this plugin read (the project, normally a host workcopy). ' +
      'Writes findings.final.json, report.json, report.html and lint.json into the host run directory and returns a summary: finding counts per severity, skipped rules and the first P0/P1 findings. ' +
      'The host links the written files. A passing rule does not mean the board works.',
    inputSchema: {
      type: 'object',
      required: ['netlist'],
      properties: {
        netlist: { type: 'string', description: 'Absolute path of the .enet netlist.' },
        bom: { type: 'string', description: 'Absolute path of a BOM CSV (UTF-8, UTF-16LE or GBK). Without it R026 is skipped.' },
        drc: { type: 'string', description: 'Absolute path of a JLCEDA DRC JSON. Without it R005 is skipped.' },
        scope: { type: 'string', description: 'Limit the review: page:P1, net:VCC, designator:U1 or category:power.' },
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

/** An optional input file: an absolute path this process may read. */
function inputFile(args, key) {
  const file = args[key];
  if (file === undefined) return null;
  if (typeof file !== 'string' || !path.isAbsolute(file)) {
    throw new ToolError(`${key} must be an absolute path`);
  }
  let stat;
  try {
    stat = fs.statSync(file);
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`${key} ${file} is outside what this plugin may read (the project and its own directory)`);
    }
    throw new ToolError(`${key} ${file}: ${err.code || err.message}`);
  }
  if (!stat.isFile()) throw new ToolError(`${key} ${file} is not a file`);
  return file;
}

async function schreviewRun(args, meta) {
  const known = new Set(Object.keys(TOOLS[0].inputSchema.properties));
  const unknown = Object.keys(args).filter(k => !known.has(k));
  if (unknown.length) throw new ToolError(`unknown arguments: ${unknown.join(', ')}`);
  const netlist = inputFile(args, 'netlist');
  if (!netlist) throw new ToolError('netlist is required');
  const runDir = runDirOf(meta);
  const argv = ['--netlist', netlist, '--mode', 'quick', '--out', runDir];
  for (const key of ['bom', 'drc']) {
    const file = inputFile(args, key);
    if (file) argv.push(`--${key}`, file);
  }
  for (const key of ['scope', 'lang']) {
    if (args[key] === undefined) continue;
    if (typeof args[key] !== 'string') throw new ToolError(`${key} must be a string`);
    if (key === 'lang' && !['zh', 'en'].includes(args.lang)) throw new ToolError('lang must be zh or en');
    argv.push(`--${key}`, args[key]);
  }
  const exitCode = await commandRun(normalizeOpts(argv), createLogger());
  const final = JSON.parse(fs.readFileSync(path.join(runDir, 'findings.final.json'), 'utf8'));
  const counts = { P0: 0, P1: 0, P2: 0, P3: 0 };
  for (const f of final.findings) counts[f.severity] = (counts[f.severity] || 0) + 1;
  const top = final.findings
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
    }));
  return {
    engineVersion: final.skillVersion,
    mode: final.mode,
    stats: final.stats,
    counts,
    findings: final.findings.length,
    openQuestions: final.openQuestions.length,
    skippedRules: final.coverage?.skippedRules ?? [],
    warnings: final.warnings ?? [],
    top,
    exitCode,
    files: fs.readdirSync(runDir).sort(),
    pathsRelativeToRunDir: true,
    notice: PASS_NOTICE,
  };
}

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
      if (name !== 'schreview_run') return fail(-32602, `unknown tool ${JSON.stringify(name)}`);
      try {
        const out = await schreviewRun(args ?? {}, meta);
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
