// Run the actual v1 read template with a local, read-only editor fixture.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readdirSync, readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const read = new AsyncFunction('eda', '__NEXTEDA_ARGS__', readFileSync(join(__dirname,
  '../templates/v1/common.js'), 'utf8') + '\nreturn await schematic();');

const name = 'resistor.1';
const pins = [{pinId:'e1', pinNumber:'1', pinName:'A'}, {pinId:'e2', pinNumber:'2', pinName:'B'}];
function fixture() {
  const data = {names:[name], symbol:'s', geometry:'s', source:name, canvas:name,
    geometryPins:pins, componentPins:pins.toReversed(), calls:[]};
  const editor = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async () => 'tab', waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_PrimitiveComponent:{getAll:async () => ['R1','R2'].map(ref => ({
      getState_Designator:() => ref, getState_PrimitiveId:() => ref, getState_ComponentType:() => 'part',
      getState_SubPartName:() => data.canvas,
      getState_Symbol:() => ({uuid:'s', libraryUuid:'origin-not-project'}),
    }))},
    sch_SourcePrimitiveComponent:{get:async ({primitiveId:id}) => ({ok:true, value:{
      primitiveId:id, designator:id, subPartName:data.source, x:0, y:0, properties:{},
      pins:data.componentPins,
    }})},
    sch_SourcePin:{getGeometry:async () => ({ok:true, value:data.componentPins})},
    sch_PrimitiveWire:{getAll:async () => []},
    sch_ManufactureData:{getNetlistFile:async () => ({text:async () => '!PADS-\n*END*'})},
    lib_Symbol:{
      get:async (...args) => {
        data.calls.push(args);
        return {uuid:data.symbol, subPartNames:data.names};
      },
      getGeometry:async (...args) => {
        data.calls.push(args);
        return {uuid:data.geometry, pins:data.geometryPins};
      },
    },
  };
  const run = async () => (await read(editor, {target:{projectId:'p',page:'sheet'}})).singleUnits;
  return {data, run, editor};
}

test('one project lookup per symbol per read, independent of pin order', async () => {
  const {data,run} = fixture();
  const units = await run();
  assert.deepEqual(Object.keys(units), ['R1','R2']);
  assert.deepEqual(units.R1, {symbolId:'s', subPart:name, unit:1});
  assert.deepEqual(units.R2, units.R1);
  assert.deepEqual(data.calls, [['s','project'],['s','project',name]]);
  data.names.push('resistor.2');
  assert.equal(Object.keys(await run()).length, 0);
  assert.equal(data.calls.length, 3);
});

test('do not infer unit 1 from a suffix or an incomplete or conflicting record', async () => {
  for (const patch of [
    {names:[]}, {names:undefined}, {names:['other.1']}, {names:[name,'resistor.2']},
    {symbol:'other'}, {geometry:'other'}, {source:'other'}, {canvas:undefined},
    {componentPins:[pins[0]]}, {componentPins:[pins[0],pins[0]]},
    {geometryPins:[pins[1],pins[1]]}, {geometryPins:[]},
    {geometryPins:[pins[0],{pinNumber:'2',pinName:'different'}]},
    {geometryPins:[pins[0],{pinNumber:' ',pinName:'B'}]},
    {geometryPins:[pins[0],{pinNumber:2,pinName:'B'}]},
    {names:[' '],source:' ',canvas:' '},
  ]) {
    const {data,run} = fixture();
    Object.assign(data,patch);
    assert.deepEqual(Object.keys(await run()), [], JSON.stringify(patch));
  }
});

test('an inconsistent first instance cannot poison or certify a second instance', async () => {
  const {editor,run} = fixture();
  const original = editor.sch_PrimitiveComponent.getAll;
  editor.sch_PrimitiveComponent.getAll = async () => {
    const parts = await original();
    parts[0].getState_SubPartName = () => 'other';
    return parts;
  };
  const detail = editor.sch_SourcePrimitiveComponent.get;
  editor.sch_SourcePrimitiveComponent.get = async ref => {
    const result = await detail(ref);
    if (ref.primitiveId === 'R1') result.value.subPartName = 'other';
    return result;
  };
  assert.deepEqual(Object.keys(await run()), ['R2']);
});

