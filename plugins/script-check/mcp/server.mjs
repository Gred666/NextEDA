#!/usr/bin/env node
// MCP stdio server that runs a check the caller wrote (docs/证据链.md). It opens only the files
// named in the call and writes only into the run directory the host gives each call.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { InputError, LIMITS, runScript } from '../lib/run.mjs';

const RUN_DIR_META_KEY = 'io.nexteda/runDir';
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const MAX_FILE_BYTES = 64 * 1024 * 1024;

export const TOOLS = [
  {
    name: 'script_check',
    title: 'Run a check you wrote',
    description:
      'Run a check you wrote as JavaScript, over project files, where no other tool checks what you need. The host keeps the script, the files it opened and what came out, so the conclusion can be recorded with source "tool" and this run; people see that the check is your own. ' +
      'In the script: `files` (the paths given); text(file, encoding?), json(file) and bytes(file) open one; print(...) writes to the output; check(name, holds, detail) records one thing that has to hold, with holds true or false. ' +
      'There is no import, network, timer or other file. Every file named in `files` must be opened, and at least one check made, or the call fails. Compute from the files: a check that is true whatever they hold shows nothing.',
    inputSchema: {
      type: 'object',
      required: ['script', 'files'],
      properties: {
        script: { type: 'string', minLength: 1, maxLength: LIMITS.script, description: 'JavaScript source, run once from top to bottom.' },
        files: {
          type: 'array',
          minItems: 1,
          maxItems: LIMITS.files,
          uniqueItems: true,
          items: { type: 'string' },
          description: 'Absolute paths of the files the check reads, or nexteda://run/... links to files of earlier runs. Files, not folders.',
        },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: true, openWorldHint: false },
  },
];

function readable(file) {
  if (typeof file !== 'string' || !path.isAbsolute(file)) throw new InputError(`files: ${JSON.stringify(file)} must be an absolute path`);
  let stat;
  try {
    stat = fs.lstatSync(file);
  } catch (err) {
    throw new InputError(`files: ${file}: ${err.code ?? err.message}`);
  }
  if (stat.isDirectory()) throw new InputError(`files: ${file} is a folder; name the files in it that the check reads`);
  if (!stat.isFile()) throw new InputError(`files: ${file} is not a regular file`);
  if (stat.size > MAX_FILE_BYTES) throw new InputError(`files: ${file} is larger than ${MAX_FILE_BYTES / 1024 / 1024} MB`);
}

export async function call(args, meta) {
  const unknown = Object.keys(args).filter(k => k !== 'script' && k !== 'files');
  if (unknown.length) throw new InputError(`unknown arguments: ${unknown.join(', ')}`);
  const { script, files } = args;
  if (typeof script !== 'string' || !script.trim()) throw new InputError('script must hold the JavaScript to run');
  if (Buffer.byteLength(script) > LIMITS.script) throw new InputError(`script is larger than ${LIMITS.script / 1024} KB`);
  if (!Array.isArray(files) || files.length === 0 || files.length > LIMITS.files) throw new InputError(`files must name 1 to ${LIMITS.files} files`);
  if (new Set(files).size !== files.length) throw new InputError('files names a file twice');
  files.forEach(readable);
  const runDir = meta?.[RUN_DIR_META_KEY];
  if (typeof runDir !== 'string' || !path.isAbsolute(runDir)) throw new InputError(`no run directory in _meta["${RUN_DIR_META_KEY}"]`);
  // Kept even when the script fails: what was run is part of what happened.
  fs.writeFileSync(path.join(runDir, 'check.js'), script, { flag: 'wx' });
  const { checks, output } = await runScript(script, files, file => fs.readFileSync(file));
  const written = ['check.js'];
  if (output) {
    fs.writeFileSync(path.join(runDir, 'output.txt'), output, { flag: 'wx' });
    written.push('output.txt');
  }
  const against = checks.filter(c => !c.holds);
  return {
    verdict: against.length ? 'fail' : 'pass',
    counts: { checked: checks.length, failed: against.length },
    checks,
    output: output.slice(-4000),
    // What the host holds against a "pass" from this run.
    evidence: against.map(c => ({ subject: c.name, verdict: 'fail', detail: c.detail ?? '' })),
    files: written,
    pathsRelativeToRunDir: true,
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
        serverInfo: { name: 'nexteda-script-check', version: '0.1.0' },
      });
    }
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools: TOOLS });
    case 'tools/call': {
      const { name, arguments: args, _meta: meta } = msg.params ?? {};
      if (!TOOLS.some(t => t.name === name)) return fail(-32602, `unknown tool ${JSON.stringify(name)}`);
      try {
        const out = await call(args ?? {}, meta);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (err) {
        const text = err instanceof InputError ? err.message : `script_check failed: ${err.message || err}`;
        return reply({ content: [{ type: 'text', text }], isError: true });
      }
    }
    default:
      return fail(-32601, `method not found: ${msg.method}`);
  }
}

let last = Promise.resolve();
readline.createInterface({ input: process.stdin }).on('line', line => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
  }
  if (!msg || typeof msg !== 'object' || msg.id === undefined || msg.id === null) return;
  last = last.then(() => handle(msg));
});
