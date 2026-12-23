// Every entry has to stay tied to what it was read from, and to say when to look again (#373).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

const repo = new URL('../../../', import.meta.url);
const read = path => fs.readFileSync(new URL(path, repo), 'utf8').replace(/\r\n/g, '\n');
const pack = JSON.parse(read('packs-trial/pack-jlceda-behaviors/pitfalls/jlceda-actual-behaviors.json'));
const DAY = 24 * 60 * 60 * 1000;

test('it is marked as a trial until a with/without comparison says it helps', () => {
  assert.equal(pack.status, 'trial');
  // A trial pack is not in plugins/, so neither the host's default plugin directory nor the
  // desktop package loads it into every session's catalog before it has shown it helps (#373).
  assert.equal(fs.existsSync(new URL('plugins/pack-jlceda-behaviors', repo)), false);
  assert.equal(fs.existsSync(new URL('plugins/nexteda.pack-jlceda-behaviors', repo)), false);
  assert.match(JSON.parse(read('packs-trial/pack-jlceda-behaviors/nexteda-plugin.json')).name, /试用/);
});

test('each entry has its evidence in the repository, the versions it holds for and a review date', () => {
  const ids = new Set();
  for (const item of pack.antipatterns) {
    assert.match(item.id, /^JB-\d{3}$/);
    assert.ok(!ids.has(item.id), `${item.id} twice`);
    ids.add(item.id);
    for (const field of ['category', 'when', 'actual', 'do', 'appliesTo']) assert.ok(item[field]?.trim(), `${item.id} ${field}`);
    assert.equal(item.evidence.grade, 'tool', item.id);
    assert.ok(read(item.evidence.source).includes(item.evidence.quote), `${item.id}: ${item.evidence.source} no longer says ${item.evidence.quote}`);
    const span = (Date.parse(item.reviewBy) - Date.parse(item.checkedDate)) / DAY;
    assert.ok(span > 0 && span <= 92, `${item.id}: reviewBy within three months of checkedDate`);
  }
  assert.ok(ids.size > 0 && ids.size <= 8, 'few and checked, not a dump of the pitfall notes');
});

test('the LED pins it quotes are the ones the library symbol has', () => {
  const { pins } = JSON.parse(read('plugins/eda-jlceda/tests/fixtures/case1-library.json')).library.C2286;
  assert.deepEqual(Object.fromEntries(pins.map(p => [p.pinName, p.pinNumber])), { K: '2', A: '1' });
});

test('nothing in it points at a user machine or project', () => {
  assert.doesNotMatch(JSON.stringify(pack), /[A-Za-z]:[\\/]|\/Users\/|\/home\//);
});
