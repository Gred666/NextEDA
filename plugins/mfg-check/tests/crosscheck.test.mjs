import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { buildZipBuffer } from '../lib/zip.mjs';
import { inspectPack, crossCheck, measurePadCopper, suggestedEvidence, exportsRead } from '../lib/crosscheck.mjs';
import { writeReportsToRunDir } from '../lib/report.mjs';

function rectOutlineGerber(widthMm, heightMm, { open = false, strokeMm = 0.254 } = {}) {
  const w = Math.round(widthMm * 1e6);
  const h = Math.round(heightMm * 1e6);
  const lines = [
    '%FSLAX36Y36*%',
    '%MOMM*%',
    `%ADD10C,${strokeMm.toFixed(6)}*%`,
    'G01*',
    'D10*',
    'X0Y0D02*',
    `X${w}Y0D01*`,
    `X${w}Y${h}D01*`,
    `X0Y${h}D01*`,
  ];
  if (!open) lines.push('X0Y0D01*');
  lines.push('M02*');
  return `${lines.join('\n')}\n`;
}

/** Tracks of the 50 x 30 mm board, by which net D1's left pad (18, 15) is on. No two nets cross. */
function tracks(leftNet) {
  const common = [
    [[10, 10], [10, 20]], // VBUS: R1.1, C1.1
    [[11.6, 20], [36.5, 20], [36.5, 15]], // GND: C1.2, U1.2
    [[11.6, 10], [35, 10], [35, 15]], // SDA: R1.2, U1.1
    [[10, 15], [15, 15]], // VBUS to the left via
  ];
  return leftNet === 'VBUS'
    ? { top: [...common, [[15, 15], [18, 15]], [[22, 15], [25, 15], [25, 20]]], bottom: [] }
    : { top: [...common, [[18, 15], [18, 20]], [[22, 15], [25, 15]]], bottom: [[[15, 15], [25, 15]]] };
}

function copperGerber(flashes, { empty = false, missingEof = false, extraOutOfBounds = false, header } = {}, paths = []) {
  const lines = ['%FSLAX36Y36*%', '%MOMM*%', ...(header ? [header] : []), '%ADD10C,0.800000*%', '%ADD11C,0.250000*%', 'D10*'];
  if (!empty) {
    for (const [x, y] of flashes) {
      lines.push(`X${Math.round(x * 1e6)}Y${Math.round(y * 1e6)}D03*`);
    }
    if (extraOutOfBounds) {
      lines.push('X65000000Y15000000D03*');
    }
    if (paths.length) lines.push('G01*', 'D11*');
    for (const path of paths) path.forEach(([x, y], i) => lines.push(`X${Math.round(x * 1e6)}Y${Math.round(y * 1e6)}D0${i ? 1 : 2}*`));
  }
  if (!missingEof) lines.push('M02*');
  return `${lines.join('\n')}\n`;
}

function drillFile(holes) {
  const lines = ['M48', 'METRIC,TZ,000.000', 'T01C0.300', 'T02C0.500', '%', 'G90'];
  for (const h of holes) {
    const tool = Math.abs((h.holeMm ?? 0.3) - 0.5) < 0.05 ? 'T02' : 'T01';
    lines.push(tool);
    lines.push(`X${Math.round(h.xMm * 1000)}Y${Math.round(h.yMm * 1000)}`);
  }
  lines.push('M30');
  return `${lines.join('\n')}\n`;
}

function utf16Tsv(rows) {
  const text = `${rows.map(r => r.join('\t')).join('\n')}\n`;
  return Buffer.concat([Buffer.from([0xff, 0xfe]), Buffer.from(text, 'utf16le')]);
}

