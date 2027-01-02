// Comprehensive TDD test suite for JLCPCB DFM pre-check engine (DFM-001 through DFM-010):
// - Byte-for-byte sync with plugins/pack-stackup-jlcpcb/jlcpcb-dfm-limits.json
// - Positive, negative, and exact-boundary (measured == limit passes) tests for every rule
// - All 7 #525 review corrections (BGA fanout, pad-to-track, SMD pad-to-pad, routed >6.3mm,
//   1-layer NPTH only, castellated exclusion, solder mask bridge on copper pads, inferred labeling)
// - Real Case 1 JLCEDA board (0 false-positive errors + timing)
// - Synthetic bad board (deliberate spacing, drill, annular ring errors with exact coords & layers)
// - Pack version / limit change staleness detection
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildZipBuffer } from '../lib/zip.mjs';
import { inspectPack } from '../lib/crosscheck.mjs';
import {
  BUNDLED_LIMITS_PATH,
  DFM_DISCLAIMER,
  checkDfmStaleness,
  dfmCheck,
  dfmSuggestedEvidence,
  formatDfmMarkdown,
  loadDfmLimits,
} from '../lib/dfm.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const PACK_LIMITS_JSON = path.resolve(HERE, '..', '..', 'pack-stackup-jlcpcb', 'jlcpcb-dfm-limits.json');
const CASE1_MFG_DIR = path.resolve(HERE, '..', '..', '..', 'testcases', '01-mcu-sht40-board', 'fixtures', 'export', 'mfg');

/** Convert mm to Gerber 4.5 integer coordinate string (FSLAX45Y45, MOMM). */
const g = mm => String(Math.round(mm * 1e5));

/** Build a clean RS-274X Gerber file in mm (FSLAX45Y45). */
function gerber(apertures, body) {
  const header = ['%FSLAX45Y45*%', '%MOMM*%', ...apertures.map(([d, def]) => `%ADD${d}${def}*%`), 'G75*'];
  return `${header.join('\n')}\n${body.join('\n')}\nM02*\n`;
}

/** Build a standard closed rectangular board outline with 0.254 mm stroke. */
function rectOutline(w = 40, h = 30, stroke = 0.254) {
  return gerber(
    [[10, `C,${stroke}`]],
    [
      'D10*',
      `G01X${g(0)}Y${g(0)}D02*`,
      `G01X${g(w)}Y${g(0)}D01*`,
      `G01X${g(w)}Y${g(h)}D01*`,
      `G01X${g(0)}Y${g(h)}D01*`,
      `G01X${g(0)}Y${g(0)}D01*`,
    ],
  );
}

/** Build an Excellon metric file with explicit decimals (matching JLCEDA format). */
function excellon(tools, hits) {
  const lines = ['M48', 'METRIC,LZ,0000.00000'];
  for (const [id, diam] of tools) lines.push(`T${String(id).padStart(2, '0')}C${diam.toFixed(5)}`);
  lines.push('%', 'G05', 'G90');
  for (const h of hits) lines.push(h);
  lines.push('M30');
  return `${lines.join('\n')}\n`;
}

