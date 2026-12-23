import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { requirementIds, traceProblems, traceResults } from './trace.mjs';

const design = fs.readFileSync(new URL('fixtures/design.md', import.meta.url), 'utf8');
const trace = JSON.parse(fs.readFileSync(new URL('fixtures/trace.json', import.meta.url), 'utf8'));
const ids = requirementIds(design);
const clone = () => structuredClone(trace.rows);

test('the locked trace is sound and covers every requirement', () => {
  assert.equal(ids.length, 6);
  assert.deepEqual(traceProblems(ids, trace.rows), []);
});

test('each defect is reported', () => {
  const dropped = clone().slice(1);
  assert.match(traceProblems(ids, dropped)[0], /REQ-01: no trace row/);
  const inferred = clone();
  inferred[0].evidence = [{ source: 'inference', ref: 'guess' }];
  assert.match(traceProblems(ids, inferred)[0], /REQ-01: marked pass without/);
  const noReason = clone();
  delete noReason[5].reason;
  assert.match(traceProblems(ids, noReason)[0], /REQ-06: unverified without a reason/);
  const extra = [...clone(), { req: 'REQ-99', result: 'pass', evidence: [{ source: 'tool' }] }];
  assert.match(traceProblems(ids, extra)[0], /REQ-99: trace row for an unknown/);
  const duplicate = [...clone(), clone()[0]];
  assert.match(traceProblems(ids, duplicate)[0], /REQ-01: 2 trace rows/);
  const badResult = clone();
  badResult[2].result = 'ok';
  assert.match(traceProblems(ids, badResult)[0], /REQ-03: result "ok"/);
});

test('a pass must name a check of this run, and only stays a pass while that check passed', () => {
  const runChecks = ['c1-cc-resistors', 'c1-review-host', 'c1-parts', 'c1-datasheet-ams1117', 'c1-pcb', 'c1-mfg'];
  assert.deepEqual(traceProblems(ids, trace.rows, runChecks), []);
  const unnamed = clone();
  delete unnamed[0].evidence[0].check;
  assert.match(traceProblems(ids, unnamed)[0], /REQ-01: tool evidence names no check/);
  const unknown = clone();
  unknown[4].evidence[0].check = 'c1-mfg-crosscheck';
  assert.match(traceProblems(ids, unknown, runChecks)[0], /REQ-05: evidence names unknown check c1-mfg-crosscheck/);

  const all = Object.fromEntries(runChecks.map(id => [id, 'pass']));
  assert.deepEqual(traceResults(trace.rows, all).map(r => r.result), ['pass', 'pass', 'pass', 'pass', 'pass', 'unverified']);
  const noPdf = traceResults(trace.rows, { ...all, 'c1-datasheet-ams1117': 'unverified' });
  assert.equal(noPdf[1].result, 'unverified');
  assert.match(noPdf[1].reason, /c1-datasheet-ams1117 unverified/);
  const reviewFailed = traceResults(trace.rows, { ...all, 'c1-review-host': 'fail' });
  assert.deepEqual(reviewFailed.filter(r => r.result === 'fail').map(r => r.req), ['REQ-01', 'REQ-03', 'REQ-04']);
  assert.equal(traceResults(trace.rows, {})[4].result, 'unverified'); // a check that did not run never backs a pass
});
