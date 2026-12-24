import test from 'node:test';
import assert from 'node:assert/strict';
import { checkBoard, suggestedEvidence } from '../lib/board-check.mjs';
import { roundTripPs, severityOf, statedSpeed, SIGNAL_SPEEDS } from '../lib/plane-gaps.mjs';

const source = { document: 'ESP32-C3-WROOM-02 datasheet v1.7', page: 18 };
const FULL = { name: 'usb-full-speed', source };
const stackup = { id: 'two layers', layerCount: 2, layerRoles: ['signal', 'signal'], pressedDielectricMm: 1.51, prepregDk: 4.5, outerCopperMm: 0.035 };
const rect = (minX, minY, maxX, maxY) => ({ minX, minY, maxX, maxY });
const line = (net, x1Mm, y1Mm, x2Mm, y2Mm, layer = 'L1') => ({ net, layer, x1Mm, y1Mm, x2Mm, y2Mm, widthMm: 0.36 });

/** SI-001 findings on a two-layer board with ground everywhere but in `voids`. */
function gaps(traces, voids, rules = [{ nets: ['DP', 'DN'], speed: FULL }], layers = ['L1', 'L2']) {
  const result = checkBoard({
    stackup, constraints: { nets: rules },
    pcbGeometry: {
      layerCount: 2, traces, vias: [], pads: [],
      planes: layers.map(layer => ({ layer, net: 'GND', rect: rect(-500, -500, 500, 500), voids })),
    },
  });
  return result.findings.filter(f => f.ruleId === 'SI-001');
}

test('a speed counts only with the document and page it was read from', () => {
  assert.deepEqual(statedSpeed({ speed: FULL }), { speed: SIGNAL_SPEEDS['usb-full-speed'], source: 'ESP32-C3-WROOM-02 datasheet v1.7, page 18' });
  assert.match(statedSpeed({}).reason, /no signal speed/);
  assert.match(statedSpeed({ speed: null }).reason, /no signal speed/);
  for (const name of ['usb', 'USB full speed', 'toString', undefined, 12]) {
    assert.match(statedSpeed({ speed: { name, source } }).reason, /none of usb-low-speed, usb-full-speed, usb-high-speed/, String(name));
  }
  for (const bad of [undefined, {}, 'the datasheet', { page: 18 }, { document: 'a' }, { document: ' ', page: 18 }, { document: 'a', page: 0 }, { document: 'a', page: '18' }, { document: 'a', page: 1.5 }]) {
    const stated = statedSpeed({ speed: { name: 'usb-full-speed', source: bad } });
    assert.match(stated.reason, /full speed.* without the document and page/, JSON.stringify(bad));
    assert.equal(stated.speed, undefined);
  }
});

test('low and full speed are judged by the share of the edge, high speed and no speed are always P0', () => {
  const full = statedSpeed({ speed: FULL });
  assert.deepEqual([0, 0.0999, 0.1, 0.5].map(share => severityOf(full, share)), ['P2', 'P2', 'P1', 'P1']);
  assert.equal(severityOf(statedSpeed({ speed: { name: 'usb-low-speed', source } }), 0.01), 'P2');
  assert.equal(severityOf(statedSpeed({ speed: { name: 'usb-high-speed', source } }), 0), 'P0');
  assert.equal(severityOf(statedSpeed({}), null), 'P0');
  // USB 2.0 tables 7-10, 7-9 and 7-8: 75 ns, 4 ns and 500 ps.
  assert.deepEqual(Object.values(SIGNAL_SPEEDS).map(s => s.fastestEdgePs), [75000, 4000, 500]);
  // 10 mm in FR-4 (4.5) and back: 2 * 10 / (299.79 / 2.1213) ns.
  assert.ok(Math.abs(roundTripPs(10, 4.5) - 141.52) < 0.01);
});

test('the severity turns at 10% of the edge on a board', () => {
  const limit = (0.1 * 4000 * 0.299792458) / (2 * Math.sqrt(4.5)); // 28.27 mm
  const at = lengthMm => gaps([line('DP', 0, 0, 100, 0)], [rect(10, -5, 10 + lengthMm, 5)])[0];
  assert.equal(at(limit - 0.01).severity, 'P2');
  assert.equal(at(limit + 0.01).severity, 'P1');
  assert.equal(at(limit + 0.01).edgeSharePct, 10);
  const low = [{ nets: ['DP'], speed: { name: 'usb-low-speed', source } }];
  assert.equal(gaps([line('DP', 0, 0, 100, 0)], [rect(10, -5, 90, 5)], low)[0].severity, 'P2');
});

