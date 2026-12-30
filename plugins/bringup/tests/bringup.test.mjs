import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { buildChecklist, evaluate, ohms, renderChecklist, sourced } from '../lib/checklist.mjs';
import { MAX_PER_CALL, checkReadings, evidenceOf, experienceOf, renderReport } from '../lib/readings.mjs';

/** A regulator from VIN to V33, a pulled-up line, a divider to ground, two resistors in parallel, an LED. */
function netlist() {
  const part = (ref, value, ...nets) => ({
    props: { Designator: ref, Value: value },
    pinInfoMap: Object.fromEntries(nets.map((net, i) => [i + 1, { number: String(i + 1), net }])),
  });
  return {
    components: Object.fromEntries(
      [
        part('J1', '', 'VIN', 'GND'),
        part('U1', '', 'VIN', 'V33', 'GND'),
        part('C1', '10uF', 'V33', 'GND'),
        part('R1', '10kΩ', 'V33', 'LINE'),
        part('U2', '', 'LINE', 'CC', 'V33'),
        part('R2', '10k', 'CC', 'GND'),
        part('R3', '10K', 'CC', 'GND'),
        part('R4', '1kΩ', 'V33', 'LED_A'),
        part('LED1', '', 'LED_A', 'GND'),
      ].map(c => [c.props.Designator, c]),
    ),
  };
}

const SHEET = 'a'.repeat(64);
const src = quote => [{ datasheet: SHEET, page: 3, quote }];
const facts = () => ({
  rails: [
    { net: 'VIN', min: { value: 4.7, sources: src('VIN min 4.7 V') } },
    { net: 'V33', min: { formula: '3.2-25/1000', sources: src('VOUT 3.2 V, load regulation 25 mV') }, max: { value: 3.4, sources: src('VOUT max 3.4 V') } },
  ],
  supplyLimit: { value: 0.5, sources: src('IVDD 0.5 A') },
  requirements: { LINE: ['REQ-09'] },
});
const byId = list => Object.fromEntries(list.items.map(i => [i.id, i]));
const readings = (values, extra = {}) => ({
  simulated: true,
  prototype: 'P1',
  readings: Object.entries(values).map(([item, [value, unit]]) => ({ item, value, unit })),
  ...extra,
});

test('every range comes from a source; what cannot be derived is left open', () => {
  const list = buildChecklist(netlist(), facts());
  const items = byId(list);
  assert.deepEqual([items['V:V33'].min, items['V:V33'].max], [3.175, 3.4]);
  assert.deepEqual([items['V:LINE'].min, items['V:LINE'].max], [3.175, 3.4]);
  assert.deepEqual(items['V:LINE'].decidingParts, ['R1（10kΩ）']);
  assert.equal(items['R:CC'].nominal, 5000);
  assert.equal(items['R:CC'].min, null, 'no tolerance was sourced');
  assert.equal(items['R:V33'].nominal, null);
  assert.equal(items['V:LED_A'].max, null, 'an LED sets that voltage, not the rail');
  assert.deepEqual(list.sequence[1].from, ['U1（自 VIN）']);
  assert.equal(list.supplyLimit.value, 0.5);
  assert.match(renderChecklist(list), /限流：0\.5 A/);

  const bare = buildChecklist(netlist());
  assert.ok(bare.items.every(i => i.min === null && i.max === null));
  assert.match(renderChecklist(bare), /限流：待定/);

  const toleranced = buildChecklist(netlist(), { ...facts(), tolerances: { R2: { percent: 1, sources: src('±1%') }, R3: { percent: 5, sources: src('±5%') } } });
  assert.deepEqual([byId(toleranced)['R:CC'].min, byId(toleranced)['R:CC'].max], [4750, 5250]);
  // One of the two parallel resistors has no sourced tolerance, so the pair's range is unknown.
  const half = buildChecklist(netlist(), { ...facts(), tolerances: { R2: { percent: 1, sources: src('±1%') } } });
  assert.deepEqual([byId(half)['R:CC'].min, byId(half)['R:CC'].max], [null, null]);
});