/** Inspect an in-memory set of Gerber/Excellon files packed into a temporary ZIP. */
function runDfmOnFiles(fileEntries, opts = {}) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mfg-dfm-test-'));
  try {
    const zipPath = path.join(tmpDir, 'board.zip');
    fs.writeFileSync(zipPath, buildZipBuffer(fileEntries));
    const pack = inspectPack({ gerberZip: zipPath });
    return dfmCheck({ pack, ...opts });
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

/** Build a minimal passing 2-layer board and allow callers to replace/add files. */
function baseBoard(overrides = {}) {
  const files = {
    'Gerber_BoardOutlineLayer.GKO': rectOutline(40, 30),
    'Gerber_TopLayer.GTL': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'R,1.00X1.00']],
      ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(10)}Y${g(5)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`],
    ),
    'Gerber_BottomLayer.GBL': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60']],
      ['D11*', `X${g(20)}Y${g(15)}D03*`],
    ),
    'Gerber_TopSolderMaskLayer.GTS': gerber([[12, 'R,1.10X1.10']], []),
    'Gerber_BottomSolderMaskLayer.GBS': gerber([[12, 'R,1.10X1.10']], []),
    'Gerber_TopSilkscreenLayer.GTO': gerber(
      [[10, 'C,0.20']],
      ['D10*', `X${g(30)}Y${g(25)}D02*`, `X${g(35)}Y${g(25)}D01*`],
    ),
    'Drill_PTH_Through_Via.DRL': excellon([[1, 0.30]], ['T01', 'X20.0Y15.0']),
    ...overrides,
  };
  return Object.entries(files).filter(([, v]) => v !== null);
}

// ---------------------------------------------------------------------------
// 1. Pack sync test (byte-for-byte equality with pack-stackup-jlcpcb)
// ---------------------------------------------------------------------------
test('bundled jlcpcb-dfm-limits.json stays byte-for-byte in sync with pack-stackup-jlcpcb', () => {
  const mfgBuf = fs.readFileSync(BUNDLED_LIMITS_PATH);
  assert.ok(!mfgBuf.includes(0x0d), 'bundled limits must use LF line endings');
  assert.ok(!(mfgBuf[0] === 0xef && mfgBuf[1] === 0xbb && mfgBuf[2] === 0xbf), 'no UTF-8 BOM');
  if (!fs.existsSync(PACK_LIMITS_JSON)) return;
  const packBuf = fs.readFileSync(PACK_LIMITS_JSON);
  assert.equal(Buffer.compare(mfgBuf, packBuf), 0, 'mfg-check limits must be byte-for-byte identical to pack-stackup-jlcpcb');
});

// ---------------------------------------------------------------------------
// 2. DFM-001: Trace width (pos/neg/boundary + 2oz + 4L BGA fanout + inner 0.5oz inferred)
// ---------------------------------------------------------------------------
test('DFM-001 trace width: positive, exact boundary, negative, BGA fanout, and inferred inner 0.5 oz', () => {
  const withTrace = (w, extra = {}, opts = {}) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, `C,${w}`], [11, 'C,0.60']],
          ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(15)}Y${g(5)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`],
        ),
        ...extra,
      }),
      opts,
    );

  // 2L 1oz: limit 0.10 mm
  assert.equal(withTrace(0.15).findings.filter(f => f.ruleId === 'DFM-001').length, 0);
  assert.equal(withTrace(0.10).findings.filter(f => f.ruleId === 'DFM-001').length, 0, 'exact boundary 0.10 mm must pass');
  const fail1 = withTrace(0.095).findings.filter(f => f.ruleId === 'DFM-001');
  assert.equal(fail1.length, 1);
  assert.equal(fail1[0].severity, 'error');
  assert.equal(fail1[0].evidenceLevel, 'tool');
  assert.equal(fail1[0].measured, 0.095);
  assert.equal(fail1[0].limit, 0.1);
  assert.equal(fail1[0].limitSource.inferred, false);

  // 2L 2oz: limit 0.16 mm
  assert.equal(withTrace(0.16, {}, { copperOz: 2 }).findings.filter(f => f.ruleId === 'DFM-001').length, 0);
  assert.equal(withTrace(0.15, {}, { copperOz: 2 }).findings.filter(f => f.ruleId === 'DFM-001' && f.severity === 'error').length, 1);

  // 4L BGA fanout (#525 point #2): 3x3 circular pads (0.30 mm @ 0.8 mm pitch) around (10..11.6, 10..11.6)
  const bgaPads = [];
  for (let ix = 0; ix < 3; ix++) {
    for (let iy = 0; iy < 3; iy++) {
      bgaPads.push(`X${g(10 + ix * 0.8)}Y${g(10 + iy * 0.8)}D03*`);
    }
  }
  const make4LBga = (fanoutW, outsideW) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, `C,${fanoutW}`], [11, 'C,0.60'], [12, 'C,0.30'], [13, `C,${outsideW}`]],
          [
            'D12*', ...bgaPads,
            'D10*', `X${g(10)}Y${g(10)}D02*`, `X${g(10.4)}Y${g(10.4)}D01*`,
            'D13*', `X${g(30)}Y${g(5)}D02*`, `X${g(35)}Y${g(5)}D01*`,
            'D11*', `X${g(20)}Y${g(15)}D03*`,
          ],
        ),
        'Gerber_InnerLayer1.G1': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(20)}D02*`, `X${g(15)}Y${g(20)}D01*`]),
        'Gerber_InnerLayer2.G2': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(22)}D02*`, `X${g(15)}Y${g(22)}D01*`]),
      }),
      { layers: 4, copperOz: 1, innerCopperOz: 1 },
    );

  // Exact BGA boundary 0.0762 mm inside BGA passes; 0.08 mm inside BGA passes; outside 0.09 mm passes
  assert.equal(make4LBga(0.0762, 0.09).findings.filter(f => f.ruleId === 'DFM-001').length, 0);
  assert.equal(make4LBga(0.08, 0.09).findings.filter(f => f.ruleId === 'DFM-001').length, 0);
  // Below 0.0762 mm inside BGA fails
  assert.equal(make4LBga(0.07, 0.09).findings.filter(f => f.ruleId === 'DFM-001' && f.severity === 'error').length, 1);
  // 0.08 mm OUTSIDE BGA fails against 0.09 mm general 4L limit
  assert.equal(make4LBga(0.08, 0.08).findings.filter(f => f.ruleId === 'DFM-001' && f.severity === 'error').length, 1);

  // Inner 0.5 oz (#525 point #7): marked inferred -> review/unverified, NEVER official error
  const innerInferred = runDfmOnFiles(
    baseBoard({
      'Gerber_InnerLayer1.G1': gerber([[10, 'C,0.08']], ['D10*', `X${g(5)}Y${g(20)}D02*`, `X${g(15)}Y${g(20)}D01*`]),
      'Gerber_InnerLayer2.G2': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(22)}D02*`, `X${g(15)}Y${g(22)}D01*`]),
    }),
    { layers: 4, copperOz: 1, innerCopperOz: 0.5 },
  );
  const fInner = innerInferred.findings.filter(f => f.ruleId === 'DFM-001');
  assert.equal(fInner.length, 1);
  assert.equal(fInner[0].severity, 'review');
  assert.equal(fInner[0].evidenceLevel, 'unverified');
  assert.equal(fInner[0].limitSource.inferred, true);
});

// ---------------------------------------------------------------------------
// 3. DFM-002: Trace spacing, pad-to-track (std & BGA), and SMD pad-to-pad
// ---------------------------------------------------------------------------
test('DFM-002 spacing: track-to-track, pad-to-track, BGA pad-to-track, SMD pad-to-pad, and same-net immunity', () => {
  // Track-to-track (two 0.20 mm parallel tracks -> center spacing = 0.20 + gap)
  const trackGap = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.60']],
          [
            'D10*',
            `X${g(5)}Y${g(5)}D02*`, `X${g(15)}Y${g(5)}D01*`,
            `X${g(5)}Y${g(5 + 0.20 + gap)}D02*`, `X${g(15)}Y${g(5 + 0.20 + gap)}D01*`,
            'D11*', `X${g(20)}Y${g(15)}D03*`,
          ],
        ),
      }),
    );

  assert.equal(trackGap(0.15).findings.filter(f => f.ruleId === 'DFM-002').length, 0);
  assert.equal(trackGap(0.10).findings.filter(f => f.ruleId === 'DFM-002').length, 0, 'exact 0.10 mm boundary passes');
  const tFail = trackGap(0.08).findings.filter(f => f.ruleId === 'DFM-002');
  assert.equal(tFail.length, 1);
  assert.equal(tFail[0].severity, 'error');
  assert.ok(Math.abs(tFail[0].measured - 0.08) < 0.002);

  // Pad-to-track (#525 point #3): 1.0x1.0 mm SMD pad at (10,10) (top edge y=10.5), 0.20 mm track at y = 10.5 + 0.10 + gap
  const padTrackGap = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'R,1.00X1.00']],
          [
            'D12*', `X${g(10)}Y${g(10)}D03*`,
            'D10*', `X${g(8)}Y${g(10.6 + gap)}D02*`, `X${g(12)}Y${g(10.6 + gap)}D01*`,
            'D11*', `X${g(20)}Y${g(15)}D03*`,
          ],
        ),
      }),
    );
  assert.equal(padTrackGap(0.10).findings.filter(f => f.ruleId === 'DFM-002').length, 0, 'pad-to-track exact 0.10 mm passes');
  assert.equal(padTrackGap(0.085).findings.filter(f => f.ruleId === 'DFM-002' && f.severity === 'error').length, 1);

  // SMD pad-to-pad different net (#525 point #3): two 1.0x1.0 mm pads separated by `gap`
  const smdGap = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[11, 'C,0.60'], [12, 'R,1.00X1.00']],
          [
            'D12*', `X${g(10)}Y${g(10)}D03*`, `X${g(10 + 1.0 + gap)}Y${g(10)}D03*`,
            'D11*', `X${g(20)}Y${g(15)}D03*`,
          ],
        ),
      }),
    );
  assert.equal(smdGap(0.15).findings.filter(f => f.ruleId === 'DFM-002').length, 0, 'SMD pad-to-pad exact 0.15 mm passes');
  const smdFail = smdGap(0.13).findings.filter(f => f.ruleId === 'DFM-002');
  assert.equal(smdFail.length, 1);
  assert.equal(smdFail[0].severity, 'error');
  assert.equal(smdFail[0].limit, 0.15);

  // Same-net SMD pads joined via a track on the same layer must NOT trigger DFM-002
  const sameNet = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'R,1.00X1.00']],
        [
          'D12*', `X${g(10)}Y${g(10)}D03*`, `X${g(11.10)}Y${g(10)}D03*`,
          'D10*', `X${g(10)}Y${g(10)}D02*`, `X${g(11.10)}Y${g(10)}D01*`,
          'D11*', `X${g(20)}Y${g(15)}D03*`,
        ],
      ),
    }),
  );
  assert.equal(sameNet.findings.filter(f => f.ruleId === 'DFM-002').length, 0);

  // BGA pad-to-track (#525 point #3: 0.09 mm locally for BGA pads) & 4L BGA fanout track spacing (0.0762 mm)
  const bgaPads = [];
  for (let ix = 0; ix < 3; ix++) {
    for (let iy = 0; iy < 3; iy++) {
      bgaPads.push(`X${g(10 + ix * 0.8)}Y${g(10 + iy * 0.8)}D03*`);
    }
  }
  // BGA pad (diam 0.30, r=0.15) at (10,10); track (w=0.08, r=0.04) at y = 10 + 0.15 + 0.04 + padTrackGap
  const bgaPadTrack = padTrackGap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.08'], [11, 'C,0.60'], [12, 'C,0.30']],
          [
            'D12*', ...bgaPads,
            'D10*', `X${g(9.8)}Y${g(10 + 0.19 + padTrackGap)}D02*`, `X${g(10.2)}Y${g(10 + 0.19 + padTrackGap)}D01*`,
            'D11*', `X${g(20)}Y${g(15)}D03*`,
          ],
        ),
        'Gerber_InnerLayer1.G1': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(25)}D02*`, `X${g(15)}Y${g(25)}D01*`]),
        'Gerber_InnerLayer2.G2': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(27)}D02*`, `X${g(15)}Y${g(27)}D01*`]),
      }),
      { layers: 4, copperOz: 1, innerCopperOz: 1 },
    );
  assert.equal(bgaPadTrack(0.09).findings.filter(f => f.ruleId === 'DFM-002').length, 0, 'BGA pad-to-track exact 0.09 mm passes');
  assert.equal(bgaPadTrack(0.08).findings.filter(f => f.ruleId === 'DFM-002' && f.severity === 'error').length, 1);

  // On 4L 2 oz outer copper (eff.limit = 0.15 mm), 1 oz BGA relaxations (0.0762 / 0.09 mm) MUST NOT bypass 0.15 mm!
  const bga2oz = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[10, 'C,0.08'], [11, 'C,0.60'], [12, 'C,0.30']],
        [
          'D12*', ...bgaPads,
          'D10*', `X${g(9.8)}Y${g(10 + 0.19 + 0.09)}D02*`, `X${g(10.2)}Y${g(10 + 0.19 + 0.09)}D01*`,
          'D11*', `X${g(20)}Y${g(15)}D03*`,
        ],
      ),
      'Gerber_InnerLayer1.G1': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(25)}D02*`, `X${g(15)}Y${g(25)}D01*`]),
      'Gerber_InnerLayer2.G2': gerber([[10, 'C,0.12']], ['D10*', `X${g(5)}Y${g(27)}D02*`, `X${g(15)}Y${g(27)}D01*`]),
    }),
    { layers: 4, copperOz: 2, innerCopperOz: 1 },
  );
  assert.ok(bga2oz.findings.filter(f => f.ruleId === 'DFM-001' && f.severity === 'error').length >= 1, '4L 2oz BGA 0.08 mm trace must fail');
  assert.ok(bga2oz.findings.filter(f => f.ruleId === 'DFM-002' && f.severity === 'error').length >= 1, '4L 2oz BGA 0.09 mm pad-to-track must fail');
});

