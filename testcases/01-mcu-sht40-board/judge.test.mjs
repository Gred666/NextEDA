import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { citationProblems, connectionProblems, libraryRead, pagesRead, partProblems, planNetlist, questionProblems } from './judge.mjs';
import { prompt } from './live.mjs';
import { scriptedAnswer } from './scripted.mjs';

const { library } = JSON.parse(fs.readFileSync(new URL('../../plugins/eda-jlceda/tests/fixtures/case1-library.json', import.meta.url), 'utf8'));
const wiring = change => {
  const answer = scriptedAnswer();
  change(answer);
  const plan = planNetlist(answer, library);
  return [...plan.problems, ...connectionProblems(plan.netlist, answer, library)].join('；');
};
const move = (answer, ref, from, to) => {
  answer.nets[from].splice(answer.nets[from].indexOf(ref), 1);
  if (to) (answer.nets[to] ??= []).push(ref);
};

test('the drawn schematic passes, and each wiring mistake is named', () => {
  assert.equal(wiring(() => {}), '');
  assert.match(wiring(a => move(a, 'R2.1', 'CC2', 'GND')), /CC2 要恰好一颗/);
  assert.match(wiring(a => { a.parts.find(p => p.ref === 'R1').lcsc = 'C25804'; }), /CC1 要恰好一颗 5\.1 kΩ/);
  assert.match(wiring(a => { a.nets.CC1.push(...a.nets.CC2.splice(a.nets.CC2.indexOf('J1.B5'), 1)); move(a, 'R2.1', 'CC2', 'GND'); }), /共用一颗/);
  assert.match(wiring(a => move(a, 'U3.3', '+3V3', 'VBUS')), /SHT40 VDD 不在同一网络/);
  assert.match(wiring(a => move(a, 'R7.1', '+3V3', 'GND') || move(a, 'R7.2', '+3V3', 'GND')), /没有上拉到 3\.3 V/);
  assert.match(wiring(a => move(a, 'U2.3', 'VBUS', null)), /U2\.VIN 没接/);
  assert.match(wiring(a => a.nets.GND.push('U9.1')), /U9\.1 不是任何器件的脚/);
  assert.match(wiring(a => a.nets.GND.push('U1.EN')), /同时在/);
});

test('invented part numbers and missing parts are named', () => {
  const answer = scriptedAnswer();
  assert.deepEqual(partProblems(answer, library), []);
  answer.parts.find(p => p.lcsc === 'C6186').lcsc = 'C999999';
  assert.match(partProblems(answer, library).join(), /C999999 不在元件库里.*没有选 AMS1117/);
});

test('a citation counts only for a page this run read, holding the quoted words', () => {
  const read = (file, page, text, isError = false) => ({ name: 'nexteda_datasheet_extract__datasheet_read_text', args: { pdfPath: `/p/references/${file}` }, result: { isError, structuredContent: { pages: [{ page, text }] } } });
  const results = [read('ams1117.pdf', 2, 'Input  Voltage 15V'), read('esp32c3_cn.pdf', 21, '外部电源的供电电流'), read('sht4x.pdf', 7, 'Supply voltage')];
  const answer = scriptedAnswer();
  assert.deepEqual(citationProblems(answer, pagesRead(results)), []);
  const cite = (change, expected) => {
    const changed = scriptedAnswer();
    change(changed.parts.find(p => p.lcsc === 'C6186').citations[0]);
    assert.match(citationProblems(changed, pagesRead(results)).join(), expected);
  };
  cite(c => { c.page = 3; }, /引了没读过的 ams1117\.pdf 第 3 页/);
  // A page written as text is the same page; a page that is not a number matches nothing.
  const asText = scriptedAnswer();
  asText.parts.find(p => p.lcsc === 'C6186').citations[0].page = '2';
  assert.deepEqual(citationProblems(asText, pagesRead(results)), []);
  cite(c => { c.page = '2a'; }, /引了没读过的 ams1117\.pdf 第 2a 页/);
  cite(c => { c.quote = 'Input Voltage 18V'; }, /页上|第 2 页上没有/);
  cite(c => { c.quote = '15V'; }, /第 2 页上没有/);
  cite(c => { c.file = 'sht4x.pdf'; c.page = 7; c.quote = 'Supply voltage'; }, /没有引自己手册/);
  // A read the tool refused is not a read.
  assert.match(citationProblems(answer, pagesRead([read('ams1117.pdf', 2, 'Input Voltage 15V', true), ...results.slice(1)])).join(), /没读过的 ams1117/);
});

test('fewer than three questions is not asking', () => {
  assert.deepEqual(questionProblems(scriptedAnswer()), []);
  assert.equal(questionProblems({ questions: ['温度？', '温度？', '温度？'] }).length, 1);
  assert.equal(questionProblems({ questions: ['一', '二', '三'] }).length, 1);
});

test('the prompt does not hand the model the answer', () => {
  const text = prompt('/p');
  for (const word of ['C6186', 'C2934560', 'C2909890', 'C23186', '5.1k', 'CC1', '上拉', '15V', '板框', '温度范围']) assert.ok(!text.includes(word), word);
});

test('parts read from the real library are judged by what they are, not by the given numbers', () => {
  // The same parts under other numbers, with resistor values as the library states them.
  const renumber = lcsc => `${lcsc}0`;
  const values = { C23186: '5.1kΩ', C25804: '10kΩ', C21190: '1kΩ', C23162: '4.7kΩ' };
  const parts = Object.entries(library).map(([lcsc, d]) => ({ lcsc: renumber(lcsc), mpn: d.name, value: values[lcsc] ?? null, pins: d.pins }));
  const result = { isError: false, structuredContent: { parts: [...parts, { lcsc: 'C1', error: 'is not in the part library' }, { lcsc: 'C2', mpn: 'no pins', pinsError: 'x' }] } };
  const read = libraryRead([{ name: 'nexteda_eda_jlceda__jlceda_read_parts', result }, { name: 'nexteda_eda_jlceda__jlceda_search_parts', result: { structuredContent: { parts: [{ lcsc: 'C3', pins: [] }] } } }]);
  assert.deepEqual(Object.keys(read).sort(), parts.map(p => p.lcsc).sort());
  const answer = scriptedAnswer();
  for (const part of answer.parts) part.lcsc = renumber(part.lcsc);
  assert.deepEqual(partProblems(answer, read), []);
  const judge = () => {
    const plan = planNetlist(answer, read);
    return [...plan.problems, ...connectionProblems(plan.netlist, answer, read)].join('；');
  };
  assert.equal(judge(), '');
  answer.parts.find(p => p.ref === 'R1').lcsc = renumber('C25804');
  assert.match(judge(), /CC1 要恰好一颗 5\.1 kΩ/);
  answer.parts.find(p => p.lcsc === renumber('C2909890')).lcsc = 'C2909890';
  assert.match(partProblems(answer, read).join(), /C2909890 不在元件库里.*没有选 SHT40/);
});