// The two halves of an LM358 as 4.1.128 reports them: one designator, one symbol, two units, and
// every symbol answering with the pins of both halves placed as if they were its own.
function amplifier() {
  const {editor} = fixture();
  const halves = [
    {id:'b', x:500, unit:'LM358.2', own:['7', '5', '6'], part:'C7950', noConnect:['7']},
    {id:'a', x:300, unit:'LM358.1', own:['4', '8', '1', '2', '3'], part:'C2059153', noConnect:['1']},
  ];
  const data = {halves, designator:'U4', symbol:() => 'lm358'};
  const offset = {4:0, 8:0, 1:40, 2:-40, 3:-40, 7:40, 5:-40, 6:-40};
  const half = id => data.halves.find(h => h.id === id);
  editor.sch_PrimitiveComponent.getAll = async () => data.halves.map(h => ({
    getState_ComponentType:() => 'part',
    getState_Designator:() => data.designator, getState_PrimitiveId:() => h.id, getState_SubPartName:() => h.unit,
    getState_Symbol:() => ({uuid:data.symbol(h)}),
    getAllPins:async () => h.own.map(n => ({getState_PinNumber:() => n, getState_NoConnected:() => h.noConnect.includes(n)})),
  }));
  editor.sch_SourcePrimitiveComponent.get = async ({primitiveId:id}) => ({ok:true, value:{
    primitiveId:id, designator:data.designator, subPartName:half(id).unit, x:half(id).x, y:700, rotation:id === 'a' ? 0 : 90, mirror:false,
    properties:{'Supplier Part':half(id).part, Supplier:'LCSC'}, pins:half(id).own.map(n => ({pinId:`${id}-${n}`, pinNumber:n})),
  }});
  editor.sch_SourcePin.getGeometry = async ({primitiveId:id}) => ({ok:true, value:['4', '8', '1', '2', '3', '7', '5', '6']
    .map(n => ({pinId:`${id}-${n}`, pinNumber:n, pinName:`P${n}`, x:half(id).x + offset[n], y:700}))});
  editor.lib_Symbol.get = async uuid => ({uuid, subPartNames:['LM358.1', 'LM358.2']});
  return {data, editor};
}
const readAll = editor => read(editor, {target:{projectId:'p',page:'sheet'}});

test('a part drawn as several units is one part, each pin where its own unit is', async () => {
  const {editor} = amplifier();
  const {parts, singleUnits} = await readAll(editor);
  assert.deepEqual(Object.keys(parts), ['U4']);
  const {pins, units, ...first} = parts.U4;
  assert.deepEqual(first, {id:'a', x:300, y:700, supplier_part:'C2059153', supplier:'LCSC', subPart:'LM358.1'});
  assert.deepEqual(pins.map(p => [p.pinNumber, p.pinId, p.x]), [['4', 'a-4', 300], ['8', 'a-8', 300], ['1', 'a-1', 340],
    ['2', 'a-2', 260], ['3', 'a-3', 260], ['7', 'b-7', 540], ['5', 'b-5', 460], ['6', 'b-6', 460]]);
  assert.deepEqual(units, [
    {id:'a', x:300, y:700, subPart:'LM358.1', supplier_part:'C2059153', pins:['4', '8', '1', '2', '3']},
    {id:'b', x:500, y:700, subPart:'LM358.2', supplier_part:'C7950', pins:['7', '5', '6']},
  ]);
  assert.deepEqual(Object.keys(singleUnits), []);
});

test('one unit placed alone has only its own pins', async () => {
  const {data, editor} = amplifier();
  data.halves = data.halves.slice(0, 1);
  const {U4} = (await readAll(editor)).parts;
  assert.deepEqual(U4.pins.map(p => p.pinNumber), ['7', '5', '6']);
  assert.equal(U4.units, undefined);
});

test('units are in order of their number, and a pin on several of them counts once', async () => {
  const {data, editor} = amplifier();
  data.halves[0].unit = 'LM358.10';
  data.halves[0].own.push('8');
  const {U4} = (await readAll(editor)).parts;
  assert.deepEqual(U4.units.map(u => u.subPart), ['LM358.1', 'LM358.10']);
  data.halves[1].unit = 'LM358.9';
  assert.deepEqual((await readAll(editor)).parts.U4.units.map(u => u.id), ['a', 'b']);
  assert.deepEqual(U4.pins.filter(p => p.pinNumber === '8').map(p => p.pinId), ['a-8']);
  assert.deepEqual(U4.units[1].pins, ['8', '7', '5', '6']);
});