// ---------------------------------------------------------------------------
// 4. DFM-003: Drill size, routed >6.3mm, microvia, slots & L/W ratio, 1-layer NPTH only, via dedup
// ---------------------------------------------------------------------------
test('DFM-003 drill size: boundaries, routed >6.3mm, microvia, plated slots L/W review, 1L NPTH only, via dedup', () => {
  // Plated hole 2L: 0.15 mm boundary passes, 0.14 mm fails, 8.0 mm (>6.30) is routed (NOT error!)
  const drillBoard = (diam, opts = {}) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber([[11, `C,${diam + 0.5}`]], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'Gerber_BottomLayer.GBL': gerber([[11, `C,${diam + 0.5}`]], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'Drill_PTH_Through_Via.DRL': excellon([[1, diam]], ['T01', 'X20.0Y15.0']),
      }),
      opts,
    );

  assert.equal(drillBoard(0.15).findings.filter(f => f.ruleId === 'DFM-003').length, 0, 'exact 0.15 mm passes');
  assert.equal(drillBoard(0.14).findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);
  assert.equal(drillBoard(8.0).findings.filter(f => f.ruleId === 'DFM-003').length, 0, 'holes > 6.3 mm are routed, NOT violations');

  // Microvia 0.10 mm: passes on <=1.0 mm + ENIG, fails on 1.6 mm + HASL
  assert.equal(drillBoard(0.10, { boardThicknessMm: 1.0, surfaceFinish: 'enig' }).findings.filter(f => f.ruleId === 'DFM-003').length, 0);
  assert.equal(drillBoard(0.10, { boardThicknessMm: 1.6, surfaceFinish: 'hasl' }).findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);

  // NPTH 2L: 0.50 mm passes, 0.45 mm fails
  const npthBoard = diam =>
    runDfmOnFiles(
      baseBoard({
        'Drill_NPTH_Through.DRL': excellon([[1, diam]], ['T01', 'X30.0Y20.0']),
      }),
    );
  assert.equal(npthBoard(0.50).findings.filter(f => f.ruleId === 'DFM-003').length, 0);
  assert.equal(npthBoard(0.45).findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);

  // Plated slot: width 0.50 mm + total length 1.00 mm (L/W=2.0) passes; L/W=1.5 emits review NOT error; width 0.45 mm emits error
  const slotBoard = (w, centerLen) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[11, 'C,0.60'], [12, `O,${(centerLen + w + 0.5).toFixed(3)}X${(w + 0.5).toFixed(3)}`]],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10 + centerLen / 2)}Y${g(15)}D03*`],
        ),
        'Gerber_BottomLayer.GBL': gerber(
          [[11, 'C,0.60'], [12, `O,${(centerLen + w + 0.5).toFixed(3)}X${(w + 0.5).toFixed(3)}`]],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10 + centerLen / 2)}Y${g(15)}D03*`],
        ),
        'Drill_PTH_Through.DRL': excellon(
          [[1, 0.30], [2, w]],
          ['T01', 'X20.0Y15.0', 'T02', `X10.0Y15.0G85X${(10 + centerLen).toFixed(4)}Y15.0`],
        ),
      }),
    );
  const slotPass = slotBoard(0.50, 0.50); // totalLen = 1.00, ratio = 2.0
  assert.equal(slotPass.findings.filter(f => f.ruleId === 'DFM-003').length, 0);
  assert.equal(slotPass.deduplicatedViaCount, 1, 'via in both PTH and Via drill files deduplicated');
  const slotReview = slotBoard(0.80, 0.40); // totalLen = 1.20, ratio = 1.5
  assert.equal(slotReview.findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 0);
  assert.equal(slotReview.findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'review').length, 1);
  const slotFail = slotBoard(0.45, 0.60);
  assert.equal(slotFail.findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);

  // 1-layer board (#525 point #6): NPTH 0.30 mm passes, 0.25 mm fails, plated hole is error!
  const oneLayer = (drillFile, diam) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_BottomLayer.GBL': null,
        'Drill_PTH_Through_Via.DRL': null,
        [drillFile]: excellon([[1, diam]], ['T01', 'X30.0Y20.0']),
      }),
      { layers: 1 },
    );
  assert.equal(oneLayer('Drill_NPTH_Through.DRL', 0.30).findings.filter(f => f.ruleId === 'DFM-003').length, 0);
  assert.equal(oneLayer('Drill_NPTH_Through.DRL', 0.25).findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);
  assert.equal(oneLayer('Drill_PTH_Through.DRL', 0.80).findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'error').length, 1);
});

// ---------------------------------------------------------------------------
// 5. DFM-004: Annular ring (via, PTH 1oz, PTH 2oz, PTH >2oz inferred, padless hole)
// ---------------------------------------------------------------------------
test('DFM-004 annular ring: via & PTH boundaries, inferred >2oz, and padless hole', () => {
  const ringBoard = (drillFile, drillDiam, padDiam, opts = {}) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber([[11, `C,${padDiam}`]], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'Gerber_BottomLayer.GBL': gerber([[11, `C,${padDiam}`]], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'Drill_PTH_Through_Via.DRL': null,
        [drillFile]: excellon([[1, drillDiam]], ['T01', 'X20.0Y15.0']),
      }),
      opts,
    );

  // Via: radial min 0.05 mm -> drill 0.30, pad 0.40 passes; pad 0.38 (ring 0.04) fails
  assert.equal(ringBoard('Drill_PTH_Through_Via.DRL', 0.30, 0.40).findings.filter(f => f.ruleId === 'DFM-004').length, 0);
  assert.ok(ringBoard('Drill_PTH_Through_Via.DRL', 0.30, 0.38).findings.filter(f => f.ruleId === 'DFM-004' && f.severity === 'error').length >= 1);

  // PTH 2L 1oz: radial min 0.18 mm -> drill 1.00, pad 1.36 passes; pad 1.34 (ring 0.17) fails
  assert.equal(ringBoard('Drill_PTH_Through.DRL', 1.00, 1.36).findings.filter(f => f.ruleId === 'DFM-004').length, 0);
  assert.ok(ringBoard('Drill_PTH_Through.DRL', 1.00, 1.34).findings.filter(f => f.ruleId === 'DFM-004' && f.severity === 'error').length >= 1);

  // PTH 2L 2oz: radial min 0.254 mm (official) -> 0.254 passes, 0.24 fails as error
  assert.equal(ringBoard('Drill_PTH_Through.DRL', 1.00, 1.508, { copperOz: 2 }).findings.filter(f => f.ruleId === 'DFM-004').length, 0);
  const f2oz = ringBoard('Drill_PTH_Through.DRL', 1.00, 1.48, { copperOz: 2 }).findings.filter(f => f.ruleId === 'DFM-004');
  assert.ok(f2oz.length >= 1 && f2oz[0].severity === 'error' && f2oz[0].limitSource.inferred === false);

  // PTH 2L 3.5oz (#525 point #7): applying 2+ to >2 oz is inferred -> review/unverified
  const f35oz = ringBoard('Drill_PTH_Through.DRL', 1.00, 1.48, { copperOz: 3.5 }).findings.filter(f => f.ruleId === 'DFM-004');
  assert.ok(f35oz.length >= 1 && f35oz[0].severity === 'review' && f35oz[0].evidenceLevel === 'unverified' && f35oz[0].limitSource.inferred === true);

  // Padless plated hole -> annular ring 0 mm error
  const padless = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber([[10, 'C,0.20']], ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(10)}Y${g(5)}D01*`]),
      'Gerber_BottomLayer.GBL': gerber([[10, 'C,0.20']], ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(10)}Y${g(5)}D01*`]),
      'Drill_PTH_Through_Via.DRL': excellon([[1, 0.30]], ['T01', 'X20.0Y15.0']),
    }),
  );
  assert.equal(padless.findings.filter(f => f.ruleId === 'DFM-004' && f.severity === 'error' && f.measured === 0).length, 2);
});

// ---------------------------------------------------------------------------
// 6. DFM-005: Hole-to-copper clearance (via, PTH outer/inner, NPTH)
// ---------------------------------------------------------------------------
test('DFM-005 hole-to-copper: via, PTH, and NPTH positive, boundary, and negative', () => {
  // Via at (20,15) diam 0.30 (r=0.15) with pad 0.60; separate 0.20 mm track at y = 15 + 0.15 + 0.10 + gap
  const viaClear = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.40']],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D10*', `X${g(18)}Y${g(15 + 0.15 + 0.10 + gap)}D02*`, `X${g(22)}Y${g(15 + 0.15 + 0.10 + gap)}D01*`],
        ),
        'Gerber_BottomLayer.GBL': gerber([[11, 'C,0.40']], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
      }),
    );
  // Note: pad radius 0.20 + track half-width 0.10 = 0.30; at gap=0.20, track center is at 15.45, track bottom at 15.35 (0.20 from hole wall, 0.15 from pad edge)
  assert.equal(viaClear(0.20).findings.filter(f => f.ruleId === 'DFM-005').length, 0, 'exact 0.20 mm via-to-copper passes');
  assert.equal(viaClear(0.18).findings.filter(f => f.ruleId === 'DFM-005' && f.severity === 'error').length, 1);

  // NPTH at (10,15) diam 1.00 (r=0.50); track (w=0.20, r=0.10) at y = 15 + 0.50 + 0.10 + gap
  const npthClear = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.60']],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D10*', `X${g(8)}Y${g(15 + 0.60 + gap)}D02*`, `X${g(12)}Y${g(15 + 0.60 + gap)}D01*`],
        ),
        'Drill_NPTH_Through.DRL': excellon([[1, 1.00]], ['T01', 'X10.0Y15.0']),
      }),
    );
  assert.equal(npthClear(0.20).findings.filter(f => f.ruleId === 'DFM-005').length, 0);
  assert.equal(npthClear(0.15).findings.filter(f => f.ruleId === 'DFM-005' && f.severity === 'error').length, 1);
});

