// The judging of datasheet facts, without any PDF: what passes, fails and did not run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { after, test } from 'node:test';
import { DATASHEETS, checkDatasheets, matchTableFact, matchTextFact } from './datasheet.mjs';
import { sha256File } from './host.mjs';

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nexteda-datasheet-test-'));
after(() => fs.rmSync(tmp, { recursive: true, force: true }));

const cell = (colIndex, value, evidenceSource = 'datasheet', rowIndex = 1, page = 3) => ({ page, tableIndex: 0, rowIndex, colIndex, value, evidenceSource, cellBboxPt: [0, 0, 1, 1] });
const ROW = [cell(0, 'Current Limit'), cell(3, '900'), cell(5, '1,500')];
const SPEC = { name: 'limit', page: 3, find: ['Current Limit'], cells: { 3: '900', 5: '1,500' } };

test('a table fact passes only on the right values, in the right columns, of the right row', () => {
  assert.equal(matchTableFact(ROW, SPEC).status, 'pass');
  assert.equal(matchTableFact(ROW, { ...SPEC, cells: { 3: '1,500', 5: '900' } }).status, 'fail', 'min and max swapped');
  assert.equal(matchTableFact(ROW, { ...SPEC, cells: { 3: '90' } }).status, 'fail', 'a prefix is not the value');
  assert.equal(matchTableFact(ROW, { ...SPEC, find: ['Current Limit', 'Dropout'] }).status, 'fail');
  assert.equal(matchTableFact(ROW, { ...SPEC, page: 2 }).status, 'fail');
  assert.equal(matchTableFact([cell(0, 'Current Limit', 'datasheet', 2), ...ROW.slice(1)], SPEC).status, 'fail', 'value in another row');
});

test('a right value the two parsers did not agree on is unverified, not a pass', () => {
  const doubtful = [ROW[0], cell(3, '900', 'unverified'), ROW[2]];
  assert.equal(matchTableFact(doubtful, SPEC).status, 'unverified');
  // The condition cell may be doubtful: only the listed value cells carry the fact.
  assert.equal(matchTableFact([cell(0, 'Current Limit', 'unverified'), ...ROW.slice(1)], SPEC).status, 'pass');
});

test('a prose fact needs the sentence on that page; line breaks do not matter', () => {
  const pages = [{ page: 2, text: 'SOT-223 package\n ϕ = 90°C/W*' }];
  assert.equal(matchTextFact(pages, { page: 2, phrase: 'SOT-223 package ϕ = 90°C/W' }).status, 'pass');
  assert.equal(matchTextFact(pages, { page: 2, phrase: 'SOT-223 package ϕ = 80°C/W' }).status, 'fail');
  assert.equal(matchTextFact(pages, { page: 3, phrase: 'SOT-223' }).status, 'fail');
});

const pdf = path.join(tmp, 'doc.pdf');
fs.writeFileSync(pdf, 'not really a PDF: the plugin is faked here');
const hostBinary = path.join(tmp, 'nexteda-host');
const binary = path.join(tmp, process.platform === 'win32' ? 'nexteda-datasheet.exe' : 'nexteda-datasheet');
DATASHEETS.testdoc = { file: 'testdoc.pdf', env: 'TESTDOC', sha256: sha256File(pdf), url: 'https://example.invalid/doc.pdf' };
const WANT = [{ key: 'testdoc', id: 'd', part: 'P', facts: [SPEC, { name: 'prose', page: 2, phrase: 'hello' }] }];

const fake = (env, reply) => {
  const calls = [];
  return {
    calls,
    env: name => env[name],
    hostBinary,
    writeEvidence: name => name,
    startHost: async () => ({ project: tmp, host: { callPlugin: async (_, tool, args) => (calls.push({ tool, args }), reply(tool)) } }),
  };
};
const good = tool => ({ structuredContent: tool === 'datasheet_extract' ? { facts: ROW } : { pages: [{ page: 2, text: 'hello' }] } });
const statuses = async ctx => (await checkDatasheets(ctx, WANT)).map(c => [c.id, c.status]);

test('no PDF, a wrong PDF, no plugin binary, a plugin error', async () => {
  fs.rmSync(binary, { force: true });
  assert.deepEqual(await statuses(fake({}, good)), [['d', 'unverified'], ['d-text', 'unverified']]);
  assert.deepEqual(await statuses(fake({ TESTDOC: path.join(tmp, 'gone.pdf') }, good)), [['d', 'unverified'], ['d-text', 'unverified']]);
  const other = path.join(tmp, 'other.pdf');
  fs.writeFileSync(other, 'another revision');
  assert.deepEqual(await statuses(fake({ TESTDOC: other }, good)), [['d', 'fail'], ['d-text', 'fail']]);
  assert.deepEqual(await statuses(fake({ TESTDOC: pdf }, good)), [['d', 'unverified'], ['d-text', 'unverified']]);
  fs.writeFileSync(binary, '');
  assert.deepEqual(await statuses(fake({ TESTDOC: pdf }, () => ({ isError: true, content: [] }))), [['d', 'fail'], ['d-text', 'fail']]);
});

test('with the PDF: both tools are asked for the listed pages only, and no crops', async () => {
  fs.writeFileSync(binary, '');
  const dir = path.join(tmp, 'sheets');
  fs.mkdirSync(dir, { recursive: true });
  fs.copyFileSync(pdf, path.join(dir, 'testdoc.pdf'));
  const ctx = fake({ NEXTEDA_DATASHEET_DIR: dir }, good);
  assert.deepEqual(await statuses(ctx), [['d', 'pass'], ['d-text', 'pass']]);
  assert.deepEqual(ctx.calls.map(c => [c.tool, c.args.pages, c.args.cropOnDisagree]), [['datasheet_extract', [3], false], ['datasheet_read_text', [2], undefined]]);
  const [table] = await checkDatasheets(fake({ TESTDOC: pdf }, tool => (tool === 'datasheet_extract' ? { structuredContent: { facts: [ROW[0], cell(3, '900', 'unverified'), ROW[2]] } } : good(tool))), WANT);
  assert.equal(table.status, 'unverified');
  assert.ok(table.reason);
  const [wrong] = await checkDatasheets(fake({ TESTDOC: pdf }, tool => (tool === 'datasheet_extract' ? { structuredContent: { facts: [ROW[0], cell(3, '800'), ROW[2]] } } : good(tool))), WANT);
  assert.equal(wrong.status, 'fail');
  assert.match(wrong.actual, /应为「900」，抽到「800」/);
});
