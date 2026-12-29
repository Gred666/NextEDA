#!/usr/bin/env node
// NextEDA MCP stdio server for controlled impedance & return-path checking (plugins/impedance-check).
// Zero-dependency newline-delimited JSON-RPC 2.0 running under `node --permission`.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { format } from 'node:util';

export const RUN_DIR_META_KEY = 'io.nexteda/runDir';
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];

const toStderr = (...args) => process.stderr.write(`${format(...args)}\n`);
console.log = toStderr;
console.info = toStderr;
console.debug = toStderr;

const { solveImpedance, synthesizeWidth } = await import('../lib/solver.mjs');
const { checkBoard, suggestedEvidence, observationsFromBoardCheck } = await import('../lib/board-check.mjs');
const { writeSolveReports, writeBoardReports } = await import('../lib/report.mjs');

export const TOOLS = [
  {
    name: 'imp_solve',
    title: 'Solve or synthesize PCB controlled impedance (2D FVM)',
    description:
      'Compute characteristic impedance (or synthesize trace width for a target impedance) using a half-domain graded-mesh 2D FVM Laplace solver ' +
      'with trapezoidal copper etch and conformal solder mask modeling on JLCPCB 4-layer pressed stackups (JLC04161H-3313/2116/7628) or a custom stackup. ' +
      'Writes impedance-table.json and impedance-table.md into the host run directory.',
    inputSchema: {
      type: 'object',
      required: ['topology'],
      properties: {
        stackupId: { type: 'string', description: 'JLCPCB stackup ID (e.g. JLC04161H-3313, JLC04161H-2116, JLC04161H-7628).' },
        stackup: { type: 'object', description: 'Optional custom stackup definition.' },
        topology: { type: 'string', enum: ['microstrip', 'diff_microstrip', 'stripline', 'diff_stripline', 'cpwg'] },
        widthMm: { type: 'number', description: 'Trace bottom width in mm (forward solve).' },
        targetOhm: { type: 'number', description: 'Target impedance in Ohm (secant width synthesis).' },
        spacingMm: { type: 'number', description: 'Edge-to-edge differential spacing in mm (default 0.127).' },
        gapMm: { type: 'number', description: 'Coplanar ground gap in mm for cpwg (default 0.15).' },
        solderMaskEnabled: { type: 'boolean', description: 'Include conformal solder mask (default true).' },
        mode: { type: 'string', enum: ['fast', 'signoff'], description: 'Mesh resolution: fast (0.008 mm) or signoff (0.005 mm).' },
        calibrationOffsetPct: { type: 'number', description: 'Optional fab TDR coupon calibration percentage offset.' },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'imp_check_board',
    title: 'Check PCB controlled impedance, return-path continuity, and antenna keepout (SI-000..SI-005)',
    description:
      'Check high-speed traces on plane layers (SI-000), reference plane splits/voids (SI-001), layer-transition stitching GND vias (SI-002), ' +
      'all-layer antenna keepout copper clearance via pcbGeometry or Gerber ZIP (SI-003), impedance tolerance via 2D FVM (SI-004), and fab TDR coupon calibration (SI-005). ' +
      'Missing geometry inputs are reported honestly in skippedChecks as unverified. Writes si-report.json, si-report.md, and offline si-report.html into the host run directory.',
    inputSchema: {
      type: 'object',
      required: ['constraints'],
      properties: {
        stackupId: { type: 'string', description: 'JLCPCB stackup ID.' },
        stackup: {
          oneOf: [{ type: 'string' }, { type: 'object' }],
          description: 'Optional custom stackup JSON path or inline object.',
        },
        constraints: {
          oneOf: [{ type: 'string' }, { type: 'object' }],
          description:
            'SI constraints JSON path or inline object (nets, antennaKeepouts, maxStitchViaDistanceMm). ' +
            'Give a USB net rule its signal speed, as read from the device datasheet or the interface specification: ' +
            'nets[].speed = { name: "usb-low-speed" | "usb-full-speed" | "usb-high-speed", source: { document, page } }. ' +
            'Reference plane gaps (SI-001) and layer changes far from a ground via (SI-002) under low and full speed are graded by how much of ' +
            'the signal edge they take, P2 below 10% and P1 from there. At high speed, without a speed, or with a speed that lacks its document ' +
            'and page, SI-001 is P0 and SI-002 is P1. maxStitchViaDistanceMm is P0 at any speed once stitchViaThresholdLocked is true.',
        },
        pcbGeometry: {
          oneOf: [{ type: 'string' }, { type: 'object' }],
          description: 'Optional PCB geometry JSON path or inline object (traces, planes, vias, pads).',
        },
        gerberZip: { type: 'string', description: 'Optional absolute path to Gerber ZIP for all-layer copper keepout checking.' },
        measuredCoupons: {
          oneOf: [{ type: 'string' }, { type: 'array' }],
          description: 'Optional fab TDR coupon measurement JSON path or inline array (SI-005).',
        },
        mode: { type: 'string', enum: ['fast', 'signoff'] },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
];

class ToolError extends Error {}

function assertKnownArgs(tool, args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) {
    throw new ToolError('arguments must be a JSON object');
  }
  const known = new Set(Object.keys(tool.inputSchema.properties));
  const unknown = Object.keys(args).filter(k => !known.has(k));
  if (unknown.length) throw new ToolError(`unknown arguments: ${unknown.join(', ')}`);
}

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
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`run directory ${dir} is not accessible under plugin permissions (ERR_ACCESS_DENIED)`);
    }
    throw new ToolError(`run directory ${dir}: ${err.code || err.message}`);
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new ToolError(`run directory ${dir} is not a regular directory`);
  }
  let entries;
  try {
    entries = fs.readdirSync(dir);
  } catch (err) {
    throw new ToolError(`run directory ${dir}: ${err.code || err.message}`);
  }
  if (entries.length > 0) throw new ToolError(`run directory ${dir} is not empty`);
  return dir;
}

