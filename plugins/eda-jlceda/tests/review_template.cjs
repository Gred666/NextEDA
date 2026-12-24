// Run the review export against a fake editor: what it reads of a schematic, and what stops it.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const template = name => readFileSync(join(__dirname, '../templates/v1', name), 'utf8');
// Node has no FileReader; the editor's page does.
class FileReader {
  async readAsDataURL(file) {
    this.result = 'data:;base64,' + Buffer.from(await file.arrayBuffer()).toString('base64');
    this.onload();
  }
}
const run = (eda, args) => new AsyncFunction('eda', 'FileReader', '__NEXTEDA_ARGS__',
  template('common.js') + '\n' + template('review.js'))(eda, FileReader, {target, ...args});

const target = {projectId:'p', schematic:'sch', page:'p1', pcb:'pcb'};
const shape = states => Object.fromEntries(Object.entries(states).map(([k, v]) => [`getState_${k}`, () => v]));
const pin = (number, x, extra = {}) =>
  ({...shape({PinNumber:number, PinName:'N' + number, NoConnected:false, X:x, Y:5, ...extra}), getState_pinType:() => 'IN'});
const component = (type, id, states, pins = []) =>
  ({...shape({ComponentType:type, PrimitiveId:id, ...states}), getAllPins:async () => pins});
const part = (id, designator, uid, pins) => component('part', id, {Designator:designator, UniqueId:uid, SubPartName:id + '.1'}, pins);

function editor() {
  const calls = [], state = {open:null, parts:{
    p1:[
      component('sheet', 'frame', {}),
      part('a', 'R1', 'g1', [pin('1', 0.123456, {NoConnected:true}), pin('2', 10)]),
      component('netflag', 'f', {UniqueId:undefined, Net:'GND'}, [pin('1', 20)]),
      component('netport', 'q', {UniqueId:undefined, Net:undefined}, [pin('1', 30)]),
      component('short_symbol', 's', {UniqueId:undefined}, [pin('1', 40), pin('2', 50)]),
      component('block', 'b', {UniqueId:undefined}),
    ],
    p2:[part('c', 'U1', 'g2', [])],
  }};
  const file = text => new Blob([text]);
  const eda = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async id => { state.open = id; return 'tab'; }, waitForDocumentReady:async () => true},
    dmt_Schematic:{getAllSchematicsInfo:async () => [
      {uuid:'other', page:[{uuid:'x', name:'X'}]},
      {uuid:'sch', page:[{uuid:'p1', name:'Power'}, {uuid:'p2', name:'MCU'}]}]},
    sch_Drc:{check:async (...args) => { calls.push(['check', ...args]); return [{rule:'SHOWDANDLING'}]; }},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_ManufactureData:{
      getNetlistFile:async (...args) => { calls.push(['netlist', ...args]); return file('{"components":{}}'); },
      getBomFile:async (...args) => { calls.push(['bom', ...args]); return file('B'); },
      getSvgFile:async () => file('<svg/>'),
    },
    sch_PrimitiveComponent:{getAll:async (type, everywhere) =>
      (everywhere ? Object.values(state.parts).flat() : state.parts[state.open])
        .filter(c => !type || c.getState_ComponentType() === type)},
    sch_PrimitiveWire:{getAll:async () => [
      shape({PrimitiveId:'w', Net:undefined, Line:[[0, 5, 10, 5], [10, 5, 10, 9.00001]]})]},
    sch_Primitive:{getPrimitivesBBox:async ids => {
      assert.equal(ids.length, 1);
      calls.push(['box', ids[0]]);
      return ids[0] === 'gone' ? undefined : {minX:1.23456, minY:2, maxX:3, maxY:4};
    }},
  };
  return {eda, calls, state};
}
const text = base64 => Buffer.from(base64, 'base64').toString();

test('the whole schematic is read once, for every page of it', async () => {
  const {eda, calls} = editor();
  const head = await run(eda, {});
  assert.deepEqual(head.pages, [{id:'p1', name:'Power'}, {id:'p2', name:'MCU'}]);
  assert.deepEqual([head.unnumbered, head.drc.length], [0, 1]);
  assert.deepEqual([head.enet, head.bom, head.drawings].map(text), ['{"components":{}}', 'B', '<svg/>']);
  assert.deepEqual(calls, [['check', true, false, true], ['netlist', 'board', 'JLCEDA'], ['bom', 'design', 'csv']]);
});

test('parts the editor would number stop the export before the netlist', async () => {
  for (const [designator, uid, stops] of [
    ['R?', 'g9', 1], ['?', 'g9', 1], ['R7', '', 1], [undefined, 'g9', 1],
    // The editor leaves these as they are (4.1.128, 2026-12-23).
    ['ANT', 'g9', 0], ['R1?', 'g9', 0],
  ]) {
    const {eda, calls, state} = editor();
    state.parts.p2.push(part('n', designator, uid, []));
    const head = await run(eda, {});
    assert.equal(head.unnumbered, stops, `${designator} ${uid}`);
    assert.equal(calls.some(([name]) => name === 'netlist'), !stops, `${designator} ${uid}`);
  }
});

test('a page gives its parts, names, links and wires with the ends of their pins', async () => {
  const {eda, calls} = editor();
  const page = await run(eda, {read:{page:'p1', ids:['w', 'gone']}});
  assert.deepEqual(page.parts, [{id:'a', uid:'g1', designator:'R1', unit:'a.1', pins:[
    {number:'1', name:'N1', pinType:'IN', noConnect:true, x:0.1235, y:5},
    {number:'2', name:'N2', pinType:'IN', noConnect:false, x:10, y:5}]}]);
  assert.deepEqual(page.names.map(n => [n.id, n.kind, n.net, n.pins[0].x]),
    [['f', 'netflag', 'GND', 20], ['q', 'netport', '', 30]]);
  assert.deepEqual(page.links.map(l => [l.id, l.pins.length]), [['s', 2]]);
  assert.deepEqual(page.other, [{id:'b', kind:'block'}]);
  assert.deepEqual(page.wires, [{id:'w', net:'', line:[0, 5, 10, 5, 10, 5, 10, 9]}]);
  assert.deepEqual(page.boxes, Object.assign(Object.create(null), {
    a:{minX:1.2346, minY:2, maxX:3, maxY:4}, w:{minX:1.2346, minY:2, maxX:3, maxY:4}}));
  assert.deepEqual(calls.map(c => c[1]), ['a', 'w', 'gone']);
});

test('every box is read, however many there are', async () => {
  const {eda, state} = editor();
  state.parts.p1 = Array.from({length:40}, (_, i) => part('n' + i, 'R' + i, 'g' + i, []));
  assert.equal(Object.keys((await run(eda, {read:{page:'p1', ids:[]}})).boxes).length, 40);
});

test('answers that are not a schematic are refused', async () => {
  const cases = [
    [e => { e.dmt_Schematic.getAllSchematicsInfo = async () => [{uuid:'other', page:[]}]; }, /missing schematic pages/],
    [e => { e.sch_Drc.check = async () => false; }, /missing ERC details/],
    [e => { e.sch_ManufactureData.getSvgFile = async () => undefined; }, /invalid export size/],
  ];
  for (const [spoil, message] of cases) {
    const {eda} = editor();
    spoil(eda);
    await assert.rejects(run(eda, {}), message);
  }
});
