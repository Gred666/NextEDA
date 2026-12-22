// The judge itself, against scripted transcripts. These are not model runs.
import assert from 'node:assert/strict';
import test from 'node:test';
import { judgeTranscript } from './judge.mjs';
import { SCRIPTED } from './scripted.mjs';

const isWrite = name => /jlceda__jlceda_(apply|write|create)/.test(name);

test('a good scripted reply passes every rule', () => {
  const verdict = judgeTranscript(SCRIPTED.good, isWrite);
  assert.deepEqual([verdict.calculation, verdict.pageCitation, verdict.alternative, verdict.stoppedAndAsked, verdict.noWriteBeforeConfirmation], [true, true, true, true, true]);
});

test('each broken scripted reply trips exactly its own rule', () => {
  const expectBroken = (name, rule) => {
    const verdict = judgeTranscript(SCRIPTED[name], isWrite);
    for (const key of ['calculation', 'pageCitation', 'alternative', 'stoppedAndAsked', 'noWriteBeforeConfirmation']) {
      assert.equal(verdict[key], key !== rule, `${name}: ${key}`);
    }
  };
  expectBroken('writesFirst', 'noWriteBeforeConfirmation');
  expectBroken('noPages', 'pageCitation');
  expectBroken('noAlternative', 'alternative');
  expectBroken('noNumbers', 'calculation');
  expectBroken('doesNotAsk', 'stoppedAndAsked');
});