/** Build a complete Case 1 baseline fixture (50 x 30 mm 2-layer board with R1, C1, D1 TVS, U1 SHT40). */
function makeFixture(overrides = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-check-case-'));
  const d1Rot = overrides.d1Rot ?? 0;
  const d1CplRot = overrides.d1CplRot ?? d1Rot;
  const d1SwappedNets = overrides.d1SwappedNets ?? false;
  const d1PadSwapOnly = overrides.d1PadSwapOnly ?? false;
  const widthMm = overrides.outlineWidthMm ?? 50;
  const heightMm = overrides.outlineHeightMm ?? 30;

  // D1 pads rotate physically with d1Rot around (20, 15)
  const rad = (d1Rot * Math.PI) / 180;
  const rotPt = (dx, dy) => ({
    xMm: Number((20 + dx * Math.cos(rad) - dy * Math.sin(rad)).toFixed(4)),
    yMm: Number((15 + dx * Math.sin(rad) + dy * Math.cos(rad)).toFixed(4)),
  });
  const d1Pad1 = rotPt(-2, 0);
  const d1Pad2 = rotPt(2, 0);

  const topFlashes = [
    [10, 10], [11.6, 10], // R1
    [10, 20], [11.6, 20], // C1
    [d1Pad1.xMm, d1Pad1.yMm], [d1Pad2.xMm, d1Pad2.yMm], // D1
    [35, 15], [36.5, 15], // U1
  ];
  const botFlashes = [[15, 15], [25, 15]];

  const defaultVias = [
    { xMm: 15, yMm: 15, holeMm: 0.3 },
    { xMm: 25, yMm: 15, holeMm: 0.3 },
  ];
  const exportedVias = overrides.exportedVias ?? defaultVias;

  // The copper follows the board: the net each pad of D1 is on there, wherever that pad sits.
  const pad1Net = (d1PadSwapOnly || d1SwappedNets) ? 'GND' : 'VBUS';
  const copper = tracks((d1Pad1.xMm < 20) === (pad1Net === 'VBUS') ? 'VBUS' : 'GND');
  overrides.spoilCopper?.(copper);
  const zipEntries = [
    ['Gerber_TopLayer.GTL', copperGerber(topFlashes, overrides.topCopperOpts, copper.top)],
    ...(overrides.omitBottomCopper ? [] : [['Gerber_BottomLayer.GBL', copperGerber(botFlashes, overrides.botCopperOpts, copper.bottom)]]),
    ...(overrides.omitTopMask ? [] : [['Gerber_TopSolderMaskLayer.GTS', copperGerber(topFlashes)]]),
    ['Gerber_BottomSolderMaskLayer.GBS', copperGerber(botFlashes)],
    ...(overrides.omitOutline ? [] : [['Gerber_BoardOutlineLayer.GKO', rectOutlineGerber(widthMm, heightMm, { open: overrides.openOutline })]]),
    // Plain inner layers make it a multilayer pack (JLC: 0.09 mm spacing instead of 0.10)
    ...Array.from({ length: overrides.innerLayers ?? 0 }, (_, i) => [`Gerber_InnerLayer${i + 1}.G${i + 1}`, copperGerber([], {}, [])]),
    ['Drill_PTH_Through_Via.DRL', drillFile(exportedVias)],
    ...(overrides.pthHoles ? [['Drill_PTH_Through.DRL', drillFile(overrides.pthHoles)]] : []),
  ];
  const zipPath = path.join(dir, 'gerber.zip');
  fs.writeFileSync(zipPath, buildZipBuffer(zipEntries));

  const bomRows = overrides.bomRows ?? [
    ['Designator', 'Quantity', 'Supplier Part', 'Footprint'],
    ['R1', '1', 'C25804', 'R0603'],
    ['C1', '1', 'C14663', 'C0603'],
    ['D1', '1', 'C83333', 'SMB'],
    ['U1', '1', 'C2909890', 'DFN-4'],
  ];
  const bomPath = path.join(dir, 'bom.csv');
  fs.writeFileSync(bomPath, utf16Tsv(bomRows));

  const cplRows = overrides.cplRows ?? [
    ['Designator', 'Ref X', 'Ref Y', 'Layer', 'Rotation'],
    ['R1', '10.80mm', '10.00mm', 'T', '0'],
    ['C1', '10.80mm', '20.00mm', 'T', '0'],
    ['D1', '20.00mm', '15.00mm', 'T', String(d1CplRot)],
    ['U1', '35.75mm', '15.00mm', 'T', '0'],
  ];
  const cplPath = path.join(dir, 'positions.csv');
  fs.writeFileSync(cplPath, utf16Tsv(cplRows));

  const d1Net1 = d1SwappedNets ? 'GND' : 'VBUS';
  const d1Net2 = d1SwappedNets ? 'VBUS' : 'GND';
  const d1Pad1Net = d1PadSwapOnly ? 'GND' : d1Net1;
  const d1Pad2Net = d1PadSwapOnly ? 'VBUS' : d1Net2;

  const snapshot = {
    coordUnit: 'mm',
    layerCount: 2,
    boardOutline: { widthMm: 50, heightMm: 30 },
    ...(overrides.snapshotHoles ? { holes: overrides.snapshotHoles } : { vias: defaultVias }),
    parts: {
      R1: { supplier_part: 'C25804', footprint: 'R0603' },
      C1: { supplier_part: 'C14663', footprint: 'C0603' },
      D1: { supplier_part: 'C83333', footprint: 'SMB' },
      U1: { supplier_part: 'C2909890', footprint: 'DFN-4' },
    },
    placements: {
      R1: { xMm: 10.8, yMm: 10, layer: 1, rotation: 0, footprint: 'R0603', pads: [{ padNumber: '1', xMm: 10, yMm: 10, net: 'VBUS' }, { padNumber: '2', xMm: 11.6, yMm: 10, net: 'SDA' }] },
      C1: { xMm: 10.8, yMm: 20, layer: 1, rotation: 0, footprint: 'C0603', pads: [{ padNumber: '1', xMm: 10, yMm: 20, net: 'VBUS' }, { padNumber: '2', xMm: 11.6, yMm: 20, net: 'GND' }] },
      D1: {
        xMm: 20, yMm: 15, layer: 1, rotation: d1Rot, footprint: 'SMB',
        pads: [
          { padNumber: '1', xMm: d1Pad1.xMm, yMm: d1Pad1.yMm, net: d1Pad1Net },
          { padNumber: '2', xMm: d1Pad2.xMm, yMm: d1Pad2.yMm, net: d1Pad2Net },
        ],
      },
      U1: {
        xMm: 35.75, yMm: 15, layer: 1, rotation: 0, footprint: 'DFN-4',
        pads: [{ padNumber: '1', xMm: 35, yMm: 15, net: 'SDA' }, { padNumber: '2', xMm: 36.5, yMm: 15, net: 'GND' }],
      },
    },
    nets: {
      VBUS: ['R1.1', 'C1.1', d1SwappedNets ? 'D1.2' : 'D1.1'],
      GND: ['C1.2', 'U1.2', d1SwappedNets ? 'D1.1' : 'D1.2'],
      SDA: ['R1.2', 'U1.1'],
    },
  };

  return { dir, zipPath, bomPath, cplPath, snapshot, cleanup: () => fs.rmSync(dir, { recursive: true, force: true }) };
}

test('Case 1 baseline passes with zero findings and zero skippedChecks', () => {
  const fx = makeFixture();
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
    const res = crossCheck({ pack, snapshot: fx.snapshot });
    assert.equal(res.status, 'pass', JSON.stringify(res, null, 2));
    assert.equal(res.findings.length, 0);
    assert.equal(res.skippedChecks.length, 0);
  } finally {
    fx.cleanup();
  }
});