// ---------------------------------------------------------------------------
// 7. DFM-006: Hole-to-hole spacing (via-to-via 0.20 mm, pad-to-pad 0.45 mm)
// ---------------------------------------------------------------------------
test('DFM-006 hole-to-hole: via-to-via and pad-to-pad boundaries and violations', () => {
  // Two 0.30 mm vias -> center dist = 0.30 + gap
  const viaPair = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber([[11, 'C,0.40']], ['D11*', `X${g(10)}Y${g(15)}D03*`, `X${g(10 + 0.30 + gap)}Y${g(15)}D03*`]),
        'Gerber_BottomLayer.GBL': gerber([[11, 'C,0.40']], ['D11*', `X${g(10)}Y${g(15)}D03*`, `X${g(10 + 0.30 + gap)}Y${g(15)}D03*`]),
        'Drill_PTH_Through_Via.DRL': excellon([[1, 0.30]], ['T01', 'X10.0Y15.0', `X${(10.30 + gap).toFixed(4)}Y15.0`]),
      }),
    );
  assert.equal(viaPair(0.20).findings.filter(f => f.ruleId === 'DFM-006').length, 0);
  assert.equal(viaPair(0.18).findings.filter(f => f.ruleId === 'DFM-006' && f.severity === 'error').length, 1);

  // Two 0.80 mm PTH pad holes -> center dist = 0.80 + gap (limit 0.45 mm)
  const pthPair = gap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber([[11, 'C,1.20']], ['D11*', `X${g(10)}Y${g(15)}D03*`, `X${g(10 + 0.80 + gap)}Y${g(15)}D03*`]),
        'Gerber_BottomLayer.GBL': gerber([[11, 'C,1.20']], ['D11*', `X${g(10)}Y${g(15)}D03*`, `X${g(10 + 0.80 + gap)}Y${g(15)}D03*`]),
        'Drill_PTH_Through_Via.DRL': null,
        'Drill_PTH_Through.DRL': excellon([[1, 0.80]], ['T01', 'X10.0Y15.0', `X${(10.80 + gap).toFixed(4)}Y15.0`]),
      }),
    );
  assert.equal(pthPair(0.45).findings.filter(f => f.ruleId === 'DFM-006').length, 0);
  assert.equal(pthPair(0.40).findings.filter(f => f.ruleId === 'DFM-006' && f.severity === 'error').length, 1);
});

// ---------------------------------------------------------------------------
// 8. DFM-007: Copper-to-outline clearance (centerline, routed vs V-Cut, castellated excluded)
// ---------------------------------------------------------------------------
test('DFM-007 outline clearance: centerline distance, V-Cut + thickness, and castellated exclusion', () => {
  // Trace width 0.20 (r=0.10) at y = clear + 0.10 from bottom edge y=0 (GKO has 0.254 mm stroke!)
  const edgeBoard = (clear, opts = {}) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.60']],
          ['D10*', `X${g(5)}Y${g(clear + 0.10)}D02*`, `X${g(15)}Y${g(clear + 0.10)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`],
        ),
      }),
      opts,
    );

  // Routed: 0.20 mm boundary passes even with 0.254 mm GKO stroke; 0.18 mm fails
  assert.equal(edgeBoard(0.20).findings.filter(f => f.ruleId === 'DFM-007').length, 0);
  assert.equal(edgeBoard(0.18).findings.filter(f => f.ruleId === 'DFM-007' && f.severity === 'error').length, 1);

  // V-Cut: 0.40 mm passes, 0.35 mm fails; thickness 0.4 mm (<0.6 mm) fails
  assert.equal(edgeBoard(0.40, { edgeType: 'vcut', boardThicknessMm: 0.6 }).findings.filter(f => f.ruleId === 'DFM-007').length, 0);
  assert.equal(edgeBoard(0.35, { edgeType: 'vcut', boardThicknessMm: 1.6 }).findings.filter(f => f.ruleId === 'DFM-007' && f.severity === 'error').length, 1);
  assert.equal(edgeBoard(0.50, { edgeType: 'vcut', boardThicknessMm: 0.4 }).findings.filter(f => f.ruleId === 'DFM-007' && f.severity === 'error').length, 1);

  // Castellated hole sitting directly on outline y=0 (#525 point #6): excluded from DFM-007,
  // but still checked by DFM-005 against other nets' copper!
  const castellated = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'C,1.20']],
        [
          'D11*', `X${g(20)}Y${g(15)}D03*`,
          'D12*', `X${g(10)}Y${g(0)}D03*`,
          // Other-net track 0.24 mm from the 0.80 mm castellated hole wall (hole r=0.40, pad r=0.60, track r=0.10 -> y=0.74, bottom=0.64)
          'D10*', `X${g(9.5)}Y${g(0.74)}D02*`, `X${g(10.5)}Y${g(0.74)}D01*`,
        ],
      ),
      'Gerber_BottomLayer.GBL': gerber(
        [[11, 'C,0.60'], [12, 'C,1.20']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(0)}D03*`],
      ),
      'Drill_PTH_Through.DRL': excellon([[1, 0.80]], ['T01', 'X10.0Y0.0']),
    }),
  );
  assert.equal(castellated.findings.filter(f => f.ruleId === 'DFM-007').length, 0);
  assert.ok(
    castellated.findings.filter(f => f.ruleId === 'DFM-005' && f.severity === 'error').length >= 1,
    'castellated holes must still be checked for DFM-005 hole-to-copper clearance to other nets',
  );

  // Non-castellated holes strictly inside the board outline whose pads protrude past y=0 MUST fail DFM-007
  const nonCastellatedPth = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber([[11, 'C,0.60'], [12, 'C,1.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(0.54)}D03*`]),
      'Gerber_BottomLayer.GBL': gerber([[11, 'C,0.60'], [12, 'C,1.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(0.54)}D03*`]),
      'Drill_PTH_Through.DRL': excellon([[1, 1.00]], ['T01', 'X10.0Y0.54']),
    }),
  );
  assert.ok(
    nonCastellatedPth.findings.filter(f => f.ruleId === 'DFM-007' && f.severity === 'error').length >= 1,
    '1.0 mm PTH at y=0.54 (strictly inside outline) must not be treated as castellated',
  );
  const nonCastellatedVia = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber([[11, 'C,0.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`, `X${g(10)}Y${g(0.19)}D03*`]),
      'Gerber_BottomLayer.GBL': gerber([[11, 'C,0.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`, `X${g(10)}Y${g(0.19)}D03*`]),
      'Drill_PTH_Through_Via.DRL': excellon([[1, 0.30]], ['T01', 'X20.0Y15.0', 'X10.0Y0.19']),
    }),
  );
  assert.ok(
    nonCastellatedVia.findings.filter(f => f.ruleId === 'DFM-007' && f.severity === 'error').length >= 1,
    '0.30 mm via at y=0.19 (strictly inside outline) must not be treated as castellated',
  );
});

test('a hole the board edge cuts off centre is a defect, not a castellation', () => {
  // r = 0.15, centre 0.10 inside y = 0: the edge cuts the hole, but it is not half a hole.
  for (const [drill, tool] of [['Drill_PTH_Through_Via.DRL', 'via'], ['Drill_PTH_Through.DRL', 'pad']]) {
    const copper = gerber([[11, 'C,0.60']], ['D11*', `X${g(10)}Y${g(0.10)}D03*`]);
    const cut = runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': copper,
        'Gerber_BottomLayer.GBL': copper,
        'Drill_PTH_Through_Via.DRL': null,
        [drill]: excellon([[1, 0.30]], ['T01', 'X10.0Y0.10']),
      }),
    );
    assert.ok(cut.findings.some(f => f.ruleId === 'DFM-007' && f.severity === 'error'), tool);
  }
});

test('a layer a rule cannot read is listed as not checked by that rule', () => {
  const board = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[11, 'C,0.60']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, '%LPC*%', `X${g(5)}Y${g(5)}D03*`, '%LPD*%'],
      ),
    }),
  );
  const skipped = new Set(board.skippedChecks.filter(s => s.reason.includes('Gerber_TopLayer')).map(s => s.ruleId));
  for (const rule of ['DFM-002', 'DFM-004', 'DFM-005', 'DFM-007', 'DFM-010']) {
    assert.ok(skipped.has(rule), `${rule}: ${[...skipped]}`);
  }
  assert.equal(board.status, 'incomplete');
});

