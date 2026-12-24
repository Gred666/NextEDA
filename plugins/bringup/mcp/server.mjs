#!/usr/bin/env node
// MCP stdio server of the bring-up plugin (docs/上电与实测回填.md). It reads the netlist, the facts
// and the readings, and writes only into the run directory the host gives each call.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { InputError, buildChecklist, rangeText, renderChecklist } from '../lib/checklist.mjs';
import { checkReadings, evidenceOf, experienceOf, renderReport } from '../lib/readings.mjs';

export const RUN_DIR_META_KEY = 'io.nexteda/runDir';
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const MAX_INPUT_BYTES = 8 * 1024 * 1024;
const annotations = { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false };
const netlist = { type: 'string', description: 'Absolute path of the JLCEDA .enet netlist.' };
const facts = {
  type: 'string',
  description:
    'Absolute path of a JSON file with what the netlist does not say: {"ground":"GND","rails":[{"net":"+3V3","min":N,"max":N}] in power-up order,"supplyLimit":N,"tolerances":{"R1":{"percent":1,"sources":[...]}},"requirements":{"+3V3":["REQ-02"]}}. ' +
    'N is {"value":3.3} or {"formula":"3.201-25/1000"}, with "sources":[{"datasheet":sha256,"page":n,"quote":"words on that page"}]. Every number must appear in a quote. Leave out what has no source: it shows as 待定.',
};

export const TOOLS = [
  {
    name: 'bringup_checklist',
    title: 'First power-up checklist',
    description:
      'Write the first power-up checklist of a board: resistance to ground before power, supply current limit, power order, and a pass range per test point, from the netlist and the sourced facts. What cannot be derived is 待定, never guessed. Writes checklist.md and checklist.json into the run directory.',
    inputSchema: { type: 'object', required: ['netlist'], properties: { netlist, facts }, additionalProperties: false },
    annotations,
  },
  {
    name: 'bringup_check_readings',
    title: 'Compare readings with the checklist',
    description:
      'Compare readings off a prototype with the checklist of the same netlist and facts; each failure names the net, its pins, the deciding parts and the requirements. ' +
      'readings is a JSON file: {"simulated":false,"prototype":"P1","instrument":{"model":"...","serial":"...","firmware":"..."},"readings":[{"item":"V:+3V3","value":3.29,"unit":"V","statistic":"single"}]}; value may be "open" or "short" for resistance. ' +
      'Simulated readings are labelled and give no evidence. For real ones, each entry of evidence is one whole workspace_record_evidence call: pass it as is, adding only files with the project-relative readings file. It records that batch of readings with one card for the person to confirm. ' +
      'Give boardVersion once the board works: with no failing item, each entry of experience is one whole experience_write call that records the parts of this board in the experience library; pass it as is after telling the person what it says.',
    inputSchema: {
      type: 'object',
      required: ['netlist', 'readings'],
      properties: {
        netlist,
        facts,
        readings: { type: 'string', description: 'Absolute path of the readings JSON file.' },
        boardVersion: { type: 'string', description: 'Version of the board that was measured, e.g. V1.0.' },
      },
      additionalProperties: false,
    },
    annotations,
  },
];

function readInput(file, key) {
  if (typeof file !== 'string' || !path.isAbsolute(file)) throw new InputError(`${key} must be an absolute path`);
  let raw;
  try {
    const stat = fs.lstatSync(file);
    if (!stat.isFile()) throw new InputError(`${key} ${file} must be a regular file`);
    if (stat.size > MAX_INPUT_BYTES) throw new InputError(`${key} ${file} is larger than ${MAX_INPUT_BYTES} bytes`);
    raw = fs.readFileSync(file);
  } catch (err) {
    if (err instanceof InputError) throw err;
    throw new InputError(`${key} ${file}: ${err.code ?? err.message}`);
  }
  try {
    return { json: JSON.parse(raw.toString('utf8').replace(/^\uFEFF/, '')), sha256: createHash('sha256').update(raw).digest('hex') };
  } catch (err) {
    throw new InputError(`${key} ${file} is not JSON: ${err.message}`);
  }
}