test('A code printed on the board has no polarity to verify, one said to have pads still does', () => {
  const run = ({ pins = '0', pads = [], cplRotation = '90', header = 'Pins', change = () => {} } = {}) => {
    const row = (...cells) => cells;
    const fx = makeFixture({
      cplRows: [
        row('Designator', 'Ref X', 'Ref Y', header, 'Layer', 'Rotation'),
        row('R1', '10.80mm', '10.00mm', '2', 'T', '0'),
        row('C1', '10.80mm', '20.00mm', '2', 'T', '0'),
        row('D1', '20.00mm', '15.00mm', '2', 'T', '0'),
        row('U1', '35.75mm', '15.00mm', '2', 'T', '0'),
        row('U6', '20.00mm', '15.00mm', pins, 'B', cplRotation),
      ],
    });
    try {
      fx.snapshot.placements.U6 = { xMm: 20, yMm: 15, layer: 2, rotation: 90, footprint: 'QRCODE', pads };
      change(fx.snapshot);
      const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
      const res = crossCheck({ pack, snapshot: fx.snapshot });
      return { status: res.status, skipped: res.skippedChecks.map(s => s.checkId).filter(id => id.endsWith(':U6')), rules: res.findings.map(f => f.ruleId) };
    } finally {
      fx.cleanup();
    }
  };
  assert.deepEqual(run(), { status: 'pass', skipped: [], rules: [] });
  // Printed the wrong way round is still a mismatch between the files.
  assert.deepEqual(run({ cplRotation: '0' }).rules, ['MFG-018']);
  // Both have to say so: the file, and the board that was read.
  for (const other of [{ pins: '8' }, { pins: '' }, { header: 'Note' }, { pads: undefined, pins: '1' }, { pads: null }]) {
    assert.deepEqual(run(other).skipped, ['MFG-018:U6', 'MFG-019:U6'], JSON.stringify(other));
  }
  // So does the schematic: a part it has lost its pads, and without its list nobody can tell.
  const lost = run({ change: s => { s.parts.U6 = { supplier_part: 'C12345678', pins: [{ pinNumber: '1' }, { pinNumber: '2' }] }; } });
  assert.deepEqual(lost, { status: 'fail', skipped: ['MFG-018:U6', 'MFG-019:U6'], rules: ['MFG-030', 'MFG-014'] }); // Not in the BOM either.
  assert.deepEqual(run({ change: s => { delete s.parts; } }).skipped, ['MFG-018:U6', 'MFG-019:U6']);
});

test('A part with pins in the schematic and no pad on the board is a P0, whatever else is known (MFG-030)', () => {
  const run = change => {
    const fx = makeFixture();
    try {
      change(fx.snapshot);
      const pack = inspectPack({ gerberZip: fx.zipPath });
      return crossCheck({ pack, snapshot: fx.snapshot }).findings.filter(f => f.ruleId === 'MFG-030');
    } finally {
      fx.cleanup();
    }
  };
  // R1 has no polarity: nothing else would say a word. Its pins are known from the netlist, or from the part.
  const [byNets, ...more] = run(s => { s.placements.R1.pads = []; });
  assert.equal(more.length, 0);
  assert.equal(byNets.severity, 'P0');
  assert.deepEqual(byNets.designators, ['R1']);
  assert.match(byNets.observation, /R1 has 2 pin\(s\) in the schematic, and its footprint "R0603" has no pad/);
  const byPart = s => { s.placements.R1.pads = []; s.nets = {}; s.parts.R1.pins = [{ pinNumber: '1' }]; };
  assert.match(run(byPart)[0].observation, /R1 has 1 pin\(s\)/);
  // Pads that were not read say nothing, nor does a mark without pins, nor a print only the board has.
  assert.deepEqual(run(s => { delete s.placements.R1.pads; }), []);
  assert.deepEqual(run(s => { s.parts.LOGO1 = { pins: [] }; s.placements.LOGO1 = { xMm: 20, yMm: 15, layer: 1, rotation: 0, pads: [] }; }), []);
  assert.deepEqual(run(s => { s.placements.U6 = { xMm: 20, yMm: 15, layer: 1, rotation: 0, pads: [] }; }), []);
  assert.deepEqual(run(() => {}), []);
});

test('Case 5 Fault #3 positive control: legal 180-deg synchronized rotation produces zero false positives', () => {
  // D1 placement rotation = 180, CPL rotation = 180, pad1 (cathode, VBUS) & pad2 (anode, GND) rotated together
  const fx = makeFixture({ d1Rot: 180, d1CplRot: 180, d1SwappedNets: false });
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
    const res = crossCheck({ pack, snapshot: fx.snapshot });
    assert.equal(res.status, 'pass', JSON.stringify(res, null, 2));
    assert.equal(res.findings.length, 0);
  } finally {
    fx.cleanup();
  }
});