test('a number without a source that says it is refused', () => {
  for (const [entry, wanted] of [
    [{ value: 3.3 }, /no sources/],
    [{ value: 3.3, sources: src('VOUT 3.2 V') }, /in no quote/],
    [{ formula: '3.2-0.5', sources: src('VOUT 3.2 V') }, /in no quote/],
    [{ formula: '3.2', value: 3.3, sources: src('VOUT 3.2 V') }, /is not/],
    [{ formula: 'process.exit(1)', sources: src('1') }, /formula/],
    [{ value: 3.3, sources: [{ datasheet: 'x', page: 1, quote: '3.3' }] }, /sha256/],
    [{ value: 3.3, sources: [{ datasheet: SHEET, page: 0, quote: '3.3' }] }, /page/],
  ]) {
    assert.throws(() => sourced(entry, 'x'), wanted, JSON.stringify(entry));
  }
  assert.equal(sourced({ value: 1100, sources: src('limit 1,100 mA') }, 'x').value, 1100);
  assert.equal(evaluate('2+3*(4-1)/9'), 3);
  assert.throws(() => buildChecklist(netlist(), { rails: [{ net: 'NOPE' }] }), /no net NOPE/);
  assert.throws(() => buildChecklist(netlist(), { ground: 'AGND' }), /no net AGND/);
});

test('resistor values are read or refused, never guessed', () => {
  for (const [text, value] of [['5.1kΩ', 5100], ['4k7', 4700], ['10K', 10000], ['470R', 470], ['100', 100], ['2.2M', 2.2e6], ['1.5 kohm', 1500]]) {
    assert.equal(ohms(text), value, text);
  }
  for (const text of ['', '10uF', '5.1k5', '4 7', 'NC', '10m']) assert.equal(ohms(text), null, text);
});

test('readings pass, fail or stay unverified, and a failure names the net and parts', () => {
  const list = buildChecklist(netlist(), facts());
  const report = checkReadings(list, readings({ 'V:VIN': [5.05, 'V'], 'V:V33': [3300, 'mV'], 'V:LINE': [0.02, 'V'], 'R:CC': [5.02, 'kΩ'], 'R:V33': [900, 'Ω'] }));
  const verdict = Object.fromEntries(report.results.map(r => [r.id, r.verdict]));
  assert.deepEqual(verdict, { 'R:VIN': 'unverified', 'R:V33': 'unverified', 'R:CC': 'unverified', 'V:VIN': 'pass', 'V:V33': 'pass', 'V:LED_A': 'unverified', 'V:LINE': 'fail' });
  assert.equal(report.verdict, 'fail');
  const text = renderReport(report);
  for (const wanted of ['模拟数据', 'V:LINE 不过', 'R1（10kΩ）', 'U2.1', 'REQ-09']) assert.ok(text.includes(wanted), wanted);

  // A short anywhere, and an open where a resistor should be, fail without any tolerance.
  const broken = checkReadings(list, readings({ 'R:CC': ['open', 'Ω'], 'R:V33': ['short', 'Ω'], 'R:VIN': ['open', 'Ω'] }));
  assert.deepEqual(broken.results.filter(r => r.verdict === 'fail').map(r => r.id), ['R:V33', 'R:CC']);
});

test('only real readings become measurement evidence', () => {
  const list = buildChecklist(netlist(), facts());
  const values = { 'V:V33': [3.3, 'V'], 'V:LINE': [0, 'V'], 'R:CC': [5000, 'Ω'] };
  assert.deepEqual(evidenceOf(checkReadings(list, readings(values)), 'r.json'), []);
  const real = checkReadings(list, readings(values, { simulated: false, instrument: { model: 'UT61E+' } }));
  const evidence = evidenceOf(real, 'r.json sha256:1');
  // One call, so one card: the first reading on top, the rest in `also`.
  assert.equal(evidence.length, 1);
  const [{ also, ...first }] = evidence;
  assert.deepEqual(
    [first.source, first.instrument, first.reference, first.verdict, first.reading, first.dependsOn],
    ['measurement', 'UT61E+', 'r.json sha256:1', 'pass', '3.3 V', ['unit:P1:C1.1']],
  );
  assert.deepEqual(also.map(e => [e.verdict, e.reading, e.dependsOn]), [['fail', '0 V', ['unit:P1:R1.2']]]);
});