function writeRun(dir, name, data, markdown) {
  if (typeof dir !== 'string' || !path.isAbsolute(dir)) throw new InputError(`no run directory in _meta["${RUN_DIR_META_KEY}"]`);
  fs.writeFileSync(path.join(dir, `${name}.json`), `${JSON.stringify(data, null, 2)}\n`, { flag: 'wx' });
  fs.writeFileSync(path.join(dir, `${name}.md`), markdown, { flag: 'wx' });
  return [`${name}.md`, `${name}.json`];
}

export function call(name, args, meta) {
  const tool = TOOLS.find(t => t.name === name);
  const unknown = Object.keys(args).filter(k => !(k in tool.inputSchema.properties));
  if (unknown.length) throw new InputError(`unknown arguments: ${unknown.join(', ')}`);
  const board = readInput(args.netlist, 'netlist');
  const list = buildChecklist(board.json, args.facts === undefined ? {} : readInput(args.facts, 'facts').json);
  list.netlistSha256 = board.sha256;
  const version = args.boardVersion;
  if (version !== undefined && !(typeof version === 'string' && version.trim() && version.length <= 100)) throw new InputError('boardVersion must name the board version');
  const runDir = meta?.[RUN_DIR_META_KEY];
  if (name === 'bringup_checklist') {
    const files = writeRun(runDir, 'checklist', list, renderChecklist(list));
    return {
      netlistSha256: board.sha256,
      supplyLimitA: list.supplyLimit?.value ?? null,
      items: list.items.map(i => ({ id: i.id, testPoint: i.testPoint, range: rangeText(i) })),
      undetermined: list.items.filter(i => i.min === null && i.max === null).map(i => i.id),
      files,
      pathsRelativeToRunDir: true,
    };
  }
  const readings = readInput(args.readings, 'readings');
  const claimed = readings.json?.netlistSha256;
  if (claimed !== undefined && claimed !== board.sha256) throw new InputError('these readings were taken against another netlist (netlistSha256 differs)');
  const report = { ...checkReadings(list, readings.json), netlistSha256: board.sha256, readingsSha256: readings.sha256 };
  const files = writeRun(runDir, 'bringup-report', report, renderReport(report));
  const reference = `${path.basename(args.readings)} sha256:${readings.sha256}`;
  return {
    simulated: report.simulated,
    verdict: report.verdict,
    counts: report.counts,
    failures: report.results
      .filter(r => r.verdict === 'fail')
      .map(({ id, net, testPoint, detail, pins, decidingParts, requirements }) => ({ id, net, testPoint, detail, pins, decidingParts, requirements })),
    evidence: evidenceOf(report, reference),
    ...(version !== undefined && experienceOf(report, board.json, version.trim(), reference)),
    files,
    pathsRelativeToRunDir: true,
  };
}

const send = msg => process.stdout.write(`${JSON.stringify(msg)}\n`);

function handle(msg) {
  const reply = result => send({ jsonrpc: '2.0', id: msg.id, result });
  const fail = (code, message) => send({ jsonrpc: '2.0', id: msg.id, error: { code, message } });
  switch (msg.method) {
    case 'initialize': {
      const asked = msg.params?.protocolVersion;
      return reply({
        protocolVersion: PROTOCOL_VERSIONS.includes(asked) ? asked : PROTOCOL_VERSIONS.at(-1),
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'nexteda-bringup', version: '0.1.0' },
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
        const out = call(name, args ?? {}, meta);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (err) {
        const text = err instanceof InputError ? err.message : `bringup failed: ${err.message || err}`;
        return reply({ content: [{ type: 'text', text }], isError: true });
      }
    }
    default:
      return fail(-32601, `method not found: ${msg.method}`);
  }
}

readline.createInterface({ input: process.stdin }).on('line', line => {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
  }
  if (!msg || typeof msg !== 'object' || msg.id === undefined || msg.id === null) return;
  handle(msg);
});