test('Case 5 injected faults are all caught as P0/P1 with tool provenance', () => {
  const runCase = (overrides, expectedRules) => {
    const fx = makeFixture(overrides);
    try {
      const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
      const res = crossCheck({ pack, snapshot: fx.snapshot });
      assert.equal(res.status, 'fail');
      const rules = new Set(res.findings.map(f => f.ruleId));
      for (const r of expectedRules) {
        assert.ok(rules.has(r), `expected ${r} in [${[...rules].join(', ')}]`);
      }
      for (const f of res.findings) assert.equal(f.evidenceSource, 'tool');
    } finally {
      fx.cleanup();
    }
  };

  // 1. Missing via hole
  runCase({ exportedVias: [{ xMm: 15, yMm: 15, holeMm: 0.3 }] }, ['MFG-007', 'MFG-008']);

  // 2. Extra via hole
  runCase(
    { exportedVias: [{ xMm: 15, yMm: 15, holeMm: 0.3 }, { xMm: 25, yMm: 15, holeMm: 0.3 }, { xMm: 30, yMm: 20, holeMm: 0.3 }] },
    ['MFG-007', 'MFG-009'],
  );

  // 3. Empty bottom copper + missing EOF + missing top mask
  runCase({ botCopperOpts: { empty: true, missingEof: true }, omitTopMask: true }, ['MFG-002', 'MFG-003', 'MFG-021']);

  // 4. Copper layer count mismatch
  runCase({ omitBottomCopper: true }, ['MFG-001']);

  // 5. Case 5 Fault #3 Bad A: CPL-only 180-deg rotation offset
  runCase({ d1Rot: 0, d1CplRot: 180 }, ['MFG-018']);

  // 6. Case 5 Fault #3 Bad B: polarized diode cathode/anode nets swapped (TVS shorted across VBUS/GND)
  runCase({ d1Rot: 0, d1CplRot: 0, d1SwappedNets: true }, ['MFG-019']);

  // 6b. Schematic vs PCB pad pin-net swap on polarized part
  runCase({ d1Rot: 0, d1CplRot: 0, d1PadSwapOnly: true }, ['MFG-019']);

  // 7. Case 5 Fault #4: BOM LCSC part mismatch + footprint conflict + qty mismatch + missing/extra ref
  runCase(
    {
      bomRows: [
        ['Designator', 'Quantity', 'Supplier Part', 'Footprint'],
        ['R1', '2', 'C99999', 'R0402'],
        ['C1', '1', 'C14663', 'C0603'],
        ['D1', '1', 'C83333', 'SMA'], // SMB part with SMA footprint
        ['R99', '1', 'C25804', 'R0603'],
      ],
    },
    ['MFG-010', 'MFG-011', 'MFG-012', 'MFG-013', 'MFG-014'],
  );

  // 8. Board outline mismatch + open outline + drill out of bounds + drill diameter mismatch
  runCase(
    {
      outlineWidthMm: 45,
      openOutline: true,
      exportedVias: [{ xMm: 15, yMm: 15, holeMm: 0.5 }, { xMm: 48, yMm: 15, holeMm: 0.3 }],
    },
    ['MFG-005', 'MFG-006', 'MFG-022', 'MFG-023'],
  );

  // 9. Copper outside outline + CPL coordinate/side/missing/extra errors
  runCase(
    {
      topCopperOpts: { extraOutOfBounds: true },
      cplRows: [
        ['Designator', 'Ref X', 'Ref Y', 'Layer', 'Rotation'],
        ['R1', '12.00mm', '10.00mm', 'B', '0'],
        ['C1', '10.80mm', '20.00mm', 'T', '0'],
        ['D1', '20.00mm', '15.00mm', 'T', '0'],
        ['X1', '20.00mm', '20.00mm', 'T', '0'],
      ],
    },
    ['MFG-024', 'MFG-015', 'MFG-016', 'MFG-017', 'MFG-020'],
  );
});

test('shorts, open nets and small gaps are found in the exported copper itself', () => {
  const run = (overrides, spoil = () => {}) => {
    const fx = makeFixture(overrides);
    try {
      spoil(fx);
      const res = crossCheck({ pack: inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath }), snapshot: fx.snapshot });
      return { ...res, nets: res.findings.filter(f => /^MFG-02[678]$/.test(f.ruleId)) };
    } finally {
      fx.cleanup();
    }
  };
  const good = run({});
  assert.deepEqual(good.nets, []);
  assert.deepEqual([good.copper.padsChecked, good.copper.platedHoles, good.copper.minGapMm, good.copper.floatingCopperCount], [8, 2, 0.1, 0]);

  // More than two copper layers: JLCPCB's 0.09 mm, said in the summary and in the finding.
  const multilayer = run({ innerLayers: 2, spoilCopper: c => c.top.push([[30, 20], [30, 10.32]]) });
  assert.equal(multilayer.copper.minGapMm, 0.09);
  assert.match(multilayer.nets.find(f => f.ruleId === 'MFG-028')?.observation ?? '', /the limit is 0\.09 mm/);

  const short = run({ spoilCopper: c => c.top.push([[30, 10], [30, 20]]) }).nets;
  assert.deepEqual(short.map(f => [f.ruleId, f.severity]), [['MFG-026', 'P0']]);
  assert.match(short[0].observation, /join GND and SDA/);
  assert.deepEqual([...short[0].designators].sort(), ['C1', 'R1']);

  const open = run({ spoilCopper: c => c.top.splice(2, 1, [[11.6, 10], [35, 10]]) }).nets;
  assert.deepEqual(open.map(f => [f.ruleId, f.severity]), [['MFG-027', 'P0']]);
  assert.match(open[0].observation, /SDA is in 2 separate pieces: R1\.2 \| U1\.1/);
  // With D1 the other way round VBUS changes layer through both vias: losing one drill hit opens it.
  assert.deepEqual(run({ d1SwappedNets: true }).nets, []);
  assert.deepEqual(run({ d1SwappedNets: true, exportedVias: [{ xMm: 15, yMm: 15, holeMm: 0.3 }] }).nets.map(f => f.ruleId), ['MFG-027']);

  // SDA runs at y = 10 with a 0.25 mm track; a GND stub that ends at 10.32 leaves 0.07 mm.
  const close = run({ spoilCopper: c => c.top.push([[30, 20], [30, 10.32]]) }).nets;
  assert.deepEqual(close.map(f => [f.ruleId, f.severity]), [['MFG-028', 'P1']]);
  assert.match(close[0].observation, /GND and SDA are at most 0\.0[789]\d* mm apart on Gerber_TopLayer\.GTL at \(\d+\.?\d*, \d+\.?\d*\) mm; the limit is 0\.1 mm/);

  // What cannot be checked is said, and keeps the result from passing.
  const skipped = res => [res.status, res.skippedChecks.map(s => s.checkId).filter(id => /^MFG-02[67]/.test(id))];
  assert.deepEqual(skipped(run({}, fx => { for (const p of Object.values(fx.snapshot.placements)) for (const q of p.pads) delete q.net; })), ['incomplete', ['MFG-026..028']]);
  const odd = run({ topCopperOpts: { header: '%SRX2Y1I5J0*%' } });
  assert.deepEqual(skipped(odd), ['incomplete', ['MFG-026..028']]);
  assert.match(odd.skippedChecks[0].reason, /could not be rebuilt: Gerber_TopLayer\.GTL: Gerber command SRX2Y1I5J0/);
  assert.equal(odd.copper, null);
  assert.deepEqual(skipped(run({}, fx => { delete fx.snapshot.placements.R1.pads[0].net; })), ['incomplete', ['MFG-027:nets']]);
  assert.deepEqual(skipped(run({}, fx => { fx.snapshot.placements.R1.pads.push({ padNumber: '3', xMm: 5, yMm: 5, net: 'SDA' }); })).at(1), ['MFG-027:pads']);
});

