import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { requirementIds, traceProblems } from './trace.mjs';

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