test('parts that only share a designator are refused by name', async () => {
  const cases = [
    [d => { d.symbol = h => h.id; }, /different parts are all called U4/],
    [d => { d.symbol = () => undefined; }, /different parts are all called U4/],
    [d => { d.halves[0].unit = 'LM358.1'; }, /more than one part is called U4/],
    [d => { d.halves[0].unit = ''; }, /more than one part is called U4/],
    [d => { d.designator = ''; }, /a part has no designator/],
  ];
  for (const [change, message] of cases) {
    const {data, editor} = amplifier();
    change(data);
    await assert.rejects(readAll(editor), message);
  }
});

test('a page without parts has the nets of the other pages', async () => {
  const {editor} = fixture();
  editor.sch_PrimitiveComponent.getAll = async () => [];
  editor.sch_ManufactureData.getNetlistFile = async () => ({text:async () => '!PADS-\n*SIGNAL* GND\nR1.2 C1.2\n*END*'});
  assert.deepEqual({...(await readAll(editor)).nets}, {GND:['C1.2', 'R1.2']});
  // A new project, nothing drawn anywhere: the editor still gives a netlist, only its headers.
  editor.sch_ManufactureData.getNetlistFile = async () => ({text:async () => '!PADS-\r\n*PART*\r\n*NET*\r\n*END*\r\n'});
  assert.deepEqual({...(await readAll(editor)).nets}, {});
  editor.sch_ManufactureData.getNetlistFile = async () => undefined;
  await assert.rejects(readAll(editor), /missing netlist/);
});

test('pins the editor lists for a part but gives no position for stop the read', async () => {
  const {editor} = fixture();
  editor.sch_SourcePin.getGeometry = async () => ({ok:true, value:pins.slice(1)});
  await assert.rejects(readAll(editor), /incomplete component/);
});

test('inspect takes the marks and properties of every unit', async () => {
  const inspect = new AsyncFunction('eda', '__NEXTEDA_ARGS__', readFileSync(join(__dirname, '../templates/v1/common.js'), 'utf8')
    + '\nasync function pcb() { return {}; }\n' + readFileSync(join(__dirname, '../templates/v1/inspect.js'), 'utf8'));
  const {editor} = amplifier();
  // A ground symbol and the frame: the first belongs to the drawing, the second does not.
  const parts = editor.sch_PrimitiveComponent.getAll;
  const at = (type, id) => ({getState_ComponentType:() => type, getState_PrimitiveId:() => id, getState_Net:() => 'GND',
    getState_X:() => 40, getState_Y:() => 50, getState_Rotation:() => 90,
    getAllPins:async () => [{getState_X:() => 40, getState_Y:() => 60}]});
  editor.sch_PrimitiveComponent.getAll = async type =>
    [...await parts(), ...(type ? [] : [at('netflag', 'f1'), at('sheet', 'frame')])];
  const read = await inspect(editor, {target:{projectId:'p',page:'sheet'}});
  assert.deepEqual({...read.symbols}, {f1:{type:'netflag', net:'GND', x:40, y:50, rotation:90, pins:[[40, 60]]}});
  const {U4} = read.details;
  assert.deepEqual(U4, {rotation:0, mirror:false, properties:{'Supplier Part':'C2059153', Supplier:'LCSC'}, noConnect:['1', '7'],
    unitProperties:[{'Supplier Part':'C2059153', Supplier:'LCSC'}, {'Supplier Part':'C7950', Supplier:'LCSC'}]});
});

test('a project library exception is not an empty result or an invitation to query another library', async () => {
  const {editor,run} = fixture();
  editor.lib_Symbol.get = async () => {throw Error('project worker unavailable');};
  await assert.rejects(run(), /project worker unavailable/);
});