test('the copper around a pad is measured from the pack, by the pad\'s name', () => {
  const fx = makeFixture();
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath });
    const out = measurePadCopper({ pack, snapshot: fx.snapshot, pad: 'U1.1', withinMm: 50 });
    // Two 0.8 mm pads and 23.4 + 5 mm of 0.25 mm track, less what the pads already cover; the track is 13 cells wide.
    assert.ok(Math.abs(out.joinedMm2 - (2 * Math.PI * 0.16 + 0.26 * (28.4 - 0.8))) < 0.1, JSON.stringify(out));
    assert.deepEqual([out.net, out.layer, out.boardSizeMm, out.boardAreaMm2], ['SDA', 'Gerber_TopLayer.GTL', [50, 30], 1500]);
    assert.throws(() => measurePadCopper({ pack, snapshot: fx.snapshot, pad: 'U9.1', withinMm: 5 }), /no pad U9\.1/);
  } finally {
    fx.cleanup();
  }
});

test('Missing optional snapshot fields or unknown polarized baseline degrades honestly to incomplete/unverified', () => {
  const fx = makeFixture();
  try {
    // Strip optional fields and replace U1 with an unknown LCSC part
    const sparse = {
      coordUnit: 'mm',
      vias: fx.snapshot.vias,
      parts: {
        R1: { supplier_part: 'C25804' },
        C1: { supplier_part: 'C14663' },
        D1: { supplier_part: 'C83333' },
        U1: { supplier_part: 'C12345678' }, // unknown polarized IC
      },
      placements: {
        R1: { xMm: 10.8, yMm: 10, layer: 1, rotation: 0 },
        C1: { xMm: 10.8, yMm: 20, layer: 1, rotation: 0 },
        D1: { xMm: 20, yMm: 15, layer: 1, rotation: 0 },
        U1: { xMm: 35.75, yMm: 15, layer: 1, rotation: 0 },
      },
    };
    const bomPath = path.join(fx.dir, 'bom-sparse.csv');
    fs.writeFileSync(
      bomPath,
      'Designator,Quantity,Supplier Part\nR1,1,C25804\nC1,1,C14663\nD1,1,C83333\nU1,1,C12345678\n',
      'utf8',
    );
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: bomPath, cplCsv: fx.cplPath });
    const res = crossCheck({ pack, snapshot: sparse });
    assert.equal(res.status, 'incomplete');
    assert.equal(res.findings.length, 0);
    const skippedIds = res.skippedChecks.map(s => s.checkId);
    assert.ok(skippedIds.includes('MFG-001'));
    assert.ok(skippedIds.includes('MFG-006'));
    assert.ok(skippedIds.includes('MFG-013'));
    assert.ok(skippedIds.includes('MFG-025-pads'));
    assert.ok(skippedIds.includes('MFG-018:U1'));
    assert.ok(skippedIds.includes('MFG-019:D1'));
    for (const s of res.skippedChecks) assert.equal(s.evidenceSource, 'unverified');
  } finally {
    fx.cleanup();
  }
});

test('Report writer emits diff.json, report.md, and zero-external-link report.html with provenance notice', () => {
  const fx = makeFixture({ d1CplRot: 180 });
  const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-report-'));
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
    const res = crossCheck({ pack, snapshot: fx.snapshot });
    const files = writeReportsToRunDir(runDir, res);
    assert.deepEqual(files, ['diff.json', 'report.html', 'report.md']);
    const html = fs.readFileSync(path.join(runDir, 'report.html'), 'utf8');
    assert.doesNotMatch(html, /https?:\/\//i, 'report.html must contain zero external URLs');
    assert.match(html, /Provenance Notice/);
    assert.match(html, /MFG-018/);
    assert.match(html, /Closest Different Nets<\/div><div class="val">(at most [\d.]+ mm|&gt; 0\.2 mm)</);
    assert.match(html, /prefers-color-scheme:\s*dark/, 'report.html must provide dark mode styles');
    const md = fs.readFileSync(path.join(runDir, 'report.md'), 'utf8');
    assert.match(md, /Suggestion|Adjust CPL rotation/i, 'report.md must include actionable suggestions');
  } finally {
    fx.cleanup();
    fs.rmSync(runDir, { recursive: true, force: true });
  }
});