function writeReportsSafe(fn, runDir, payload) {
  try {
    return fn(runDir, payload);
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED' || err.code === 'EACCES' || err.code === 'EROFS') {
      throw new ToolError(`run directory ${runDir} is not writable (${err.code})`);
    }
    throw err;
  }
}

function requireFile(value, key) {
  if (value === undefined) return null;
  if (typeof value !== 'string' || !path.isAbsolute(value)) {
    throw new ToolError(`${key} must be an absolute path`);
  }
  let stat;
  try {
    stat = fs.lstatSync(value);
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`${key} ${value} is outside what this plugin may read (the project and its own directory)`);
    }
    throw new ToolError(`${key} ${value}: ${err.code || err.message}`);
  }
  if (stat.isSymbolicLink() || !stat.isFile()) throw new ToolError(`${key} ${value} must be a regular file`);
  return value;
}

function assertJsonShape(parsed, key, allowArray) {
  if (allowArray) {
    if (!Array.isArray(parsed)) throw new ToolError(`${key} must be a JSON array`);
  } else if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new ToolError(`${key} must be a JSON object`);
  }
  return parsed;
}

function loadJsonOrInline(value, key, { allowArray = false, required = false } = {}) {
  if (value === undefined) {
    if (required) throw new ToolError(`${key} is required`);
    return null;
  }
  if (typeof value === 'object' && value !== null) {
    return assertJsonShape(value, key, allowArray);
  }
  if (typeof value !== 'string') {
    throw new ToolError(`${key} must be a JSON ${allowArray ? 'array' : 'object'} or an absolute file path`);
  }
  const fp = requireFile(value, key);
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(fp, 'utf8'));
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`${key} ${fp} is outside what this plugin may read`);
    }
    throw new ToolError(`failed to parse ${key} JSON: ${err.message}`);
  }
  return assertJsonShape(parsed, key, allowArray);
}