test('limits from a file of one\'s own are said so in the evidence', () => {
  const own = JSON.parse(fs.readFileSync(PACK_LIMITS_JSON, 'utf8'));
  own.rules.traceWidth.outer['1-2']['1'] = 0.01;
  const result = runDfmOnFiles(baseBoard(), { limits: own });
  assert.ok(dfmSuggestedEvidence(result, []).every(e => e.reference.includes('自定义限值')));
  const bundled = runDfmOnFiles(baseBoard());
  assert.ok(dfmSuggestedEvidence(bundled, []).every(e => !e.reference.includes('自定义限值')));
});

// ---------------------------------------------------------------------------
// 9. DFM-008: Silkscreen-to-pad (clear >=0.15, review 0<d<0.15 no mask overlap, error on pad/mask overlap)
// ---------------------------------------------------------------------------
test('DFM-008 silkscreen-to-pad: pass >=0.15, review in (0,0.15) without mask overlap, error on pad/mask overlap', () => {
  // Exposed pad: 1.0x1.0 mm at (10,10) (top edge y=10.5); mask opening 1.08x1.08 mm (top edge y=10.54)
  // Silkscreen line (w=0.20, r=0.10) at y = 10.50 + 0.10 + padGap
  const silkBoard = padGap =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[11, 'C,0.60'], [12, 'R,1.00X1.00']],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(10)}D03*`],
        ),
        'Gerber_TopSolderMaskLayer.GTS': gerber([[12, 'R,1.08X1.08']], ['D12*', `X${g(10)}Y${g(10)}D03*`]),
        'Gerber_TopSilkscreenLayer.GTO': gerber(
          [[10, 'C,0.20']],
          ['D10*', `X${g(9)}Y${g(10.60 + padGap)}D02*`, `X${g(11)}Y${g(10.60 + padGap)}D01*`],
        ),
      }),
    );

  // Exact boundary 0.15 mm passes
  assert.equal(silkBoard(0.15).findings.filter(f => f.ruleId === 'DFM-008').length, 0);
  // 0.08 mm from pad (0.04 mm outside mask opening): review/unverified, NOT error!
  const close = silkBoard(0.08).findings.filter(f => f.ruleId === 'DFM-008');
  assert.equal(close.length, 1);
  assert.equal(close[0].severity, 'review');
  assert.equal(close[0].evidenceLevel, 'unverified');
  // 0.02 mm from pad -> overlaps mask opening (0.04 mm expansion) -> error!
  const maskHit = silkBoard(0.02).findings.filter(f => f.ruleId === 'DFM-008');
  assert.equal(maskHit.length, 1);
  assert.equal(maskHit[0].severity, 'error');
  // Direct overlap on copper pad (-0.10 mm) -> error!
  const padHit = silkBoard(-0.10).findings.filter(f => f.ruleId === 'DFM-008');
  assert.equal(padHit.length, 1);
  assert.equal(padHit[0].severity, 'error');

  // Order-independent dedup: close stroke drawn BEFORE overlapping stroke on same pad -> only 1 error, 0 review
  const closeThenOverlap = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[11, 'C,0.60'], [12, 'R,1.00X1.00']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(10)}D03*`],
      ),
      'Gerber_TopSolderMaskLayer.GTS': gerber([[12, 'R,1.08X1.08']], ['D12*', `X${g(10)}Y${g(10)}D03*`]),
      'Gerber_TopSilkscreenLayer.GTO': gerber(
        [[10, 'C,0.20']],
        [
          'D10*',
          // First stroke: 0.08 mm from pad (review)
          `X${g(9)}Y${g(10.68)}D02*`, `X${g(11)}Y${g(10.68)}D01*`,
          // Second stroke: directly over pad (error)
          `X${g(9)}Y${g(10.0)}D02*`, `X${g(11)}Y${g(10.0)}D01*`,
        ],
      ),
    }),
  );
  const fDedup = closeThenOverlap.findings.filter(f => f.ruleId === 'DFM-008');
  assert.equal(fDedup.length, 1);
  assert.equal(fDedup[0].severity, 'error');

  // Clear polarity (%LPC) on silkscreen or solder mask -> skippedChecks (unverified), NOT false-positive error!
  const clearSilk = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[11, 'C,0.60'], [12, 'R,1.00X1.00']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(10)}D03*`],
      ),
      'Gerber_TopSolderMaskLayer.GTS': gerber([[12, 'R,1.08X1.08']], ['D12*', `X${g(10)}Y${g(10)}D03*`]),
      'Gerber_TopSilkscreenLayer.GTO': gerber(
        [[10, 'C,0.20'], [11, 'R,2.00X2.00']],
        ['D10*', `X${g(9)}Y${g(10)}D02*`, `X${g(11)}Y${g(10)}D01*`, '%LPC*%', 'D11*', `X${g(10)}Y${g(10)}D03*`],
      ),
    }),
  );
  assert.equal(clearSilk.findings.filter(f => f.ruleId === 'DFM-008').length, 0);
  assert.ok(clearSilk.skippedChecks.some(s => s.ruleId === 'DFM-008' && s.evidenceLevel === 'unverified'));
  assert.equal(clearSilk.status, 'incomplete');
});

// ---------------------------------------------------------------------------
// 10. DFM-009: Silkscreen line width (unused aperture ignored, filled pin-1 arc dot passes, thin stroke fails)
// ---------------------------------------------------------------------------
test('DFM-009 silkscreen width: boundary 0.15, thin stroke fails, unused aperture & filled arc dot pass', () => {
  const silkWidth = (w, extraBody = [], extraAps = []) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopSilkscreenLayer.GTO': gerber(
          [[10, `C,${w}`], [15, 'C,0.0895'], ...extraAps],
          ['D10*', `X${g(30)}Y${g(25)}D02*`, `X${g(35)}Y${g(25)}D01*`, ...extraBody],
        ),
      }),
    );

  // Exact 0.15 mm passes, unused D15 (0.0895) does not trigger
  assert.equal(silkWidth(0.15).findings.filter(f => f.ruleId === 'DFM-009').length, 0);
  // 0.14 mm fails
  assert.equal(silkWidth(0.14).findings.filter(f => f.ruleId === 'DFM-009' && f.severity === 'error').length, 1);

  // Filled circular arc dot (Case 1 pattern: w=0.07501, r_arc=0.03759 -> outerDiam=0.15019 >= 0.15) passes!
  const filledDotOk = silkWidth(
    0.1524,
    ['D16*', `G01X${g(30)}Y${g(20)}D02*`, `G03X${g(30.07518)}Y${g(20)}I${g(0.03759)}J0D01*`, `G03X${g(30)}Y${g(20)}I${g(-0.03759)}J0D01*`],
    [[16, 'C,0.07501']],
  );
  assert.equal(filledDotOk.findings.filter(f => f.ruleId === 'DFM-009').length, 0);

  // Too-small filled dot (w=0.06, r_arc=0.03 -> outerDiam=0.12 < 0.15) fails!
  const filledDotSmall = silkWidth(
    0.1524,
    ['D16*', `G01X${g(30)}Y${g(20)}D02*`, `G03X${g(30.06)}Y${g(20)}I${g(0.03)}J0D01*`, `G03X${g(30)}Y${g(20)}I${g(-0.03)}J0D01*`],
    [[16, 'C,0.06']],
  );
  assert.equal(filledDotSmall.findings.filter(f => f.ruleId === 'DFM-009' && f.severity === 'error').length, 1);

  // Hollow thin ring (w=0.08, r_arc=0.25 -> NOT filled, ring thickness is 0.08 < 0.15) fails!
  const hollowThin = silkWidth(
    0.1524,
    ['D16*', `G01X${g(30)}Y${g(20)}D02*`, `G03X${g(30.50)}Y${g(20)}I${g(0.25)}J0D01*`, `G03X${g(30)}Y${g(20)}I${g(-0.25)}J0D01*`],
    [[16, 'C,0.08']],
  );
  assert.ok(hollowThin.findings.filter(f => f.ruleId === 'DFM-009' && f.severity === 'error').length >= 1);
});

// ---------------------------------------------------------------------------
// 11. DFM-010: Solder mask bridge (copper pad edge-to-edge, NOT mask opening gap; color & oz aware)
// ---------------------------------------------------------------------------
test('DFM-010 solder mask bridge: measures copper pad edge-to-edge (not expanded mask openings) by color & oz', () => {
  // Two 1.0x1.0 mm exposed pads separated by `padGap`; mask openings expanded by 0.05 mm per side (mask gap = padGap - 0.10)
  const bridgeBoard = (padGap, opts = {}) =>
    runDfmOnFiles(
      baseBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[11, 'C,0.60'], [12, 'R,1.00X1.00']],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(10)}Y${g(10)}D03*`, `X${g(11 + padGap)}Y${g(10)}D03*`],
        ),
        'Gerber_TopSolderMaskLayer.GTS': gerber(
          [[12, 'R,1.10X1.10']],
          ['D12*', `X${g(10)}Y${g(10)}D03*`, `X${g(11 + padGap)}Y${g(10)}D03*`],
        ),
      }),
      opts,
    );

  // At padGap=0.12 mm, mask opening gap is only 0.02 mm!
  // 1oz green (limit 0.10 mm): MUST PASS (proves DFM-010 measures copper pad gap, not mask opening gap)
  assert.equal(bridgeBoard(0.12, { copperOz: 1, solderMaskColor: 'green' }).findings.filter(f => f.ruleId === 'DFM-010').length, 0);
  // 1oz black (limit 0.13 mm): MUST FAIL (0.12 < 0.13)
  assert.equal(bridgeBoard(0.12, { copperOz: 1, solderMaskColor: 'black' }).findings.filter(f => f.ruleId === 'DFM-010' && f.severity === 'error').length, 1);
  // Exact boundary 0.10 mm on green 1oz passes; 0.09 mm fails
  assert.equal(bridgeBoard(0.10, { copperOz: 1, solderMaskColor: 'green' }).findings.filter(f => f.ruleId === 'DFM-010').length, 0);
  assert.equal(bridgeBoard(0.09, { copperOz: 1, solderMaskColor: 'green' }).findings.filter(f => f.ruleId === 'DFM-010' && f.severity === 'error').length, 1);
  // 2oz green (limit 0.20 mm): exact 0.20 mm passes; 0.18 mm fails
  assert.equal(bridgeBoard(0.20, { copperOz: 2, solderMaskColor: 'green' }).findings.filter(f => f.ruleId === 'DFM-010').length, 0);
  assert.equal(bridgeBoard(0.18, { copperOz: 2, solderMaskColor: 'green' }).findings.filter(f => f.ruleId === 'DFM-010' && f.severity === 'error').length, 1);
});