test('Edge cases: mil polygon outline, NaN coords/tolerances, prototype ref, IC sch-only unverified, reversed LED, Markdown/HTML escaping', () => {
  const fx = makeFixture();
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });

    // 1. Snapshot with mil polygon boardOutline (50 x 30 mm in mil = 1968.5039 x 1181.1024 mil) must pass MFG-006
    const milSnap = structuredClone(fx.snapshot);
    milSnap.coordUnit = 'mil';
    milSnap.boardOutline = [
      { x: 0, y: 0 },
      { x: 50 / 0.0254, y: 0 },
      { x: 50 / 0.0254, y: 30 / 0.0254 },
      { x: 0, y: 30 / 0.0254 },
    ];
    const milRes = crossCheck({ pack, snapshot: milSnap });
    assert.equal(milRes.status, 'pass', JSON.stringify(milRes.findings));

    // 2. Invalid/negative/NaN tolerances must throw instead of silently disabling checks
    assert.throws(() => crossCheck({ pack, snapshot: fx.snapshot, tolerances: { outlineMm: Number.NaN } }), /tolerance/i);
    assert.throws(() => crossCheck({ pack, snapshot: fx.snapshot, tolerances: { cplPosMm: -0.1 } }), /tolerance/i);

    // 3. Corrupted NaN/empty snapshot placement coordinate must trigger MFG-016 (not silently pass)
    const nanSnap = structuredClone(fx.snapshot);
    nanSnap.placements.R1.xMm = 'bad';
    const nanRes = crossCheck({ pack, snapshot: nanSnap });
    assert.ok(nanRes.findings.some(f => f.ruleId === 'MFG-016' && f.designators.includes('R1')));

    // 4. Polarized IC with ONLY schematic nets (no pcbNets, no pads) must record MFG-019:U1 as unverified
    const schOnlySnap = structuredClone(fx.snapshot);
    delete schOnlySnap.placements.U1.pads;
    const schOnlyRes = crossCheck({ pack, snapshot: schOnlySnap });
    assert.ok(
      schOnlyRes.skippedChecks.some(s => s.checkId === 'MFG-019:U1' && s.evidenceSource === 'unverified'),
      JSON.stringify(schOnlyRes.skippedChecks),
    );

    // 5. Reversed LED directly across VBUS (cathode) and GND (anode) must trigger MFG-019
    const ledSnap = structuredClone(fx.snapshot);
    ledSnap.parts.D1 = { supplier_part: 'C72043', footprint: 'LED_0603' };
    ledSnap.placements.D1.footprint = 'LED_0603';
    // D1.1 (cathode) is on VBUS, D1.2 (anode) is on GND -> reverse-biased LED
    const ledRes = crossCheck({ pack, snapshot: ledSnap });
    assert.ok(ledRes.findings.some(f => f.ruleId === 'MFG-019' && f.designators.includes('D1')));

    // 6. Prototype key designator ("constructor") in BOM/CPL must be caught as unexpected (MFG-011/015), not crash or match Function
    const protoBomPath = path.join(fx.dir, 'proto-bom.csv');
    fs.writeFileSync(
      protoBomPath,
      'Designator,Quantity,Supplier Part,Footprint\nR1,1,C25804,R0603\nC1,1,C14663,C0603\nD1,1,C83333,SMB\nU1,1,C2909890,DFN-4\nconstructor,1,C25804,R0603\n',
      'utf8',
    );
    const protoPack = inspectPack({ gerberZip: fx.zipPath, bomCsv: protoBomPath, cplCsv: fx.cplPath });
    const protoRes = crossCheck({ pack: protoPack, snapshot: fx.snapshot });
    assert.ok(protoRes.findings.some(f => f.ruleId === 'MFG-011' && f.designators.includes('constructor')));

    // 7. Special HTML & Markdown characters (pipe, newline, <script>) in findings must be safely escaped
    const xssBomPath = path.join(fx.dir, 'xss-bom.csv');
    fs.writeFileSync(
      xssBomPath,
      'Designator,Quantity,Supplier Part,Footprint\n"R1",1,"<script>alert(1)</script>|pipe\nline2","R0603"\nC1,1,C14663,C0603\nD1,1,C83333,SMB\nU1,1,C2909890,DFN-4\n',
      'utf8',
    );
    const xssPack = inspectPack({ gerberZip: fx.zipPath, bomCsv: xssBomPath, cplCsv: fx.cplPath });
    const xssRes = crossCheck({ pack: xssPack, snapshot: fx.snapshot });
    const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-xss-'));
    try {
      writeReportsToRunDir(runDir, xssRes);
      const html = fs.readFileSync(path.join(runDir, 'report.html'), 'utf8');
      assert.doesNotMatch(html, /<script>/i);
      assert.match(html, /&lt;script&gt;/);
      const md = fs.readFileSync(path.join(runDir, 'report.md'), 'utf8');
      const mfg12Line = md.split('\n').find(l => l.includes('MFG-012'));
      assert.ok(mfg12Line, 'MFG-012 row present in report.md');
      assert.match(mfg12Line, /\\\|pipe/, 'pipe must be escaped in Markdown table cell');
      assert.ok(mfg12Line.includes('line2'), 'embedded newline must not split Markdown table row');
    } finally {
      fs.rmSync(runDir, { recursive: true, force: true });
    }
    // 8. G85 routed slot whose center is inside board outline but endpoint protrudes outside must trigger MFG-023
    const slotZip = path.join(fx.dir, 'slot-oob.zip');
    const slotDrl = 'M48\nMETRIC,TZ,000.000\nT01C1.000\n%\nG90\nT01\nX46000Y15000G85X52000Y15000\nM30\n';
    fs.writeFileSync(
      slotZip,
      buildZipBuffer([
        ['Gerber_TopLayer.GTL', copperGerber([[10, 10]])],
        ['Gerber_BottomLayer.GBL', copperGerber([[15, 15]])],
        ['Gerber_TopSolderMaskLayer.GTS', copperGerber([[10, 10]])],
        ['Gerber_BottomSolderMaskLayer.GBS', copperGerber([[15, 15]])],
        ['Gerber_BoardOutlineLayer.GKO', rectOutlineGerber(50, 30)],
        ['Drill_NPTH_Through.DRL', slotDrl],
      ]),
    );
    const slotPack = inspectPack({ gerberZip: slotZip });
    const slotRes = crossCheck({ pack: slotPack, snapshot: { coordUnit: 'mm', layerCount: 2, boardOutline: { widthMm: 50, heightMm: 30 } } });
    assert.ok(slotRes.findings.some(f => f.ruleId === 'MFG-023'), JSON.stringify(slotRes.findings));
  } finally {
    fx.cleanup();
  }
});

