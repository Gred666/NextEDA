#!/usr/bin/env node
// NextEDA MCP stdio server for independent manufacturing cross-check (plugins/mfg-check).
// Zero-dependency newline-delimited JSON-RPC 2.0 over stdin/stdout, running under `node --permission`.
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { format } from 'node:util';

export const RUN_DIR_META_KEY = 'io.nexteda/runDir';
const PROTOCOL_VERSIONS = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
const TOP_FINDINGS = 20;

// Keep stdout strictly for JSON-RPC frames.
const toStderr = (...args) => process.stderr.write(`${format(...args)}\n`);
console.log = toStderr;
console.info = toStderr;
console.debug = toStderr;

const { inspectPack, crossCheck, measurePadCopper, suggestedEvidence, observationsFromCrossCheck, exportsRead } = await import('../lib/crosscheck.mjs');
const { writeReportsToRunDir } = await import('../lib/report.mjs');
const { readLimits } = await import('../lib/decoupling.mjs');
const { CopperUnsupported } = await import('../lib/copper.mjs');
const { drawBoard, DrawUnsupported, MASK_COLORS, FINISH_COLORS } = await import('../lib/draw.mjs');
const { dfmCheck, dfmSuggestedEvidence, formatDfmMarkdown } = await import('../lib/dfm.mjs');