test('target.js accepts drift-compatible expectedVersion and rejects mismatched or truncated versions', async () => {
  const targetFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__', readFileSync(join(__dirname,
    '../templates/v1/target.js'), 'utf8'));
  const makeEditor = (ver) => ({
    sys_Environment: {
      getEditorCurrentVersion: () => ver,
      isHalfOfflineMode: () => true,
    },
    dmt_Project: {
      waitForReady: async () => true,
      getCurrentProjectInfo: async () => ({ uuid: 'proj-1', friendlyName: 'Board' }),
    },
    dmt_Schematic: {
      getAllSchematicsInfo: async () => [{
        uuid: 'sch-1', name: 'Schematic1', parentBoardName: 'Board1',
        page: [{ uuid: 'page-1', name: 'Page1' }],
      }],
    },
    dmt_Pcb: {
      getAllPcbsInfo: async () => [{ uuid: 'pcb-1', parentBoardName: 'Board1' }],
    },
  });

  const ok = await targetFn(makeEditor('4.1.124'),
    { name: 'board', board: 'Board1', expectedVersion: '4.1.124', expectedBuild: '4.1.124.compat01' });
  assert.equal(ok.projectId, 'proj-1');

  await assert.rejects(
    targetFn(makeEditor('4.1.12'),
      { name: 'board', board: 'Board1', expectedVersion: '4.1.123', expectedBuild: '4.1.123.e61f456f' }),
    /editor build or mode changed/
  );
  await assert.rejects(
    targetFn(makeEditor('4.1.123'), { name: 'board', board: 'Board1' }),
    /editor build or mode changed/
  );
});

test('render.js switches tabs with openDoc without running full schematic/pcb inventories', async () => {
  const renderFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__', 'FileReader',
    readFileSync(join(__dirname, '../templates/v1/common.js'), 'utf8') + '\n' +
    readFileSync(join(__dirname, '../templates/v1/render.js'), 'utf8'));
  const opened = [];
  class FakeFileReader {
    readAsDataURL(file) {
      this.result = 'data:application/octet-stream;base64,' + Buffer.from(file.bytes).toString('base64');
      queueMicrotask(() => this.onload());
    }
  }
  const editor = {
    dmt_Project: { getCurrentProjectInfo: async () => ({ uuid: 'p' }) },
    dmt_EditorControl: {
      openDocument: async (doc) => { opened.push(doc); return 'tab-' + doc; },
      waitForDocumentReady: async () => true,
    },
    sch_Document: { waitForAllDocsConsistent: async () => ({ ok: true }) },
    sch_PrimitiveComponent: { getAll: async () => { throw Error('render.js must not scan schematic parts'); } },
    pcb_PrimitiveComponent: { getAll: async () => { throw Error('render.js must not scan pcb parts'); } },
    sch_ManufactureData: {
      getSvgFile: async () => ({ name: 'schematic-svg.svg', size: 11, bytes: '<svg></svg>' }),
      getPngFile: async () => ({ name: 'schematic-png.png', size: 8, bytes: Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]) }),
    },
    pcb_ManufactureData: {
      getPdfFile: async () => ({ name: 'pcb-pdf.pdf', size: 8, bytes: '%PDF-1.4' }),
    },
  };
  const out = await renderFn(editor,
    { target: { projectId: 'p', schematicName: 'S', pageName: 'P', page: 'page-1', pcb: 'pcb-1' } },
    FakeFileReader);
  assert.deepEqual(opened, ['page-1', 'pcb-1']);
  assert.equal(out.schematicSvg.size, 11);
  assert.equal(out.schematicPng.size, 8);
  assert.equal(out.pcbPdf.size, 8);
});

test('render.js reports why the optional PCB PDF is missing instead of dropping the error', async () => {
  const renderFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__', 'FileReader',
    readFileSync(join(__dirname, '../templates/v1/common.js'), 'utf8') + '\n' +
    readFileSync(join(__dirname, '../templates/v1/render.js'), 'utf8'));
  class FakeFileReader {
    readAsDataURL(file) {
      this.result = 'data:application/octet-stream;base64,' + Buffer.from(file.bytes).toString('base64');
      queueMicrotask(() => this.onload());
    }
  }
  const editor = (getPdfFile) => ({
    dmt_Project: { getCurrentProjectInfo: async () => ({ uuid: 'p' }) },
    dmt_EditorControl: { openDocument: async (doc) => 'tab-' + doc, waitForDocumentReady: async () => true },
    sch_Document: { waitForAllDocsConsistent: async () => ({ ok: true }) },
    sch_ManufactureData: {
      getSvgFile: async () => ({ name: 's.svg', size: 11, bytes: '<svg></svg>' }),
      getPngFile: async () => undefined,
    },
    pcb_ManufactureData: { getPdfFile },
  });
  const cli = { target: { projectId: 'p', schematicName: 'S', pageName: 'P', page: 'page-1', pcb: 'pcb-1' } };
  const thrown = await renderFn(editor(async () => { throw Error('pdf engine busy'); }), cli, FakeFileReader);
  assert.equal(thrown.pcbPdf, null);
  assert.match(thrown.pcbPdfError, /pdf engine busy/);
  const empty = await renderFn(editor(async () => undefined), cli, FakeFileReader);
  assert.equal(empty.pcbPdf, null);
  assert.match(empty.pcbPdfError, /no file/);
  const ok = await renderFn(editor(async () => ({ name: 'p.pdf', size: 8, bytes: '%PDF-1.4' })), cli, FakeFileReader);
  assert.equal(ok.pcbPdfError, null);
});