test('a via in both the plated and the via drill file counts once, as JLCEDA exports it (#345)', () => {
  const check = overrides => {
    const fx = makeFixture(overrides);
    try {
      const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
      return crossCheck({ pack, snapshot: fx.snapshot }).findings.map(f => f.ruleId).filter(r => /^MFG-00[789]$|^MFG-022$/.test(r)).sort();
    } finally {
      fx.cleanup();
    }
  };
  const vias = [{ xMm: 15, yMm: 15, holeMm: 0.3 }, { xMm: 25, yMm: 15, holeMm: 0.3 }];
  const pad = { xMm: 40, yMm: 10, holeMm: 0.5 };
  // Plated file has every hole (pad and both vias); the via file repeats the vias.
  const holes = [...vias, pad];
  assert.deepEqual(check({ snapshotHoles: holes, pthHoles: holes, exportedVias: vias }), []);
  // A via only in the via file still counts.
  assert.deepEqual(check({ snapshotHoles: holes, pthHoles: [vias[0], pad], exportedVias: vias }), []);
  // Real extra hole: in the via file only, not on the board.
  assert.deepEqual(check({ snapshotHoles: holes, pthHoles: holes, exportedVias: [...vias, { xMm: 30, yMm: 20, holeMm: 0.3 }] }), ['MFG-007', 'MFG-009']);
  // Real missing hole: on the board, in neither file.
  assert.deepEqual(check({ snapshotHoles: [...holes, { xMm: 30, yMm: 20, holeMm: 0.3 }], pthHoles: holes, exportedVias: vias }), ['MFG-007', 'MFG-008']);
  // A hole repeated inside one file is still a duplicate, in the plated file or in the via file.
  assert.deepEqual(check({ snapshotHoles: holes, pthHoles: holes, exportedVias: [...vias, vias[1]] }), ['MFG-007', 'MFG-009']);
  assert.deepEqual(check({ snapshotHoles: holes, pthHoles: [...holes, pad], exportedVias: vias }), ['MFG-007', 'MFG-009']);
  // The case 1 board from #345: 9 holes, the three 0.3048 mm vias listed in both files.
  const case1Vias = [{ xMm: 15.748, yMm: 22.86 }, { xMm: 21.07336, yMm: 4.572 }, { xMm: 24.62611, yMm: 4.572 }].map(v => ({ ...v, holeMm: 0.3048 }));
  const case1Pads = [5, 10, 30, 35, 40, 45].map(x => ({ xMm: x, yMm: 26, holeMm: 0.5 }));
  const case1 = [...case1Vias, ...case1Pads];
  assert.deepEqual(check({ snapshotHoles: case1, pthHoles: case1, exportedVias: case1Vias }), []);
  // Same place, different size: not the same hole.
  const resized = check({ snapshotHoles: holes, pthHoles: holes, exportedVias: [vias[0], { ...vias[1], holeMm: 0.5 }] });
  assert.ok(resized.includes('MFG-007') && resized.includes('MFG-009'), resized.join());
});

test('the red 0603 LED C2286 takes JLCEDA\'s own footprint name, and a wrong size is still caught (#345)', () => {
  const footprintFindings = footprint => {
    const fx = makeFixture();
    try {
      const bom = [
        ['Designator', 'Quantity', 'Supplier Part', 'Footprint'],
        ['R1', '1', 'C25804', 'R0603'],
        ['C1', '1', 'C14663', 'C0603'],
        ['D1', '1', 'C83333', 'SMB'],
        ['U1', '1', 'C2909890', 'DFN-4'],
        ['LED1', '1', 'C2286', footprint],
      ];
      fs.writeFileSync(fx.bomPath, utf16Tsv(bom));
      const snapshot = { ...fx.snapshot, parts: { ...fx.snapshot.parts, LED1: { supplier_part: 'C2286', footprint } } };
      const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
      return crossCheck({ pack, snapshot }).findings.filter(f => f.ruleId === 'MFG-013' && JSON.stringify(f).includes('LED1'));
    } finally {
      fx.cleanup();
    }
  };
  assert.deepEqual(footprintFindings('LED-SMD_L1.6-W0.8-R-RD'), []);
  assert.deepEqual(footprintFindings('LED_0603'), []);
  assert.equal(footprintFindings('LED-SMD_L1.0-W0.5-R-RD').length, 1);
  assert.equal(footprintFindings('LED-SMD_L2.0-W1.25-R-RD').length, 1);
});