test('open and short are said in words, and more than one call takes is split', () => {
  const results = Array.from({ length: MAX_PER_CALL + 1 }, (_, i) => ({
    id: `R:N${i}`,
    testPoint: `R${i}.1`,
    detail: 'd',
    verdict: 'fail',
    reading: i ? { value: 'short', unit: 'Ω', statistic: 'single' } : { value: 'open', unit: 'Ω', statistic: 'min' },
  }));
  const instrument = { model: 'DM', serial: 'S1', firmware: '2' };
  const calls = evidenceOf({ simulated: false, prototype: 'P1', instrument, results }, 'r.json');
  assert.deepEqual(calls.map(c => 1 + (c.also?.length ?? 0)), [MAX_PER_CALL, 1]);
  assert.deepEqual([calls[0].instrument, calls[0].reading, calls[0].also[0].reading], ['DM / S1 / 2', '开路，min', '对地短路']);
  assert.ok(!('also' in calls[1]));
  assert.equal(calls[1].instrument, 'DM / S1 / 2');
});

test('a working board drafts its parts for the experience library, and nothing else does', () => {
  const list = buildChecklist(netlist(), facts());
  const part = (Designator, mpn, extra = {}) => ({
    props: { Designator, Manufacturer: 'AMS', 'Manufacturer Part': mpn, 'Supplier Footprint': 'SOT-223', 'Supplier Part': 'C6186', ...extra },
  });
  const bom = {
    components: {
      a: part('U1', 'AMS1117'),
      b: part('U3', 'AMS1117'),
      c: part('U2', 'ESD', { Manufacturer: ' ' }),
      d: part('TP1', 'PAD', { 'Add into BOM': 'no' }),
    },
  };
  const real = values => checkReadings(list, readings(values, { simulated: false, instrument: { model: 'DM' } }));
  const good = experienceOf(real({ 'V:V33': [3.3, 'V'] }), bom, 'V1', 'r.json sha256:1');
  assert.equal(good.experience.length, 1);
  const [entry, ...rest] = good.experience[0].parts;
  assert.equal(good.experience[0].action, 'record');
  assert.deepEqual(rest, []);
  assert.deepEqual([entry.manufacturer, entry.mpn, entry.package, entry.lcsc], ['AMS', 'AMS1117', 'SOT-223', 'C6186']);
  assert.deepEqual(entry.board, { version: 'V1', samples: 'P1（r.json sha256:1）' });
  assert.match(entry.conditions, /没带载、没测温度。实测 V33=3\.3 V$/);
  assert.ok(!('measurement' in entry));
  assert.deepEqual(good.experienceUnnamed, ['U2']);

  for (const [report, why] of [
    [checkReadings(list, readings({ 'V:V33': [3.3, 'V'] })), /模拟/],
    [real({ 'V:V33': [3.3, 'V'], 'R:CC': ['short', 'Ω'] }), /不过/],
    [real({}), /没有一项/],
  ]) {
    const out = experienceOf(report, bom, 'V1', 'r');
    assert.match(out.experienceSkipped, why);
    assert.ok(!('experience' in out));
  }

  const many = { components: Object.fromEntries(Array.from({ length: 101 }, (_, i) => [i, part(`R${i}`, `M${i}`)])) };
  const drafted = reference => experienceOf(real({ 'V:V33': [3.3, 'V'] }), many, 'V1', reference).experience;
  assert.deepEqual(drafted('r').map(c => c.parts.length), [100, 1]);
  // Long entries: fewer to a call, so the person can be shown each of them whole.
  const long = drafted('r'.repeat(600));
  assert.equal([...long[0].parts[0].board.samples].length, 500);
  assert.equal(long.flatMap(c => c.parts).length, 101);
  assert.ok(long.length > 2 || long[0].parts.length < 100);
  for (const call of long) assert.ok(JSON.stringify(call).length < 64_000);
});