export const TOOLS = [
  {
    name: 'mfg_inspect_pack',
    title: 'Inspect manufacturing pack (Gerber, Excellon, BOM, CPL)',
    description:
      'Independently parse a Gerber ZIP or directory together with optional BOM CSV, CPL CSV, and PADS netlist without needing a native board snapshot. ' +
      'Reports layer inventory, outline closure and dimensions, drill summary, and table encodings; writes inspect.json into the host run directory.',
    inputSchema: {
      type: 'object',
      properties: {
        gerberZip: { type: 'string', description: 'Absolute path to Gerber/Excellon ZIP archive.' },
        gerberDir: { type: 'string', description: 'Absolute path to unpacked Gerber/Excellon directory.' },
        bomCsv: { type: 'string', description: 'Optional absolute path to BOM CSV (UTF-16LE, UTF-8, or GB18030).' },
        cplCsv: { type: 'string', description: 'Optional absolute path to CPL pick-and-place CSV.' },
        padsNetlist: { type: 'string', description: 'Optional absolute path to PADS ASCII .asc netlist.' },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'mfg_cross_check',
    title: 'Cross-check manufacturing files against native board snapshot',
    description:
      'Cross-check Gerber/Excellon/BOM/CPL manufacturing exports against a native board snapshot (MFG-001 through MFG-030). ' +
      'The nets are also rebuilt from the Gerber copper and the drill hits alone, so a short, an open net or too small a gap in the files themselves is reported. ' +
      'For each power pin of an IC it measures the straight-line distance to the nearest capacitor to ground (MFG-029, the `decoupling` table). A pin over a limit read from a datasheet or given in decouplingLimits is P1; over the provisional fallback it is a P2 warning that does not count against release. ' +
      'Reports missing optional inputs honestly in skippedChecks with evidenceSource="unverified" (never passes silently). ' +
      'Writes diff.json, report.md, and offline zero-external-link report.html into the host run directory.',
    inputSchema: {
      type: 'object',
      required: ['boardSnapshot'],
      properties: {
        gerberZip: { type: 'string', description: 'Absolute path to Gerber/Excellon ZIP archive.' },
        gerberDir: { type: 'string', description: 'Absolute path to unpacked Gerber/Excellon directory.' },
        boardSnapshot: {
          oneOf: [
            { type: 'string', description: 'Absolute path to a board snapshot JSON file.' },
            { type: 'object', description: 'Inline board snapshot JSON object.' },
          ],
        },
        bomCsv: { type: 'string', description: 'Optional absolute path to BOM CSV.' },
        cplCsv: { type: 'string', description: 'Optional absolute path to CPL CSV.' },
        padsNetlist: { type: 'string', description: 'Optional absolute path to PADS .asc netlist.' },
        stackup: {
          oneOf: [
            { type: 'string', description: 'Absolute path to stackup JSON file.' },
            { type: 'object', description: 'Inline stackup JSON object.' },
          ],
        },
        polarityRules: {
          oneOf: [
            { type: 'string', description: 'Absolute path to polarity baseline overrides JSON.' },
            { type: 'object', description: 'Inline polarity baseline overrides object.' },
          ],
        },
        tolerances: { type: 'object', description: 'Optional numeric tolerances override.' },
        decouplingLimits: {
          type: 'array',
          description: 'Capacitor distance limits read from datasheets or set by the project. Each names one power pin or one IC.',
          items: {
            type: 'object',
            required: ['maxMm', 'source'],
            properties: {
              pin: { type: 'string', description: 'One power pin, for example U1.3.' },
              part: { type: 'string', description: 'Every power pin of one IC, for example U1. Give pin or part, not both.' },
              maxMm: { type: 'number', exclusiveMinimum: 0 },
              source: { type: 'string', minLength: 1, description: 'Where the number comes from: document and page.' },
            },
            additionalProperties: false,
          },
        },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'mfg_pad_copper',
    title: 'Measure the copper around a pad in the Gerber files',
    description:
      'Measure how much copper a pad really has in the exported Gerber files: the copper joined to it on its own layer without passing a via, and the copper of the other layers beside it, within a radius. ' +
      'Use it for the heat-spreading area of a regulator tab or a power part, then read the thermal resistance for that area in the datasheet. It measures area only: narrow necks and thermal-relief spokes count as joined, and it says nothing about temperature.',
    inputSchema: {
      type: 'object',
      required: ['boardSnapshot', 'pad'],
      properties: {
        gerberZip: { type: 'string', description: 'Absolute path to Gerber/Excellon ZIP archive.' },
        gerberDir: { type: 'string', description: 'Absolute path to unpacked Gerber/Excellon directory.' },
        boardSnapshot: {
          oneOf: [
            { type: 'string', description: 'Absolute path to a board snapshot JSON file.' },
            { type: 'object', description: 'Inline board snapshot JSON object.' },
          ],
        },
        pad: { type: 'string', description: 'Designator and pad number, for example U2.4.' },
        withinMm: { type: 'number', exclusiveMinimum: 0, maximum: 500, description: 'Radius around the pad centre in mm; default 15.' },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'mfg_draw_board',
    title: 'Draw the board from the Gerber files',
    description:
      'Draw the board as SVG from the exported Gerber and drill files, the ones that get made. pcb.svg is the routed board in the layer colours of the editor, one group per layer; board-top.svg and board-bottom.svg show the finished bare board from each side, without parts. ' +
      'board.json lists the views, the layers, and every part with its side, position, box, pads and nets. The pictures are for the user; read board.json for facts. Run it after each export so the user sees the present board. ' +
      'Pass boardSnapshot (jlceda_read_board with geometry:true) for the part boxes and layer colours of the project; without it the parts come from the flying probe file in the ZIP. ' +
      'Neither the files nor the project say which solder mask colour was ordered: pass maskColor when the user has chosen one, otherwise the board is drawn green and maskColorFrom says "default".',
    inputSchema: {
      type: 'object',
      properties: {
        gerberZip: { type: 'string', description: 'Absolute path to Gerber/Excellon ZIP archive.' },
        gerberDir: { type: 'string', description: 'Absolute path to unpacked Gerber/Excellon directory.' },
        boardSnapshot: {
          oneOf: [
            { type: 'string', description: 'Absolute path to a board snapshot JSON file.' },
            { type: 'object', description: 'Inline board snapshot JSON object.' },
          ],
        },
        maskColor: { type: 'string', enum: Object.keys(MASK_COLORS), description: 'Solder mask colour; default green.' },
        finish: { type: 'string', enum: Object.keys(FINISH_COLORS), description: 'Colour of bare copper: gold for ENIG, silver for HASL; default gold.' },
      },
      additionalProperties: false,
    },
    annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
  },
  {
    name: 'mfg_dfm_check',
    title: 'Check Gerber and drill files against JLCPCB DFM limits',
    description:
      'Check exported Gerber and Excellon drill files offline against JLCPCB Rigid PCB manufacturing capabilities (DFM-001 through DFM-010: trace width, trace/pad spacing, drill/slot size, annular ring, hole-to-copper, hole-to-hole, copper-to-outline, silkscreen-to-pad, silkscreen width, solder mask bridge). ' +
      'Uses the bundled limits synced with nexteda.pack-stackup-jlcpcb (or an optional limitsPath override) and emits packId, packVersion, and limitsSha256 so pack upgrades flag stale results. ' +
      'Reports uncertain or inferred items as review (evidenceLevel="unverified") rather than factory errors; writes dfm.json and dfm-report.md into the host run directory. ' +
      'Local pre-check only — does not replace JLCPCB CAM engineering review.',
    inputSchema: {
      type: 'object',
      properties: {
        gerberZip: { type: 'string', description: 'Absolute path to Gerber/Excellon ZIP archive.' },
        gerberDir: { type: 'string', description: 'Absolute path to unpacked Gerber/Excellon directory.' },
        layers: { type: 'integer', minimum: 1, description: 'Optional copper layer count override (inferred from Gerber copper layers when omitted).' },
        copperOz: { type: 'number', exclusiveMinimum: 0, description: 'Optional outer copper weight in oz; default 1.' },
        innerCopperOz: { type: 'number', exclusiveMinimum: 0, description: 'Optional inner copper weight in oz for 4+ layer boards; default 0.5.' },
        boardThicknessMm: { type: 'number', exclusiveMinimum: 0, description: 'Optional finished board thickness in mm; default 1.6.' },
        solderMaskColor: {
          type: 'string',
          enum: ['green', 'red', 'yellow', 'blue', 'purple', 'black', 'white'],
          description: 'Optional solder mask colour; default green.',
        },
        surfaceFinish: {
          type: 'string',
          enum: ['hasl', 'leadfree_hasl', 'enig', 'osp'],
          description: 'Optional surface finish; default hasl (enig or osp enables 0.10 mm microvia eligibility on <= 1.0 mm boards).',
        },
        edgeType: {
          type: 'string',
          enum: ['routed', 'vcut'],
          description: 'Optional board edge singulation method; default routed (vcut enforces 0.40 mm clearance and >= 0.6 mm thickness).',
        },
        limitsPath: { type: 'string', description: 'Optional absolute path to a DFM limits JSON file overriding the bundled JLCPCB pack.' },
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
    throw new ToolError(`run directory ${dir}: ${err.code || err.message}`);
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new ToolError(`run directory ${dir} is not a regular directory`);
  }
  if (fs.readdirSync(dir).length > 0) {
    throw new ToolError(`run directory ${dir} is not empty`);
  }
  return dir;
}

function requireReadablePath(value, key, expectedKind) {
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
  if (stat.isSymbolicLink()) {
    throw new ToolError(`${key} ${value} must not be a symbolic link`);
  }
  if (expectedKind === 'file' && !stat.isFile()) {
    throw new ToolError(`${key} ${value} is not a file`);
  }
  if (expectedKind === 'dir' && !stat.isDirectory()) {
    throw new ToolError(`${key} ${value} is not a directory`);
  }
  return value;
}

function loadJsonArg(value, key, required = false) {
  if (value === undefined) {
    if (required) throw new ToolError(`${key} is required`);
    return null;
  }
  if (typeof value === 'object' && value !== null && !Array.isArray(value)) {
    return value;
  }
  const filePath = requireReadablePath(value, key, 'file');
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch (err) {
    if (err.code === 'ERR_ACCESS_DENIED') {
      throw new ToolError(`${key} ${filePath} is outside what this plugin may read`);
    }
    throw new ToolError(`failed to read ${key} JSON: ${err.message}`);
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new ToolError(`${key} JSON file ${filePath} must contain a JSON object`);
  }
  return parsed;
}

function handleInspect(args, meta) {
  assertKnownArgs(TOOLS[0], args);
  const gerberZip = requireReadablePath(args.gerberZip, 'gerberZip', 'file');
  const gerberDir = requireReadablePath(args.gerberDir, 'gerberDir', 'dir');
  if (!gerberZip && !gerberDir) throw new ToolError('either gerberZip or gerberDir is required');
  if (gerberZip && gerberDir) throw new ToolError('specify only one of gerberZip or gerberDir');
  const bomCsv = requireReadablePath(args.bomCsv, 'bomCsv', 'file');
  const cplCsv = requireReadablePath(args.cplCsv, 'cplCsv', 'file');
  const padsNetlist = requireReadablePath(args.padsNetlist, 'padsNetlist', 'file');
  const runDir = runDirOf(meta);

  const pack = inspectPack({ gerberZip, gerberDir, bomCsv, cplCsv, padsNetlist });
  const artifact = {
    sourceType: pack.sourceType,
    archiveFileCount: pack.archiveFileCount,
    summary: pack.summary,
    layers: pack.gerbers.map(g => ({
      file: g.file,
      role: g.role,
      unit: g.unit,
      hasFormatSpec: g.hasFormatSpec,
      hasEof: g.hasEof,
      primitiveCount: g.primitiveCount,
      isEmpty: g.isEmpty,
      bounds: g.bounds,
      outline: g.outline,
    })),
    drills: pack.drills.map(d => ({
      file: d.file,
      drillRole: d.drillRole,
      unit: d.unit,
      zeroMode: d.zeroMode,
      holeCount: d.holes.length,
      slotCount: d.slots.length,
      tools: d.tools,
    })),
    otherFiles: pack.otherFiles,
  };

  fs.writeFileSync(path.join(runDir, 'inspect.json'), `${JSON.stringify(artifact, null, 2)}\n`, 'utf8');
  return {
    ...pack.summary,
    layers: artifact.layers.map(l => ({ file: l.file, role: l.role, isEmpty: l.isEmpty })),
    drills: artifact.drills.map(d => ({ file: d.file, drillRole: d.drillRole, holeCount: d.holeCount, slotCount: d.slotCount })),
    files: ['inspect.json'],
    pathsRelativeToRunDir: true,
  };
}

function handleCrossCheck(args, meta) {
  assertKnownArgs(TOOLS[1], args);
  const gerberZip = requireReadablePath(args.gerberZip, 'gerberZip', 'file');
  const gerberDir = requireReadablePath(args.gerberDir, 'gerberDir', 'dir');
  if (!gerberZip && !gerberDir) throw new ToolError('either gerberZip or gerberDir is required');
  if (gerberZip && gerberDir) throw new ToolError('specify only one of gerberZip or gerberDir');
  const bomCsv = requireReadablePath(args.bomCsv, 'bomCsv', 'file');
  const cplCsv = requireReadablePath(args.cplCsv, 'cplCsv', 'file');
  const padsNetlist = requireReadablePath(args.padsNetlist, 'padsNetlist', 'file');
  const snapshot = loadJsonArg(args.boardSnapshot, 'boardSnapshot', true);
  const stackup = loadJsonArg(args.stackup, 'stackup', false);
  const polarityRules = loadJsonArg(args.polarityRules, 'polarityRules', false);
  if (args.tolerances !== undefined && (typeof args.tolerances !== 'object' || args.tolerances === null || Array.isArray(args.tolerances))) {
    throw new ToolError('tolerances must be an object');
  }
  try {
    readLimits(args.decouplingLimits);
  } catch (err) {
    throw new ToolError(err.message);
  }
  const runDir = runDirOf(meta);

  const pack = inspectPack({ gerberZip, gerberDir, bomCsv, cplCsv, padsNetlist });
  const result = crossCheck({ pack, snapshot, stackup, polarityRules, tolerances: args.tolerances ?? {}, decouplingLimits: args.decouplingLimits });
  // Pins over their limit first: a long table is cut, and those are the ones to act on.
  const decoupling = [...result.decoupling].sort((a, b) => Number(b.over) - Number(a.over));
  const files = writeReportsToRunDir(runDir, result);
  const severe = result.findings.filter(f => f.severity === 'P0' || f.severity === 'P1');
  const top = severe.slice(0, TOP_FINDINGS);

  const readExports = exportsRead({ gerberZip, gerberDir, bomCsv, cplCsv, padsNetlist });
  const obsOpts = { unlisted: severe.length - top.length, skipped: result.skippedChecks };

  return {
    status: result.status,
    counts: result.counts,
    findingCount: result.findings.length,
    topFindings: top,
    evidence: suggestedEvidence(top, readExports, obsOpts),
    observations: observationsFromCrossCheck(top, readExports, obsOpts),
    skippedChecks: result.skippedChecks,
    packSummary: result.packSummary,
    copper: result.copper,
    decoupling: { pinsMeasured: decoupling.length, pinsOver: decoupling.filter(m => m.over).length, pins: decoupling.slice(0, TOP_FINDINGS), omitted: Math.max(0, decoupling.length - TOP_FINDINGS) },
    files,
    pathsRelativeToRunDir: true,
    notice: result.notice,
  };
}

function handlePadCopper(args, meta) {
  assertKnownArgs(TOOLS[2], args);
  const gerberZip = requireReadablePath(args.gerberZip, 'gerberZip', 'file');
  const gerberDir = requireReadablePath(args.gerberDir, 'gerberDir', 'dir');
  if (!gerberZip && !gerberDir) throw new ToolError('either gerberZip or gerberDir is required');
  if (gerberZip && gerberDir) throw new ToolError('specify only one of gerberZip or gerberDir');
  const snapshot = loadJsonArg(args.boardSnapshot, 'boardSnapshot', true);
  if (typeof args.pad !== 'string' || !args.pad) throw new ToolError('pad must be a designator and pad number, for example U2.4');
  const withinMm = args.withinMm ?? 15;
  if (typeof withinMm !== 'number' || !(withinMm > 0 && withinMm <= 500)) throw new ToolError('withinMm must be a number above 0 and at most 500');
  const runDir = runDirOf(meta);
  let out;
  try {
    out = measurePadCopper({ pack: inspectPack({ gerberZip, gerberDir }), snapshot, pad: args.pad, withinMm });
  } catch (err) {
    if (err instanceof CopperUnsupported) throw new ToolError(`the copper could not be measured: ${err.message}`);
    throw err;
  }
  fs.writeFileSync(path.join(runDir, 'pad-copper.json'), `${JSON.stringify(out, null, 2)}\n`, 'utf8');
  return { ...out, files: ['pad-copper.json'], pathsRelativeToRunDir: true };
}

function handleDrawBoard(args, meta) {
  assertKnownArgs(TOOLS[3], args);
  const gerberZip = requireReadablePath(args.gerberZip, 'gerberZip', 'file');
  const gerberDir = requireReadablePath(args.gerberDir, 'gerberDir', 'dir');
  if (!gerberZip && !gerberDir) throw new ToolError('either gerberZip or gerberDir is required');
  if (gerberZip && gerberDir) throw new ToolError('specify only one of gerberZip or gerberDir');
  const snapshot = loadJsonArg(args.boardSnapshot, 'boardSnapshot', false);
  for (const [key, names] of [['maskColor', MASK_COLORS], ['finish', FINISH_COLORS]]) {
    if (args[key] !== undefined && !Object.hasOwn(names, args[key])) throw new ToolError(`${key} must be one of ${Object.keys(names).join(', ')}`);
  }
  const runDir = runDirOf(meta);
  let drawn;
  try {
    drawn = drawBoard(inspectPack({ gerberZip, gerberDir }), { snapshot, maskColor: args.maskColor, finish: args.finish, sources: exportsRead({ gerberZip, gerberDir }) });
  } catch (err) {
    if (err instanceof DrawUnsupported) throw new ToolError(err.message);
    throw err;
  }
  const { files, board } = drawn;
  files.set('board.json', `${JSON.stringify(board, null, 2)}\n`);
  for (const [name, text] of files) fs.writeFileSync(path.join(runDir, name), text, 'utf8');
  const { maskColor, maskColorFrom, finish, finishFrom } = board.appearance;
  return {
    views: Object.fromEntries(Object.entries(board.views).map(([name, v]) => [name, v.file])),
    sizeMm: board.size,
    copperLayers: board.copperLayers,
    partCount: Object.keys(board.parts).length,
    partsFrom: board.partsFrom,
    maskColor,
    maskColorFrom,
    finish,
    finishFrom,
    warnings: board.warnings,
    files: [...files.keys()],
    pathsRelativeToRunDir: true,
  };
}

function handleDfmCheck(args, meta) {
  assertKnownArgs(TOOLS[4], args);
  const gerberZip = requireReadablePath(args.gerberZip, 'gerberZip', 'file');
  const gerberDir = requireReadablePath(args.gerberDir, 'gerberDir', 'dir');
  if (!gerberZip && !gerberDir) throw new ToolError('either gerberZip or gerberDir is required');
  if (gerberZip && gerberDir) throw new ToolError('specify only one of gerberZip or gerberDir');
  const limitsPath = requireReadablePath(args.limitsPath, 'limitsPath', 'file');
  if (args.layers !== undefined && (!Number.isInteger(args.layers) || args.layers < 1)) {
    throw new ToolError('layers must be a positive integer');
  }
  for (const key of ['copperOz', 'innerCopperOz', 'boardThicknessMm']) {
    if (args[key] !== undefined && (typeof args[key] !== 'number' || !Number.isFinite(args[key]) || args[key] <= 0)) {
      throw new ToolError(`${key} must be a positive number`);
    }
  }
  const runDir = runDirOf(meta);

  const pack = inspectPack({ gerberZip, gerberDir });
  let result;
  try {
    result = dfmCheck({
      pack,
      layers: args.layers ?? null,
      copperOz: args.copperOz ?? 1,
      innerCopperOz: args.innerCopperOz ?? 0.5,
      boardThicknessMm: args.boardThicknessMm ?? 1.6,
      solderMaskColor: args.solderMaskColor ?? 'green',
      surfaceFinish: args.surfaceFinish ?? 'hasl',
      edgeType: args.edgeType ?? 'routed',
      limitsPath,
    });
  } catch (err) {
    throw new ToolError(err.message);
  }

  fs.writeFileSync(path.join(runDir, 'dfm.json'), `${JSON.stringify(result, null, 2)}\n`, 'utf8');
  fs.writeFileSync(path.join(runDir, 'dfm-report.md'), formatDfmMarkdown(result), 'utf8');

  const readInputs = exportsRead({ gerberZip, gerberDir, ...(limitsPath ? { limitsPath } : {}) });
  const listed = result.findings.slice(0, 50);
  return {
    schemaVersion: result.schemaVersion,
    status: result.status,
    packId: result.packId,
    packVersion: result.packVersion,
    snapshotDate: result.snapshotDate,
    reviewBy: result.reviewBy,
    limitsSha256: result.limitsSha256,
    limitsSource: result.limitsSource,
    ...(result.limitsOverdue ? { limitsOverdue: result.limitsOverdue } : {}),
    parameters: result.parameters,
    deduplicatedViaCount: result.deduplicatedViaCount,
    summary: result.summary,
    findings: listed,
    omittedFindings: Math.max(0, result.findings.length - listed.length),
    skippedChecks: result.skippedChecks,
    measurements: result.measurements,
    evidence: dfmSuggestedEvidence(result, readInputs),
    disclaimer: result.disclaimer,
    elapsedMs: result.elapsedMs,
    files: ['dfm.json', 'dfm-report.md'],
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
        serverInfo: { name: 'nexteda-mfg-check', version: '0.1.0' },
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
        if (name === 'mfg_inspect_pack') out = handleInspect(args ?? {}, meta);
        else if (name === 'mfg_cross_check') out = handleCrossCheck(args ?? {}, meta);
        else if (name === 'mfg_pad_copper') out = handlePadCopper(args ?? {}, meta);
        else if (name === 'mfg_draw_board') out = handleDrawBoard(args ?? {}, meta);
        else if (name === 'mfg_dfm_check') out = handleDfmCheck(args ?? {}, meta);
        else return fail(-32602, `unknown tool ${JSON.stringify(name)}`);
        return reply({ content: [{ type: 'text', text: JSON.stringify(out) }], structuredContent: out });
      } catch (err) {
        const text =
          err instanceof ToolError
            ? err.message
            : err?.code === 'ERR_ACCESS_DENIED'
              ? `access denied: path is outside what this plugin may read or write (${err.message})`
              : `mfg-check failed: ${err.message || err}`;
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
  queue = queue.then(() => handle(msg)).catch(err => toStderr(err));
});