test('check.js returns board-wide violations without a position and refuses an incomplete DRC', async () => {
  const checkFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__',
    readFileSync(join(__dirname, '../templates/v1/common.js'), 'utf8') + '\n' +
    readFileSync(join(__dirname, '../templates/v1/check.js'), 'utf8'));
  // Recorded from 4.1.128: a drawn schematic whose PCB has not been updated.
  const boardWide = { ruleName: 'Import Changes', errorType: 'Netlist Error', layerIds: [], position: { x: 0, y: 0 },
    obj1: '', obj1Type: 'Schematic Netlist', obj2Type: 'PCB Netlist', explanation: 'x', globalIndex: 'err0' };
  const pad = { ruleName: 'Common', errorType: 'No Connection', layerIds: [1], position: { x: 87.191, y: 0 },
    obj1: '7b0c41eb7b7f1687e7', obj1Type: 'SMD Pad', explanation: 'x', globalIndex: 'err1' };
  const run = (violations, patch = {}) => checkFn({
    dmt_Project: { getCurrentProjectInfo: async () => ({ uuid: 'p' }) },
    dmt_EditorControl: { openDocument: async (doc) => 'tab-' + doc, waitForDocumentReady: async () => true },
    sch_Document: { waitForAllDocsConsistent: async () => ({ ok: true }) },
    sch_Drc: { check: async () => [] },
    pcb_Layer: { getStackup: async () => ({ unit: 'mil', totalThickness: 62, layers: [{}] }) },
    pcb_Drc: { checkDetailed: async () => ({ state: 'failed', totalCount: violations.length, failedItems: 0,
      violations: structuredClone(violations), ...patch }) },
  }, { target: { projectId: 'p', page: 'page-1', pcb: 'pcb-1' } });

  const { drc } = await run([boardWide, pad]);
  assert.deepEqual(drc.violations, [{ ...boardWide, position: null }, pad]);
  await assert.rejects(run([{ ...pad, position: { x: 1 } }]), /insufficient DRC position/);
  await assert.rejects(run([{ ...boardWide, ruleName: '' }]), /without a rule/);
  await assert.rejects(run([pad], { totalCount: 2 }), /incomplete DRC/);
  await assert.rejects(run([], { state: 'incomplete' }), /incomplete DRC/);
  await assert.rejects(run([], { state: 'passed', failedItems: 1 }), /incomplete DRC/);
});

test('search.js reads its keywords from the code file and keeps the editor order', async () => {
  const searchFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__',
    readFileSync(join(__dirname, '../templates/v1/search.js'), 'utf8'));
  const calls = [];
  const editor = (search) => ({ lib_Device: { search: async (...args) => {
    calls.push(args);
    return search(...args);
  } } });
  const item = (lcsc) => ({ supplierId: lcsc, name: ' R ', manufacturerId: '', uuid: 'u-' + lcsc,
    otherProperty: { 'Manufacturer Part': 'RC0402', 'Supplier Footprint': '0402' },
    classification: ['Resistors', '', 7] });
  const found = await searchFn(editor(async (q) => [item(q + '-1'), item(q + '-2'), item(q + '-3')]),
    { queries: ['C1', '10k'], limit: 2 });
  assert.deepEqual(calls, [['C1', undefined, undefined, undefined, 2, 1],
    ['10k', undefined, undefined, undefined, 2, 1]]);
  assert.deepEqual(found.results.map(r => [r.query, r.parts.map(p => p.lcsc)]),
    [['C1', ['C1-1', 'C1-2']], ['10k', ['10k-1', '10k-2']]]);
  const part = found.results[0].parts[0];
  assert.equal(part.name, 'R');
  assert.equal(part.mpn, 'RC0402');
  assert.equal(part.package, '0402');
  assert.deepEqual(part.classification, ['Resistors']);
  const loading = Object.assign(Error('loading'), { code: 'DOCUMENT_NOT_READY' });
  assert.deepEqual(await searchFn(editor(async () => { throw loading; }), { queries: ['C1'], limit: 1 }),
    { pending: true });
  await assert.rejects(searchFn(editor(async () => ({})), { queries: ['C1'], limit: 1 }), /no list/);
});