// ---------------------------------------------------------------------------
// 12. Real Case 1 JLCEDA board: 0 false-positive errors + empirical checks
// ---------------------------------------------------------------------------
test('Real Case 1 JLCEDA board achieves 0 false-positive errors across all 11 DFM rules', () => {
  const pack = inspectPack({ gerberDir: CASE1_MFG_DIR });
  const res = dfmCheck({ pack });
  assert.equal(res.summary.error, 0, `expected 0 errors on Case 1, got: ${JSON.stringify(res.findings.filter(f => f.severity === 'error'))}`);
  assert.equal(res.summary.rulesChecked, 11);
  assert.equal(res.summary.rulesSkipped, 0);
  assert.equal(res.deduplicatedViaCount, 58);
  assert.equal(res.disclaimer, DFM_DISCLAIMER);
  // 4 USB-C shield plated slots have L/W = 1.50 / 1.875 (< 2.0) -> review advisory, NOT error
  const slotReviews = res.findings.filter(f => f.ruleId === 'DFM-003' && f.severity === 'review');
  assert.equal(slotReviews.length, 4);
  assert.ok(slotReviews.every(f => f.evidenceLevel === 'unverified'));
  // Measurements sanity
  assert.ok(res.measurements.minSolderMaskBridgeMm >= 0.199, `minSolderMaskBridgeMm=${res.measurements.minSolderMaskBridgeMm}`);
  assert.ok(res.measurements.minSilkLineWidthMm >= 0.15, `minSilkLineWidthMm=${res.measurements.minSilkLineWidthMm}`);
  assert.ok(res.measurements.minOutlineClearanceMm >= 0.20, `minOutlineClearanceMm=${res.measurements.minOutlineClearanceMm}`);
  // Markdown report includes disclaimer and pack fingerprint
  const md = formatDfmMarkdown(res);
  assert.ok(md.includes('本地预检，不能代替板厂审单'));
  assert.ok(md.includes(res.limitsSha256.slice(0, 16)));
});

// ---------------------------------------------------------------------------
// 13. Synthetic bad board: deliberate spacing, drill, and annular ring errors with exact coords & layers
// ---------------------------------------------------------------------------
test('Synthetic bad board reports all 3 deliberate violations (spacing, drill, annular ring) at exact coords & layers', () => {
  // 1) Spacing violation (DFM-002): two 0.20 mm tracks on Top at x=10..20, y=10.00 and y=10.26 -> gap 0.06 mm at ~(15, 10.13)
  // 2) Drill violation (DFM-003): plated hole 0.10 mm (< 0.15 mm) at (25.0, 15.0) in Drill_PTH_Through.DRL (pad 0.60 mm so ring passes)
  // 3) Annular ring violation (DFM-004): PTH hole 0.80 mm in 1.00 mm pad (radial ring 0.10 mm < 0.18 mm) at (35.0, 20.0)
  const res = runDfmOnFiles(
    baseBoard({
      'Gerber_TopLayer.GTL': gerber(
        [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'C,1.00']],
        [
          'D10*',
          `X${g(10)}Y${g(10)}D02*`, `X${g(20)}Y${g(10)}D01*`,
          `X${g(10)}Y${g(10.26)}D02*`, `X${g(20)}Y${g(10.26)}D01*`,
          'D11*', `X${g(25)}Y${g(15)}D03*`,
          'D12*', `X${g(35)}Y${g(20)}D03*`,
        ],
      ),
      'Gerber_BottomLayer.GBL': gerber(
        [[11, 'C,0.60'], [12, 'C,1.00']],
        ['D11*', `X${g(25)}Y${g(15)}D03*`, 'D12*', `X${g(35)}Y${g(20)}D03*`],
      ),
      'Drill_PTH_Through_Via.DRL': null,
      'Drill_PTH_Through.DRL': excellon(
        [[1, 0.10], [2, 0.80]],
        ['T01', 'X25.0Y15.0', 'T02', 'X35.0Y20.0'],
      ),
    }),
  );

  assert.equal(res.status, 'fail');
  const spacing = res.findings.find(f => f.ruleId === 'DFM-002' && f.severity === 'error');
  assert.ok(spacing, 'spacing violation must be caught');
  assert.equal(spacing.layer, 'Gerber_TopLayer.GTL');
  assert.ok(spacing.locationMm.x >= 9.9 && spacing.locationMm.x <= 20.1);
  assert.ok(Math.abs(spacing.locationMm.y - 10.13) < 0.05, `y=${spacing.locationMm.y}`);
  assert.ok(Math.abs(spacing.measured - 0.06) < 0.002);

  const drill = res.findings.find(f => f.ruleId === 'DFM-003' && f.severity === 'error');
  assert.ok(drill, 'drill violation must be caught');
  assert.equal(drill.layer, 'Drill_PTH_Through.DRL');
  assert.deepEqual(drill.locationMm, { x: 25, y: 15 });
  assert.equal(drill.measured, 0.1);

  const rings = res.findings.filter(f => f.ruleId === 'DFM-004' && f.severity === 'error');
  assert.equal(rings.length, 2, 'annular ring error on both Top and Bottom layers');
  assert.deepEqual(rings.map(r => r.layer).sort(), ['Gerber_BottomLayer.GBL', 'Gerber_TopLayer.GTL']);
  for (const r of rings) {
    assert.deepEqual(r.locationMm, { x: 35, y: 20 });
    assert.ok(Math.abs(r.measured - 0.10) < 0.002);
  }
});