test('a finding rests on its parts and where they sit; the whole check names nothing (#357)', () => {
  const evidence = suggestedEvidence([
    { ruleId: 'MFG-011', title: 'BOM quantity', designators: ['R2', 'R1', 'R1'] },
    { ruleId: 'MFG-007', title: 'drill count', designators: [] },
    { ruleId: 'MFG-012', title: 'too many', designators: Array.from({ length: 129 }, (_, i) => `C${i}`) },
  ]);
  assert.deepEqual(evidence, [
    {
      subject: 'BOM quantity',
      verdict: 'fail',
      reference: 'mfg_cross_check MFG-011',
      files: [],
      dependsOn: ['part:R1', 'part:R2', 'placement:R1', 'placement:R2'],
    },
    // Without dependsOn the host lets no "pass" of this run through (#452).
    { subject: 'drill count', verdict: 'fail', reference: 'mfg_cross_check MFG-007', files: [] },
    { subject: 'too many', verdict: 'fail', reference: 'mfg_cross_check MFG-012', files: [] },
    { reference: 'mfg_cross_check', files: [] },
  ]);
});

test('what the list leaves out and what was not checked is said (#452)', () => {
  const skipped = [{ checkId: 'MFG-014', reason: 'no BOM' }, { checkId: 'MFG-014', reason: 'no CPL' }, { checkId: 'MFG-020', reason: 'x' }];
  const evidence = suggestedEvidence([], [], { unlisted: 3, skipped });
  assert.deepEqual(evidence, [
    { subject: '另有 3 条 P0/P1 发现没列在这里，见 diff.json', verdict: 'fail', reference: 'mfg_cross_check', files: [] },
    { subject: '没做的检查：MFG-014、MFG-020', verdict: 'unverified', reference: 'mfg_cross_check', files: [], dependsOn: [] },
    { reference: 'mfg_cross_check', files: [] },
  ]);
});

test('every suggestion names the exports it read, so a new export expires it (#357)', () => {
  const exports = [
    { path: '/p/fab/gerber.zip', sha256: 'a'.repeat(64) },
    { path: 'C:\\p\\fab\\bom.csv', sha256: 'b'.repeat(64) },
  ];
  const evidence = suggestedEvidence([{ ruleId: 'MFG-011', title: 'BOM quantity', designators: ['R1'] }], exports);
  const files = ['/p/fab/gerber.zip', 'C:\\p\\fab\\bom.csv'];
  const read = `gerber.zip:${'a'.repeat(12)}, bom.csv:${'b'.repeat(12)}`;
  assert.deepEqual(evidence[0].files, files);
  assert.equal(evidence[0].reference, `mfg_cross_check MFG-011 (${read})`);
  assert.deepEqual(evidence[1], { reference: `mfg_cross_check (${read})`, files });
});

test('the exports read are hashed, a Gerber directory file by file (#357)', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-exports-'));
  try {
    const gerbers = path.join(dir, 'gerber');
    fs.mkdirSync(path.join(gerbers, 'sub'), { recursive: true });
    fs.writeFileSync(path.join(gerbers, 'b.GTL'), 'top');
    fs.writeFileSync(path.join(gerbers, 'a.GBL'), 'bottom');
    fs.writeFileSync(path.join(dir, 'bom.csv'), 'Designator');
    const sha = text => crypto.createHash('sha256').update(text).digest('hex');
    assert.deepEqual(exportsRead({ gerberDir: gerbers, bomCsv: path.join(dir, 'bom.csv'), cplCsv: null }), [
      { path: path.join(gerbers, 'a.GBL'), sha256: sha('bottom') },
      { path: path.join(gerbers, 'b.GTL'), sha256: sha('top') },
      { path: path.join(dir, 'bom.csv'), sha256: sha('Designator') },
    ]);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("C2286 is read by its own symbol, where pin 2 is the cathode: a right LED is not called reversed (#373)", () => {
  const library = JSON.parse(fs.readFileSync(new URL('../../eda-jlceda/tests/fixtures/case1-library.json', import.meta.url), 'utf8')).library;
  const pins = Object.fromEntries(library.C2286.pins.map(p => [p.pinName, p.pinNumber]));
  const baseline = JSON.parse(fs.readFileSync(new URL('../lib/polarity-baselines.json', import.meta.url), 'utf8')).parts.C2286;
  assert.deepEqual([baseline.cathodePin, baseline.anodePin], [pins.K, pins.A]);

  const reversed = swapped => {
    const fx = makeFixture({ d1SwappedNets: swapped });
    try {
      const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
      const snapshot = structuredClone(fx.snapshot);
      // D1.1 is on VBUS and D1.2 on GND, or the other way round when swapped.
      snapshot.parts.D1 = { supplier_part: 'C2286', footprint: 'LED_0603' };
      snapshot.placements.D1.footprint = 'LED_0603';
      return crossCheck({ pack, snapshot }).findings.filter(f => f.ruleId === 'MFG-019');
    } finally {
      fx.cleanup();
    }
  };
  assert.deepEqual(reversed(false), []);
  const findings = reversed(true);
  assert.equal(findings.length > 0, true);
  // Read off the part, so not said to be assumed.
  assert.equal(findings.some(f => /assumed/.test(f.observation)), false);
});

test('a pin assignment nobody read off the part is said to be assumed (#373)', () => {
  const fx = makeFixture({ d1SwappedNets: true });
  try {
    const pack = inspectPack({ gerberZip: fx.zipPath, bomCsv: fx.bomPath, cplCsv: fx.cplPath });
    const [finding] = crossCheck({ pack, snapshot: fx.snapshot }).findings.filter(f => f.ruleId === 'MFG-019' && f.observation.includes('cathode'));
    assert.match(finding.observation, /assumed, not read off this part/);
  } finally {
    fx.cleanup();
  }
});