test('parts.js takes only the exact number and reports what the library does not give', async () => {
  const partsFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__',
    readFileSync(join(__dirname, '../templates/v1/parts.js'), 'utf8'));
  const device = (lcsc, extra = {}) => ({name:' n ', manufacturerId:'', manufacturer:'',
    symbol:{uuid:lcsc, libraryUuid:'lib'},
    otherProperty:{'Supplier Part':lcsc, Manufacturer:'AMS', 'Manufacturer Part':' A-1 '}, ...extra});
  const found = [device('C1'), device('C10'), device('C2'), device('C3'), device('C3'), device('C4')];
  const units = {C1:['one'], C2:['one','two'], C4:[]};
  const eda = (lookup) => ({lib_Device:{getByLcscIds:lookup}, lib_Symbol:{
    get:async (uuid) => ({subPartNames:units[uuid]}),
    getGeometry:async () => ({pins:[{pinNumber:'1', pinName:'GND', x:3}]}),
  }});
  const lcsc = ['C1','C2','C3','C4','C5'];
  const calls = [];
  const {parts} = await partsFn(eda(async (...args) => {calls.push(args); return [found];}), {lcsc});
  assert.deepEqual(calls, [[lcsc, undefined, true]]);
  assert.deepEqual(parts[0], {lcsc:'C1', name:'n', manufacturer:'AMS', mpn:'A-1', package:null,
    datasheet:null, value:null, pins:[{pinNumber:'1', pinName:'GND'}]});
  assert.match(parts[1].pinsError, /2 units/);
  assert.equal(parts[2].error, 'matches 2 library devices');
  assert.match(parts[3].pinsError, /no usable symbol/);
  assert.deepEqual(parts[4], {lcsc:'C5', error:'is not in the part library'});
  assert.ok(parts.every((p, i) => i === 0 || p.pins === undefined));
  const loading = Object.assign(Error('loading'), {code:'DOCUMENT_NOT_READY'});
  assert.deepEqual(await partsFn(eda(async () => {throw loading;}), {lcsc}), {pending:true});
  await assert.rejects(partsFn(eda(async () => {throw Error('boom');}), {lcsc}), /boom/);
});

test('answer.js gives any answer as ASCII text that reads back the same', async () => {
  const answer = new AsyncFunction('__NEXTEDA_ANSWER__', readFileSync(join(__dirname, '../templates/v1/answer.js'), 'utf8'));
  for (const value of [{'阻值':'10kΩ ±1% 😀', q:'"\\\n\u2028', __proto__:null}, ['\u007f\u0080\uffff'], 0, '', false, null]) {
    const text = await answer(value);
    assert.match(text, /^[\x00-\x7f]*$/);
    assert.deepEqual(JSON.parse(text), value && typeof value === 'object' && !Array.isArray(value) ? {...value} : value);
  }
  assert.equal(await answer(undefined), 'null');
  // Quotes take two bytes in the result, which must stay below 8 MiB; a longer answer waits in the editor.
  assert.equal(await answer('a'.repeat(3999998)), `"${'a'.repeat(3999998)}"`);
  const left = [await answer('a'.repeat(3999999)), await answer('b'.repeat(4000000))];
  assert.deepEqual(left.map(({length}) => length), [4000001, 4000002]);
  assert.deepEqual(left.map(({key}) => globalThis.__NEXTEDA_LEFT__[key][1]), ['a', 'b']);
  delete globalThis.__NEXTEDA_LEFT__;
});

test('every template is ASCII, so that a large code file arrives unchanged', () => {
  const folder = join(__dirname, '../templates/v1');
  const files = readdirSync(folder).filter(name => name.endsWith('.js'));
  assert.ok(files.length > 10);
  for (const name of files) assert.match(readFileSync(join(folder, name), 'utf8'), /^[\x00-\x7f]*$/, name);
});
