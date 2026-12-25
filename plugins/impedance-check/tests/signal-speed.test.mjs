import test from 'node:test';
import assert from 'node:assert/strict';
import { checkBoard, suggestedEvidence } from '../lib/board-check.mjs';
import { gradeBreak, roundTripPs, statedSpeed, SIGNAL_SPEEDS } from '../lib/signal-speed.mjs';

const source = { document: 'ESP32-C3-WROOM-02 datasheet v1.7', page: 18 };
const FULL = { name: 'usb-full-speed', source };
const LOW = { name: 'usb-low-speed', source };
const HIGH = { name: 'usb-high-speed', source };
const stackup = { id: 'two layers', layerCount: 2, layerRoles: ['signal', 'signal'], pressedDielectricMm: 1.51, prepregDk: 4.5, outerCopperMm: 0.035 };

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

test('low and full speed are graded by the share of the edge, high speed and no speed are not', () => {
  // USB 2.0 tables 7-10, 7-9 and 7-8: 75 ns, 4 ns and 500 ps.
  assert.deepEqual(Object.values(SIGNAL_SPEEDS).map(s => s.fastestEdgePs), [75000, 4000, 500]);
  // 10 mm in FR-4 (4.5) and back: 2 * 10 / (299.79 / 2.1213) ns.
  assert.ok(Math.abs(roundTripPs(10, 4.5) - 141.52) < 0.01);
  const limit = (0.1 * 4000 * 0.299792458) / (2 * Math.sqrt(4.5)); // 28.27 mm
  const severity = (speed, lengthMm, ungraded = 'P0') => gradeBreak([{ speed }], lengthMm, 4.5, ungraded).severity;
  assert.deepEqual([0, limit - 0.001, limit + 0.001, 500].map(mm => severity(FULL, mm)), ['P2', 'P2', 'P1', 'P1']);
  assert.equal(severity(LOW, 500), 'P2');
  // 0.1 mm is 0.3% of a high-speed edge, and still the severity the rule has without grading.
  for (const ungraded of ['P0', 'P1']) assert.deepEqual([HIGH, undefined, { name: 'usb-full-speed' }].map(speed => severity(speed, 0.1, ungraded)), [ungraded, ungraded, ungraded]);
});

test('of several rules for one net the strictest counts, then the one with the larger share', () => {
  const by = (...speeds) => gradeBreak(speeds.map(speed => ({ speed })), 30, 4.5, 'P0');
  for (const speeds of [[FULL, undefined], [undefined, FULL]]) assert.deepEqual([by(...speeds).severity, by(...speeds).speed], ['P0', undefined]);
  for (const speeds of [[FULL, LOW], [LOW, FULL]]) assert.deepEqual([by(...speeds).severity, by(...speeds).speed], ['P1', SIGNAL_SPEEDS['usb-full-speed']]);
  // Equally severe, the one without a speed is the one to report: it says what to add.
  for (const speeds of [[HIGH, undefined], [undefined, HIGH]]) assert.equal(by(...speeds).speed, undefined);
  for (const speeds of [[FULL, LOW], [LOW, FULL]]) {
    assert.equal(gradeBreak(speeds.map(speed => ({ speed })), 3, 4.5, 'P0').speed, SIGNAL_SPEEDS['usb-full-speed']);
  }
});

/** SI-002 findings where DP changes layers at (10, 10), with ground vias at the given distances from it. */
function stitching(distances, speed, constraints = {}) {
  const result = checkBoard({
    stackup, constraints: { nets: [{ nets: ['DP'], speed }], ...constraints },
    pcbGeometry: {
      layerCount: 2, traces: [], pads: [], planes: [],
      vias: [{ net: 'DP', xMm: 10, yMm: 10 }, ...distances.map(mm => ({ net: 'GND', xMm: 10 + mm, yMm: 10 }))],
    },
  });
  return result.findings.filter(f => f.ruleId === 'SI-002');
}

test('a far ground via is graded like a plane gap, by the detour to it and back', () => {
  const [near] = stitching([2.78, 9], FULL);
  assert.deepEqual([near.severity, near.measuredDistanceMm, near.roundTripPs, near.edgeSharePct], ['P2', 2.78, 40, 1]);
  assert.match(near.observation, /Over the detour to that via and back a signal takes at most 40 ps, 1% of the fastest edge of USB full speed/);
  assert.match(near.observation, /not a clean result.*pair of ground return vias.*radiated emission has not been verified/);
  assert.ok(!suggestedEvidence([near]).some(e => e.verdict === 'fail'));
  assert.deepEqual([28.2, 28.3].map(mm => stitching([mm], FULL)[0].severity), ['P2', 'P1']);
  assert.doesNotMatch(stitching([28.3], FULL)[0].observation, /clean result/);
  assert.equal(stitching([28.3], LOW)[0].severity, 'P2');
  assert.equal(stitching([1.4], FULL).length, 0);
});

test('at high speed or without a speed that counts a far ground via stays P1', () => {
  for (const [speed, text] of [[HIGH, /7\.9% of the fastest edge of USB high speed/], [undefined, /give no signal speed/], [{ name: 'usb-full-speed' }, /without the document and page/]]) {
    const [found] = stitching([2.78], speed);
    assert.equal(found.severity, 'P1');
    assert.match(found.observation, text);
    assert.doesNotMatch(found.observation, /clean result/);
    assert.equal(/nets\[\]\.speed/.test(found.suggestion), speed !== HIGH);
  }
  // No ground via anywhere: there is no detour to measure.
  assert.equal(stitching([], FULL)[0].severity, 'P1');
});

test('a finding says where its distance limit comes from, and one the user locked is P0 at any speed', () => {
  const [standard] = stitching([2.78], FULL);
  assert.match(standard.observation, /limit 1\.5 mm, provisional: no source gives this number\. TI asks for 5\.08 mm \(200 mil\) in SPRAAR7J section 2\.4/);
  assert.deepEqual([standard.thresholdStatus, standard.thresholdEvidenceSource], ['provisional', 'unverified']);
  assert.match(stitching([2.78], FULL, { maxStitchViaDistanceMm: 2 })[0].observation, /limit 2 mm, provisional: given in the constraints without being locked\)/);
  const [locked] = stitching([2.78], FULL, { maxStitchViaDistanceMm: 2, stitchViaThresholdLocked: true });
  assert.equal(locked.severity, 'P0');
  assert.match(locked.observation, /limit 2 mm, locked in the constraints\)/);
  assert.doesNotMatch(locked.observation, /clean result/);
  assert.doesNotMatch(stitching([2.78], undefined, { stitchViaThresholdLocked: true })[0].suggestion, /speed/);
});