function handleSolve(args, meta) {
  assertKnownArgs(TOOLS[0], args);
  if (!args.topology) throw new ToolError('topology is required');
  if (args.widthMm === undefined && args.targetOhm === undefined) {
    throw new ToolError('provide either widthMm (forward solve) or targetOhm (width synthesis)');
  }
  if (args.widthMm !== undefined && args.targetOhm !== undefined) {
    throw new ToolError('specify only one of widthMm or targetOhm');
  }
  const runDir = runDirOf(meta);
  const res =
    args.targetOhm !== undefined
      ? synthesizeWidth({
          stackupId: args.stackupId ?? 'JLC04161H-3313',
          stackup: args.stackup ?? null,
          topology: args.topology,
          targetOhm: args.targetOhm,
          spacingMm: args.spacingMm ?? 0.127,
          gapMm: args.gapMm ?? 0.15,
          solderMaskEnabled: args.solderMaskEnabled ?? true,
          mode: args.mode ?? 'fast',
          calibrationOffsetPct: args.calibrationOffsetPct ?? 0,
        })
      : solveImpedance({
          stackupId: args.stackupId ?? 'JLC04161H-3313',
          stackup: args.stackup ?? null,
          topology: args.topology,
          widthMm: args.widthMm,
          spacingMm: args.spacingMm ?? 0.127,
          gapMm: args.gapMm ?? 0.15,
          solderMaskEnabled: args.solderMaskEnabled ?? true,
          mode: args.mode ?? 'fast',
          calibrationOffsetPct: args.calibrationOffsetPct ?? 0,
        });

  const files = writeReportsSafe(writeSolveReports, runDir, res);
  return { ...res, files, pathsRelativeToRunDir: true };
}

function handleCheckBoard(args, meta) {
  assertKnownArgs(TOOLS[1], args);
  const constraints = loadJsonOrInline(args.constraints, 'constraints', { required: true });
  const stackup = loadJsonOrInline(args.stackup, 'stackup');
  const pcbGeometry = loadJsonOrInline(args.pcbGeometry, 'pcbGeometry');
  const measuredCoupons = loadJsonOrInline(args.measuredCoupons, 'measuredCoupons', { allowArray: true });
  const gerberZip = requireFile(args.gerberZip, 'gerberZip');
  const runDir = runDirOf(meta);

  const res = checkBoard({
    stackupId: args.stackupId ?? 'JLC04161H-3313',
    stackup,
    constraints,
    pcbGeometry,
    gerberZip,
    measuredCoupons,
    mode: args.mode ?? 'fast',
  });
  const files = writeReportsSafe(writeBoardReports, runDir, res);
  return {
    status: res.status,
    stackupId: res.stackupId,
    ...(res.stackupOverdue ? { stackupOverdue: res.stackupOverdue } : {}),
    counts: res.counts,
    findingCount: res.findings.length,
    findings: res.findings,
    evidence: suggestedEvidence(res.findings, res.skippedChecks),
    observations: observationsFromBoardCheck(res.findings, res.skippedChecks),
    skippedChecks: res.skippedChecks,
    impedanceEvaluations: res.impedanceEvaluations,
    couponCalibrations: res.couponCalibrations,
    files,
    pathsRelativeToRunDir: true,
    notice: res.notice,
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
        serverInfo: { name: 'nexteda-impedance-check', version: '0.1.0' },
      });
    }
    case 'ping':
      return reply({});
    case 'tools/list':
      return reply({ tools: TOOLS });
    case 'tools/call': {
      const { name, arguments: args = {}, _meta: meta } = msg.params ?? {};
      try {
        let out;
        if (name === 'imp_solve') out = handleSolve(args ?? {}, meta);
        else if (name === 'imp_check_board') out = handleCheckBoard(args ?? {}, meta);
        else return fail(-32602, `unknown tool ${JSON.stringify(name)}`);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (err) {
        const text = err instanceof ToolError ? err.message : `impedance-check failed: ${err.message || err}`;
        return reply({ content: [{ type: 'text', text }], isError: true });
      }
    }
    default:
      return fail(-32601, `method not found: ${msg.method}`);
  }
}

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
  if (!msg || typeof msg !== 'object' || Array.isArray(msg)) {
    send({ jsonrpc: '2.0', id: null, error: { code: -32600, message: 'invalid request' } });
    return;
  }
  if (msg.id === undefined || msg.id === null) return;
  if (typeof msg.method !== 'string') {
    send({ jsonrpc: '2.0', id: msg.id, error: { code: -32600, message: 'invalid request: method must be a string' } });
    return;
  }
  queue = queue.then(() => handle(msg)).catch(err => toStderr(err));
});