// ---------------------------------------------------------------------------
// 14. Pack version / limit change staleness detection & reviewBy expiry
// ---------------------------------------------------------------------------
test('Upgrading packVersion or changing limits updates limitsSha256 and flags prior result stale', () => {
  const board = baseBoard({
    'Gerber_TopLayer.GTL': gerber(
      [[10, 'C,0.11'], [11, 'C,0.60']],
      ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(15)}Y${g(5)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`],
    ),
  });
  const prior = runDfmOnFiles(board, { today: '2027-01-02' });
  assert.equal(prior.status, 'pass');
  assert.equal(prior.packId, 'nexteda.pack-stackup-jlcpcb');
  assert.equal(prior.packVersion, '0.4.0');
  assert.match(prior.limitsSha256, /^[0-9a-f]{64}$/);
  assert.equal(prior.limitsOverdue, undefined);

  // Same pack & before reviewBy -> not stale
  const fresh = checkDfmStaleness(prior, {}, { today: '2027-01-02' });
  assert.equal(fresh.stale, false);

  // Upgraded pack (v0.5.0 with stricter 0.12 mm trace width) -> stale + recheck catches 0.11 mm trace!
  const { doc } = loadDfmLimits();
  const upgraded = structuredClone(doc);
  upgraded.packVersion = '0.5.0';
  upgraded.rules.traceWidth.outer['1-2']['1'] = 0.12;

  const after = runDfmOnFiles(board, { limits: upgraded, today: '2027-01-02' });
  assert.notEqual(after.limitsSha256, prior.limitsSha256);
  assert.equal(after.packVersion, '0.5.0');
  assert.equal(after.status, 'fail');
  assert.equal(after.findings.filter(f => f.ruleId === 'DFM-001' && f.severity === 'error').length, 1);

  const staleCheck = checkDfmStaleness(prior, upgraded, { today: '2027-01-02' });
  assert.equal(staleCheck.stale, true);
  assert.ok(staleCheck.reasons.some(r => r.includes('packVersion')));
  assert.ok(staleCheck.reasons.some(r => r.includes('limitsSha256')));

  // Evidence references embed packId@packVersion:sha256 prefix
  const evPrior = dfmSuggestedEvidence(prior, []);
  const evAfter = dfmSuggestedEvidence(after, []);
  assert.ok(evPrior.at(-1).reference.includes(`nexteda.pack-stackup-jlcpcb@0.4.0:${prior.limitsSha256.slice(0, 12)}`));
  assert.ok(evAfter.at(-1).reference.includes(`nexteda.pack-stackup-jlcpcb@0.5.0:${after.limitsSha256.slice(0, 12)}`));

  // Past reviewBy date -> flagged overdue (for both bundled and custom limits), degrades status from pass, and emits unverified evidence
  const late = runDfmOnFiles(board, { today: '2027-04-03' });
  assert.match(late.limitsOverdue, /reviewBy 2027-04-02.*unverified/);
  assert.equal(late.status, 'review', 'overdue pack must not return status pass');
  const lateEv = dfmSuggestedEvidence(late, []);
  assert.ok(lateEv.some(e => e.verdict === 'unverified' && e.subject.includes('reviewBy 2027-04-02')));

  const lateCustom = runDfmOnFiles(board, { limits: doc, today: '2027-04-03' });
  assert.match(lateCustom.limitsOverdue, /reviewBy 2027-04-02.*unverified/);
  assert.equal(lateCustom.status, 'review');

  const lateStale = checkDfmStaleness(prior, {}, { today: '2027-04-03' });
  assert.equal(lateStale.stale, true);
  assert.ok(lateStale.reasons.some(r => r.includes('reviewBy')));
});

// ---------------------------------------------------------------------------
// 15. DFM-011: Blind & Buried Vias (JLCPCB HDI) + Layer-Span-Scoped DSU/Clearance
// ---------------------------------------------------------------------------
function excellonWithHeader(headerLines, tools, hits) {
  return `${headerLines.join('\n')}\n${excellon(tools, hits)}`;
}

function base4LayerBoard(overrides = {}) {
  return baseBoard({
    'Gerber_TopLayer.GTL': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'C,0.25']],
      ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(10)}Y${g(5)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
    ),
    'Gerber_InnerLayer1.G1': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'C,0.25']],
      ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
    ),
    'Gerber_InnerLayer2.G2': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60'], [12, 'C,0.25']],
      ['D11*', `X${g(20)}Y${g(15)}D03*`],
    ),
    'Gerber_BottomLayer.GBL': gerber(
      [[10, 'C,0.20'], [11, 'C,0.60']],
      ['D11*', `X${g(20)}Y${g(15)}D03*`],
    ),
    ...overrides,
  });
}

test('DFM-011 blind & buried vias: layer count, HASL, diameter boundaries, annular ring, and outline clearance', () => {
  // 1) 2-layer board with blind via -> DFM-011 error (requires 4-24 layers), zero DFM-003/DFM-004 false errors
  const twoLayerBlind = runDfmOnFiles(
    baseBoard({
      'board-F_Cu-In1_Cu.drl': excellon([[1, 0.10]], ['T01', 'X12.0Y12.0']),
    }),
    { layers: 2 },
  );
  assert.equal(twoLayerBlind.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(twoLayerBlind.findings.filter(f => f.ruleId === 'DFM-003').length, 0);
  assert.equal(twoLayerBlind.findings.filter(f => f.ruleId === 'DFM-004').length, 0);

  // 2) Compliant 4-layer L1-L2 blind via (0.10 mm drill, 0.25 mm pads on L1 & L2 -> 0.075 mm exact ring!)
  //    passes with 0 errors and exactly 1 HDI process advisory review
  const makeBlind4L = (diam, padDiam = diam + 0.15, x = 12, y = 12, extra = {}, opts = {}) =>
    runDfmOnFiles(
      base4LayerBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.20'], [11, 'C,0.60'], [12, `C,${padDiam.toFixed(4)}`]],
          ['D10*', `X${g(5)}Y${g(5)}D02*`, `X${g(8)}Y${g(5)}D01*`, 'D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(x)}Y${g(y)}D03*`],
        ),
        'Gerber_InnerLayer1.G1': gerber(
          [[11, 'C,0.60'], [12, `C,${padDiam.toFixed(4)}`]],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(x)}Y${g(y)}D03*`],
        ),
        'board-F_Cu-In1_Cu.drl': excellonWithHeader(
          ['; #@! TF.FileFunction,Plated,1,2,Blind'],
          [[1, diam]],
          ['T01', `X${x.toFixed(4)}Y${y.toFixed(4)}`],
        ),
        ...extra,
      }),
      { layers: 4, surfaceFinish: 'enig', ...opts },
    );

  // Exact boundaries: 0.075 mm and 0.125 mm pass with 0 errors and 1 HDI advisory review
  for (const d of [0.075, 0.10, 0.125]) {
    const r = makeBlind4L(d);
    assert.equal(r.summary.error, 0, `blind ${d} mm should have 0 errors, got ${JSON.stringify(r.findings)}`);
    assert.equal(r.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'review').length, 1);
    assert.equal(r.status, 'review');
  }
  // 0.14 mm and 0.15 mm (> 0.125 cap table, <= 0.15 FAQ) -> 0 errors, 2 reviews (diameter + HDI advisory)
  for (const d of [0.14, 0.15]) {
    const r = makeBlind4L(d);
    assert.equal(r.summary.error, 0, `blind ${d} mm should be review not error`);
    assert.equal(r.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'review').length, 2);
  }
  // Out of bounds: 0.07 mm (< 0.075) and 0.16 mm (> 0.15) -> DFM-011 error
  assert.equal(makeBlind4L(0.07).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(makeBlind4L(0.16).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);

  // Annular ring on L1/L2: 0.25 mm pad on 0.10 mm hole = 0.075 mm passes; 0.22 mm pad = 0.06 mm fails on both L1 & L2
  assert.equal(makeBlind4L(0.10, 0.22).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 2);

  // Blind via to routed outline clearance: >= 0.35 mm passes, < 0.35 mm fails DFM-011
  // Center at y = r + clear (hole diam 0.10 -> r = 0.05; pad diam 0.25 -> pad r = 0.125 -> copper edge at y - 0.125)
  // At y = 0.40, hole edge to y=0 is 0.35 mm (pad edge is 0.275 >= 0.20 DFM-007) -> 0 errors!
  assert.equal(makeBlind4L(0.10, 0.25, 12, 0.40).summary.error, 0);
  // At y = 0.36, hole edge to y=0 is 0.31 mm (< 0.35 DFM-011; pad edge is 0.235 >= 0.20 DFM-007) -> DFM-011 error!
  const edgeFail = makeBlind4L(0.10, 0.25, 12, 0.36);
  assert.equal(edgeFail.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(edgeFail.findings.filter(f => f.ruleId === 'DFM-007').length, 0);

  // 3) Buried vias (L2-L3): 0.15 & 0.55 pass; 0.10 & 0.12 -> review; 0.09 & 0.56 -> error
  const makeBuried4L = diam =>
    runDfmOnFiles(
      base4LayerBoard({
        'Gerber_InnerLayer1.G1': gerber(
          [[11, 'C,0.60'], [12, `C,${(diam + 0.16).toFixed(4)}`]],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
        ),
        'Gerber_InnerLayer2.G2': gerber(
          [[11, 'C,0.60'], [12, `C,${(diam + 0.16).toFixed(4)}`]],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
        ),
        'board-In1_Cu-In2_Cu.drl': excellon([[1, diam]], ['T01', 'X12.0Y12.0']),
      }),
      { layers: 4, surfaceFinish: 'enig' },
    );
  for (const d of [0.15, 0.55]) {
    const r = makeBuried4L(d);
    assert.equal(r.summary.error, 0, `buried ${d} mm should have 0 errors`);
    assert.equal(r.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'review').length, 1);
  }
  for (const d of [0.10, 0.12]) {
    const r = makeBuried4L(d);
    assert.equal(r.summary.error, 0, `buried extreme ${d} mm should be review not error`);
    assert.equal(r.findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'review').length, 2);
  }
  assert.equal(makeBuried4L(0.09).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(makeBuried4L(0.56).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);

  // 4) 6-layer HDI + HASL -> DFM-011 error; 6-layer HDI + ENIG -> 0 errors
  const sixLayerHdi = finish =>
    runDfmOnFiles(
      base4LayerBoard({
        'Gerber_InnerLayer3.G3': gerber([[11, 'C,0.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'Gerber_InnerLayer4.G4': gerber([[11, 'C,0.60']], ['D11*', `X${g(20)}Y${g(15)}D03*`]),
        'board-F_Cu-In1_Cu.drl': excellonWithHeader(['; #@! TF.FileFunction,Plated,1,2,Blind'], [[1, 0.10]], ['T01', 'X12.0Y12.0']),
      }),
      { layers: 6, surfaceFinish: finish },
    );
  assert.equal(sixLayerHdi('hasl').findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(sixLayerHdi('leadfree_hasl').findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(sixLayerHdi('enig').summary.error, 0);
});

test('DFM-011 scopes DSU, hole-to-copper, and hole-to-hole to layer span, and flags unmarked/ambiguous drills', () => {
  // 1) L1-L2 blind via at (12, 12) passes DIRECTLY over an unrelated track on L3 (G2) & L4 (GBL) at y=12:
  //    must NOT short or report DFM-005/DFM-011 on L3/L4, and must NOT union L1 and L4 nets!
  const nonPenetrated = runDfmOnFiles(
    base4LayerBoard({
      'Gerber_InnerLayer2.G2': gerber(
        [[10, 'C,0.20'], [11, 'C,0.60']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D10*', `X${g(10)}Y${g(12)}D02*`, `X${g(14)}Y${g(12)}D01*`],
      ),
      'Gerber_BottomLayer.GBL': gerber(
        [[10, 'C,0.20'], [11, 'C,0.60']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D10*', `X${g(10)}Y${g(12)}D02*`, `X${g(14)}Y${g(12)}D01*`],
      ),
      'board-F_Cu-In1_Cu.drl': excellonWithHeader(['; #@! TF.FileFunction,Plated,1,2,Blind'], [[1, 0.10]], ['T01', 'X12.0Y12.0']),
    }),
    { layers: 4, surfaceFinish: 'enig' },
  );
  assert.equal(nonPenetrated.summary.error, 0, `unexpected errors: ${JSON.stringify(nonPenetrated.findings)}`);

  // 2) Different-net track on penetrated layer L2 (G1) near L1-L2 blind via (0.10 mm drill, r=0.05; track w=0.10, r=0.05):
  //    gap = 0.15 mm passes (y = 12 + 0.05 + 0.05 + 0.15 = 12.25, pad r=0.125 so pad-to-track is 0.075... wait keep pad-to-track >= 0.09 -> use 0.25 pad? No, pad r=0.125 + track r=0.05 = 0.175 -> at y=12.265, pad-to-track=0.09 & hole-to-track=0.165; use 0.12 mm drill + 0.27 pad? Better: check blind via-to-track < 0.15 on L2 with pad radius 0.125 and track at y=12.23 -> hole edge gap=0.13 < 0.15)
  const makeL2Track = holeGap =>
    runDfmOnFiles(
      base4LayerBoard({
        'Gerber_InnerLayer1.G1': gerber(
          [[10, 'C,0.10'], [11, 'C,0.60'], [12, 'C,0.25']],
          [
            'D11*', `X${g(20)}Y${g(15)}D03*`,
            'D12*', `X${g(12)}Y${g(12)}D03*`,
            'D10*', `X${g(10)}Y${g(12 + 0.05 + 0.05 + holeGap)}D02*`, `X${g(14)}Y${g(12 + 0.05 + 0.05 + holeGap)}D01*`,
          ],
        ),
        'board-F_Cu-In1_Cu.drl': excellonWithHeader(['; #@! TF.FileFunction,Plated,1,2,Blind'], [[1, 0.10]], ['T01', 'X12.0Y12.0']),
      }),
      { layers: 4, surfaceFinish: 'enig' },
    );
  // At holeGap = 0.17 mm (pad-to-track = 0.095 >= 0.09, hole-to-track = 0.17 >= 0.15) -> 0 errors
  assert.equal(makeL2Track(0.17).summary.error, 0);
  // At holeGap = 0.13 mm (< 0.15) -> DFM-011 error on InnerLayer1
  assert.ok(makeL2Track(0.13).findings.some(f => f.ruleId === 'DFM-011' && f.severity === 'error' && f.layer === 'Gerber_InnerLayer1.G1'));

  // 3) Stacked L1-L2 blind + L2-L3 buried at same (12, 12) AND opposite-side L1-L2 + L3-L4 at same (12, 12):
  //    neither shares a dielectric interval, so 0 hole-to-hole false errors!
  const stacked = runDfmOnFiles(
    base4LayerBoard({
      'Gerber_InnerLayer2.G2': gerber(
        [[11, 'C,0.60'], [12, 'C,0.32']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
      ),
      'Gerber_InnerLayer1.G1': gerber(
        [[11, 'C,0.60'], [12, 'C,0.32']],
        ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`],
      ),
      'board-F_Cu-In1_Cu.drl': excellonWithHeader(['; #@! TF.FileFunction,Plated,1,2,Blind'], [[1, 0.10]], ['T01', 'X12.0Y12.0']),
      'board-In1_Cu-In2_Cu.drl': excellonWithHeader(['; #@! TF.FileFunction,Plated,2,3,Buried'], [[1, 0.15]], ['T01', 'X12.0Y12.0']),
    }),
    { layers: 4, surfaceFinish: 'enig' },
  );
  assert.equal(stacked.summary.error, 0, `stacked L1-L2 + L2-L3 should have 0 errors: ${JSON.stringify(stacked.findings)}`);

  // 4) Two L1-L2 blind vias (0.10 mm): diff-net 0.24 mm passes / 0.20 mm fails; same-net 0.13 mm passes / 0.11 mm fails
  const blindPair = (gap, sameNet) =>
    runDfmOnFiles(
      base4LayerBoard({
        'Gerber_TopLayer.GTL': gerber(
          [[10, 'C,0.12'], [11, 'C,0.60'], [12, 'C,0.25']],
          [
            'D11*', `X${g(20)}Y${g(15)}D03*`,
            'D12*', `X${g(12)}Y${g(12)}D03*`, `X${g(12 + 0.10 + gap)}Y${g(12)}D03*`,
            ...(sameNet ? ['D10*', `X${g(12)}Y${g(12)}D02*`, `X${g(12 + 0.10 + gap)}Y${g(12)}D01*`] : []),
          ],
        ),
        'Gerber_InnerLayer1.G1': gerber(
          [[11, 'C,0.60'], [12, 'C,0.25']],
          ['D11*', `X${g(20)}Y${g(15)}D03*`, 'D12*', `X${g(12)}Y${g(12)}D03*`, `X${g(12 + 0.10 + gap)}Y${g(12)}D03*`],
        ),
        'board-F_Cu-In1_Cu.drl': excellonWithHeader(
          ['; #@! TF.FileFunction,Plated,1,2,Blind'],
          [[1, 0.10]],
          ['T01', 'X12.0Y12.0', `X${(12.10 + gap).toFixed(4)}Y12.0`],
        ),
      }),
      { layers: 4, surfaceFinish: 'enig' },
    );
  assert.equal(blindPair(0.24, false).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 0);
  assert.equal(blindPair(0.23, false).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);
  assert.equal(
    blindPair(0.20, false).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error' && f.note.includes('Blind via-to-via')).length,
    1,
  );
  assert.equal(blindPair(0.13, true).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 0);
  assert.equal(blindPair(0.11, true).findings.filter(f => f.ruleId === 'DFM-011' && f.severity === 'error').length, 1);

  // 5) Ambiguous partial drill hint & 4-layer unmarked drill -> skippedChecks DFM-011 (status incomplete)
  const ambiguous = runDfmOnFiles(
    base4LayerBoard({
      'board_blind.drl': excellon([[1, 0.10]], ['T01', 'X12.0Y12.0']),
    }),
    { layers: 4 },
  );
  assert.ok(ambiguous.skippedChecks.some(s => s.ruleId === 'DFM-011' && s.evidenceLevel === 'unverified'));
  assert.equal(ambiguous.status, 'incomplete');

  const unmarked4L = runDfmOnFiles(
    base4LayerBoard({
      'Drill_PTH_Through_Via.DRL': null,
      'board_via.drl': excellon([[1, 0.30]], ['T01', 'X20.0Y15.0']),
    }),
    { layers: 4 },
  );
  assert.ok(unmarked4L.skippedChecks.some(s => s.ruleId === 'DFM-011' && s.reason.includes('board_via.drl')));
  assert.equal(unmarked4L.status, 'incomplete');

  // 6) Out-of-range layer span (In3_Cu on a 4-layer board) -> DFM-011 error
  const outOfRange = runDfmOnFiles(
    base4LayerBoard({
      'board-F_Cu-In3_Cu.drl': excellon([[1, 0.10]], ['T01', 'X12.0Y12.0']),
    }),
    { layers: 4, surfaceFinish: 'enig' },
  );
  assert.ok(outOfRange.findings.some(f => f.ruleId === 'DFM-011' && f.severity === 'error' && f.note.includes('exceeds')));
});