test('a P2 gap says what is missing and does not fail the check', () => {
  const [found] = gaps([line('DP', 0, 0, 20, 0)], [rect(10, -5, 12, 5)]);
  assert.equal(found.severity, 'P2');
  assert.match(found.observation, /longest gap 2 mm/);
  assert.match(found.observation, /at most 29 ps, 0\.7% of the fastest edge of USB full speed, 12 Mbit\/s \(4000 ps, USB 2\.0 specification Table 7-9\)/);
  assert.match(found.observation, /Speed from ESP32-C3-WROOM-02 datasheet v1\.7, page 18\./);
  assert.match(found.observation, /not a clean result.*radiated emission has not been verified/);
  assert.doesNotMatch(found.suggestion, /speed/);
  assert.deepEqual([found.roundTripPs, found.edgeSharePct, found.speedSource], [29, 0.7, 'ESP32-C3-WROOM-02 datasheet v1.7, page 18']);
  assert.ok(!suggestedEvidence([found]).some(e => e.verdict === 'fail'));
});

test('without a speed that counts the finding is P0 and says how to give one', () => {
  for (const [speed, reason] of [[undefined, /give no signal speed/], [{ name: 'usb-full-speed' }, /without the document and page/]]) {
    const [found] = gaps([line('DP', 0, 0, 20, 0)], [rect(10, -5, 12, 5)], [{ nets: ['DP'], speed }]);
    assert.equal(found.severity, 'P0');
    assert.match(found.observation, reason);
    assert.match(found.suggestion, /constraints\.nets\[\]\.speed with the document and page/);
    assert.equal(found.edgeSharePct, undefined);
    assert.equal(suggestedEvidence([found])[0].verdict, 'fail');
  }
  // The same net in two rules, one of them without a speed; and a pair of which one net has none.
  const both = [{ net: 'DP', speed: FULL }, { net: 'DP' }];
  assert.equal(gaps([line('DP', 0, 0, 20, 0)], [rect(10, -5, 12, 5)], both)[0].severity, 'P0');
  const [mixed] = gaps([line('DP', 0, 0, 20, 0), line('DN', 0, 0.5, 20, 0.5)], [rect(10, -5, 12, 5)], [{ net: 'DP', speed: FULL }, { net: 'DN' }]);
  assert.equal(mixed.severity, 'P0');
  assert.match(mixed.observation, /Judged as high speed for "DN"/);
});

test('the gap is measured along the trace, however the trace is cut up', () => {
  const hole = [rect(4, -5, 9, 5)];
  const whole = gaps([line('DP', 0, 0, 20, 0)], hole);
  assert.deepEqual(whole.map(f => f.gaps), [[{ net: 'DP', longestMm: 5, totalMm: 5 }]]);
  assert.deepEqual(whole[0].boxMm, { minX: 4, minY: 0, maxX: 9, maxY: 0 });
  assert.deepEqual(whole[0].locationMm, { xMm: 6.5, yMm: 0 });
  const pieces = [0, 3, 4.5, 5, 8.2, 12, 20].flatMap((x, i, xs) => (i ? [line('DP', xs[i - 1], 0, x, 0)] : []));
  assert.deepEqual(gaps(pieces, hole)[0].gaps, whole[0].gaps);
  // Around a corner: 2 mm east, then 2 mm north, all of it over the hole.
  assert.deepEqual(gaps([line('DP', 0, 0, 6, 0), line('DP', 6, 0, 6, 2)], [rect(4, -5, 9, 5)])[0].gaps, [{ net: 'DP', longestMm: 4, totalMm: 4 }]);
  // A layer change in the middle of the gap does not end it.
  assert.deepEqual(gaps([line('DP', 0, 0, 6, 0), line('DP', 6, 0, 20, 0, 'L2')], hole)[0].gaps, whole[0].gaps);
  assert.equal(gaps([line('DP', 0, 0, 6, 0), line('DP', 6, 0, 20, 0, 'L2')], hole)[0].refLayer, 'L1 and L2');
});