test('a readings file that could mislead is refused', () => {
  const list = buildChecklist(netlist(), facts());
  for (const [data, wanted] of [
    [{ prototype: 'P1', readings: [] }, /simulated/],
    [{ simulated: false, prototype: 'P1', readings: [] }, /instrument/],
    [{ simulated: true, prototype: 'board 1', readings: [] }, /prototype/],
    [readings({ 'V:NOPE': [1, 'V'] }), /no checklist item/],
    [{ ...readings({}), readings: [{ item: 'V:V33', value: 3, unit: 'V' }, { item: 'V:V33', value: 3.3, unit: 'V' }] }, /twice/],
    [readings({ 'V:V33': [3.3, 'A'] }), /unit/],
    [readings({ 'V:V33': ['open', 'V'] }), /resistance reading/],
    [readings({ 'V:V33': ['3.3', 'V'] }), /number/],
  ]) {
    assert.throws(() => checkReadings(list, data), wanted, JSON.stringify(data));
  }
});

test('the server writes into the run directory and refuses readings of another netlist', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-bringup-'));
  const file = (name, data) => {
    const to = path.join(dir, name);
    fs.writeFileSync(to, JSON.stringify(data));
    return to;
  };
  const board = file('board.enet', netlist());
  const factsFile = file('facts.json', facts());
  const sha = createHash('sha256').update(fs.readFileSync(board)).digest('hex');
  const server = spawn(process.execPath, [fileURLToPath(new URL('../mcp/server.mjs', import.meta.url))], { stdio: ['pipe', 'pipe', 'inherit'] });
  const lines = readline.createInterface({ input: server.stdout })[Symbol.asyncIterator]();
  let id = 0;
  const call = async (name, args) => {
    const runDir = fs.mkdtempSync(path.join(dir, 'run-'));
    server.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: ++id, method: 'tools/call', params: { name, arguments: args, _meta: { 'io.nexteda/runDir': runDir } } })}\n`);
    return { ...JSON.parse((await lines.next()).value).result, runDir };
  };
  try {
    const listed = await call('bringup_checklist', { netlist: board, facts: factsFile });
    assert.equal(listed.structuredContent.netlistSha256, sha);
    assert.deepEqual(fs.readdirSync(listed.runDir).sort(), ['checklist.json', 'checklist.md']);

    const good = file('readings.json', { ...readings({ 'V:V33': [3.3, 'V'] }), netlistSha256: sha });
    const checked = await call('bringup_check_readings', { netlist: board, facts: factsFile, readings: good });
    assert.equal(checked.structuredContent.counts.pass, 1);
    assert.ok(!('experienceSkipped' in checked.structuredContent));
    const drafted = await call('bringup_check_readings', { netlist: board, facts: factsFile, readings: good, boardVersion: 'V1' });
    assert.match(drafted.structuredContent.experienceSkipped, /模拟/);

    const stale = file('stale.json', { ...readings({}), netlistSha256: 'b'.repeat(64) });
    for (const [args, wanted] of [
      [{ netlist: board, readings: stale }, /another netlist/],
      [{ netlist: 'board.enet', readings: good }, /absolute/],
      [{ netlist: board, readings: path.join(dir, 'none.json') }, /ENOENT/],
      [{ netlist: board, readings: good, extra: 1 }, /unknown arguments/],
      [{ netlist: board, readings: good, boardVersion: ' ' }, /boardVersion/],
    ]) {
      const out = await call('bringup_check_readings', args);
      assert.equal(out.isError, true);
      assert.match(out.content[0].text, wanted);
    }
  } finally {
    server.stdin.end();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