test('a branch adds to the total, the longest gap is the longest way through', () => {
  // 5 mm of trunk with a 1 mm branch from its middle, joined where neither end of the trunk is.
  const [found] = gaps([line('DP', 0, 0, 20, 0), line('DP', 6, 0, 6, 1)], [rect(4, -5, 9, 5)]);
  assert.deepEqual(found.gaps, [{ net: 'DP', longestMm: 5, totalMm: 6 }]);
  // The longest way turns into the branch: 4 mm of trunk and all of the 4 mm branch.
  assert.deepEqual(gaps([line('DP', 8, 0, 8, 4), line('DP', 0, 0, 20, 0)], [rect(4, -5, 9, 5)])[0].gaps, [{ net: 'DP', longestMm: 8, totalMm: 9 }]);
  // A loop has no single way through: the whole of it counts.
  const square = [line('DP', 5, 0, 7, 0), line('DP', 7, 0, 7, 2), line('DP', 7, 2, 5, 2), line('DP', 5, 2, 5, 0)];
  assert.deepEqual(gaps(square, [rect(4, -5, 9, 5)])[0].gaps, [{ net: 'DP', longestMm: 8, totalMm: 8 }]);
});

test('gaps next to each other are one place, gaps apart are two', () => {
  const pair = [line('DP', 0, 0, 40, 0), line('DN', 0, 0.5, 40, 0.5)];
  const near = gaps(pair, [rect(4, -5, 5, 5), rect(6.9, -5, 8, 5)]);
  assert.deepEqual(near.map(f => f.gaps), [[{ net: 'DN', longestMm: 1.1, totalMm: 2.1 }, { net: 'DP', longestMm: 1.1, totalMm: 2.1 }]]);
  const apart = gaps(pair, [rect(4, -5, 5, 5), rect(7.1, -5, 10, 5)]);
  assert.deepEqual(apart.map(f => f.gaps), [
    [{ net: 'DN', longestMm: 1, totalMm: 1 }, { net: 'DP', longestMm: 1, totalMm: 1 }],
    [{ net: 'DN', longestMm: 2.9, totalMm: 2.9 }, { net: 'DP', longestMm: 2.9, totalMm: 2.9 }]]);
  assert.deepEqual(apart.map(f => f.net), ['DN, DP', 'DN, DP']);
  // A third gap between two places joins them.
  const joined = gaps(pair, [rect(4, -5, 5, 5), rect(7.5, -5, 10, 5), rect(5.5, 0.4, 7, 5)]);
  assert.deepEqual(joined.map(f => f.gaps), [[{ net: 'DN', longestMm: 2.5, totalMm: 5 }, { net: 'DP', longestMm: 2.5, totalMm: 3.5 }]]);
  // In one place the worst net decides: 30 mm under DP, 1 mm under DN.
  const [worst] = gaps([line('DN', 0, 0.5, 1, 0.5), line('DP', 0, 0, 100, 0)], [rect(0, -5, 30, 5)]);
  assert.equal(worst.severity, 'P1');
  assert.deepEqual(worst.gaps.map(g => g.longestMm), [1, 30]);
  // With the same severity the longer gap is the one worked out: 2 mm, 29 ps.
  const [longer] = gaps([line('DN', 0, 0.5, 1, 0.5), line('DP', 0, 0, 100, 0)], [rect(0, -5, 2, 5)]);
  assert.deepEqual([longer.severity, longer.roundTripPs], ['P2', 29]);
});

test('the narrowest slot counts, grazing a rim or a trace without a plane beside it does not hide it', () => {
  assert.equal(gaps([line('DP', 0, 0, 20, 0)], [rect(10.01, -5, 10.07, 5)]).length, 1);
  assert.equal(gaps([line('DP', 0, 0, 20, 0)], [rect(10.01, -5, 10.05, 5)]).length, 0);
  // Slanted slot and slanted trace: 1 mm wide across, 1.41 mm along the trace.
  const slot = { polygon: [{ x: 10, y: -5 }, { x: 11, y: -5 }, { x: 11, y: 25 }, { x: 10, y: 25 }].map(p => ({ xMm: p.x, yMm: p.y })) };
  assert.deepEqual(gaps([line('DP', 0, 0, 20, 20)], [slot])[0].gaps, [{ net: 'DP', longestMm: 1.41, totalMm: 1.41 }]);
  // No ground on the other layer at all: the whole trace.
  assert.deepEqual(gaps([line('DP', 0, 0, 20, 0)], [], undefined, ['L1'])[0].gaps, [{ net: 'DP', longestMm: 20, totalMm: 20 }]);
  // Traces of other nets are not judged.
  assert.equal(gaps([line('LED', 0, 0, 20, 0)], [rect(10, -5, 12, 5)]).length, 0);
});
