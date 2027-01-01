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

test('a part whose symbol has no outline still has its pins', async () => {
  // C2286 as 4.1.148 answers: the part lists its pins, their geometry is an empty list, the symbol has it all.
  const {data, editor} = fixture();
  const box = (minX, minY, maxX, maxY) => ({minX, minY, maxX, maxY});
  editor.sch_SourcePin.getGeometry = async () => ({ok:true, value:[]});
  editor.lib_Symbol.getGeometry = async (...args) => { data.calls.push(args); return {uuid:'s', bodyBBox:box(-15, -8, 5, 17), pins:[
    {pinId:'e1', pinNumber:'1', pinName:'A', x:20, y:0, side:'right', length:15, direction:'Undefined'},
    {pinId:'e2', pinNumber:'2', pinName:'B', x:-20, y:0, side:'left', length:15, direction:'Undefined'}]}; };
  for (const [rotation, mirror, first, side, body] of [
    [0, false, [120, 200], 'right', box(85, 192, 105, 217)], [90, false, [100, 220], 'top', box(83, 185, 108, 205)],
    [270, false, [100, 180], 'bottom', box(92, 195, 117, 215)], [180, true, [120, 200], 'right', box(85, 183, 105, 208)],
    // Turned first and mirrored then; the other way round it would be upside down.
    [90, true, [100, 220], 'top', box(92, 185, 117, 205)],
  ]) {
    editor.sch_SourcePrimitiveComponent.get = async ({primitiveId:id}) => ({ok:true, value:{primitiveId:id, designator:id,
      subPartName:name, x:100, y:200, rotation, mirror, properties:{}, pins:[
        {pinId:id+'-e1', pinNumber:'1', pinName:'A', x:first[0], y:first[1]},
        {pinId:id+'-e2', pinNumber:'2', pinName:'B', x:200 - first[0], y:400 - first[1]}]}});
    const {parts, singleUnits} = await read(editor, {target:{projectId:'p',page:'sheet'}});
    assert.deepEqual(parts.R1.pins[0], {pinId:'R1-e1', pinNumber:'1', pinName:'A', x:first[0], y:first[1],
      side, length:15, direction:'Undefined', bodyBBox:body}, rotation+' '+mirror);
    assert.equal(singleUnits.R1.unit, 1);
  }
  editor.lib_Symbol.getGeometry = async () => ({uuid:'s', pins});
  await assert.rejects(read(editor, {target:{projectId:'p',page:'sheet'}}), /no outline for the symbol of R1/);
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

test('target.js waits until the session knows who is signed in, and takes only the version it was told', async t => {
  const targetFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__', readFileSync(join(__dirname,
    '../templates/v1/target.js'), 'utf8'));
  // A new session does not know at first who is signed in, and opens no project before it does.
  const makeEditor = (ver, unknownFor = 0, asked = 0) => ({
    sys_Environment: {
      getEditorCurrentVersion: () => ver,
      isHalfOfflineMode: () => true,
      getUserInfo: () => ++asked > unknownFor ? {uuid: 'user-1'} : {},
    },
    dmt_Project: {
      waitForReady: async () => { if (asked <= unknownFor) throw Error('not signed in'); return true; },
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
  const late = await targetFn(makeEditor('4.1.124', 2),
    { name: 'board', board: 'Board1', expectedVersion: '4.1.124', expectedBuild: '4.1.124.compat01' });
  assert.deepEqual(late, ok);
  // With nobody signed in, the editor says so after 5 s.
  const waits = [];
  const clock = t.mock.method(globalThis, 'setTimeout', (go, ms) => { waits.push(ms); setImmediate(go); });
  await assert.rejects(targetFn(makeEditor('4.1.124', Infinity),
    { name: 'board', board: 'Board1', expectedVersion: '4.1.124', expectedBuild: '4.1.124.compat01' }), /not signed in/);
  clock.mock.restore();
  assert.equal(waits.reduce((sum, ms) => sum + ms, 0), 5000);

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

test('search.js looks numbers up and reads a text page by page until the part number shows', async () => {
  const searchFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__',
    ['library.js', 'search.js'].map(f => readFileSync(join(__dirname, '../templates/v1', f), 'utf8')).join(''));
  const item = (lcsc, mpn) => ({supplierId:lcsc, manufacturerId:'', description:' d ',
    otherProperty:{'Manufacturer Part':mpn, Manufacturer:'M', 'Supplier Footprint':'0402', 'JLCPCB Part Class':'Basic Part'}});
  const calls = [];
  const editor = pages => ({lib_Device:{
    search:async (...args) => {calls.push(args); return pages[args[0]][args[5] - 1];},
    getByLcscIds:async () => [[{supplierId:undefined, otherProperty:{'Supplier Part':'C6186', 'Manufacturer Part':'AMS'}}]],
  }});
  const page = (n, mpn = 'x') => Array.from({length:n}, (_, i) => item('C' + i, mpn));
  const pages = {
    SS34:[page(100), [...page(99), item('C8678', 'ss34')], page(100)],
    BQ1:[page(100), page(100), page(100), page(100)],
    '10k 0402':[page(100), page(100)],
    AO1:[page(100), page(3)],
  };
  const found = await searchFn(editor(pages), {numbers:['C6186', 'C7'], texts:Object.keys(pages)});
  assert.deepEqual(found.byText.map(r => [r.query, r.parts.length, r.complete]),
    [['SS34', 200, false], ['BQ1', 300, false], ['10k 0402', 100, false], ['AO1', 103, true]]);
  assert.deepEqual(calls.filter(c => c[0] === 'SS34'),
    [['SS34', undefined, undefined, undefined, 100, 1], ['SS34', undefined, undefined, undefined, 100, 2]]);
  assert.deepEqual(found.byText[0].parts[199],
    {lcsc:'C8678', mpn:'ss34', manufacturer:'M', package:'0402', jlcpcbClass:'Basic Part', description:'d'});
  assert.deepEqual(found.byNumber, [
    {query:'C6186', part:{lcsc:'C6186', mpn:'AMS', manufacturer:null, package:null, jlcpcbClass:null, description:null}},
    {query:'C7', error:'is not in the part library'}]);
  const loading = Object.assign(Error('loading'), {code:'DOCUMENT_NOT_READY'});
  const failing = error => ({lib_Device:{search:async () => {throw error;}, getByLcscIds:async () => {throw error;}}});
  assert.deepEqual(await searchFn(failing(loading), {numbers:[], texts:['x']}), {pending:true});
  assert.deepEqual(await searchFn(failing(loading), {numbers:['C1'], texts:[]}), {pending:true});
  await assert.rejects(searchFn(failing(Error('boom')), {numbers:[], texts:['x']}), /boom/);
  await assert.rejects(searchFn(editor({x:[{}]}), {numbers:[], texts:['x']}), /no list/);
});

test('parts.js takes only the exact number and reports what the library does not give', async () => {
  const partsFn = new AsyncFunction('eda', '__NEXTEDA_ARGS__',
    ['library.js', 'parts.js'].map(f => readFileSync(join(__dirname, '../templates/v1', f), 'utf8')).join(''));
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
  assert.deepEqual(calls[0][0].slice(0, 5), lcsc);
  assert.deepEqual([calls.length, ...calls[0].slice(1)], [1, undefined, true]);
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

test('a number is found however many entries the others have', async () => {
  const library = new Function('eda', readFileSync(join(__dirname, '../templates/v1/library.js'), 'utf8') + 'return {partEntries, entryOf};');
  const entry = (lcsc, mpn, name = lcsc) => ({name, manufacturerId:'', otherProperty:{'Supplier Part':lcsc, 'Manufacturer Part':mpn}});
  // As the editor answers (4.1.128): internally splits `ids` into chunks of 100, and each chunk
  // returns at most as many entries as distinct IDs in that chunk.
  const answering = entries => {
    const asked = [];
    const eda = {lib_Device:{getByLcscIds:async ids => {
      asked.push(ids);
      const out = [];
      for (let i = 0; i < ids.length; i += 100) {
        const chunk = [...new Set(ids.slice(i, i + 100))];
        out.push(entries.filter(e => chunk.includes(e.otherProperty['Supplier Part'])).slice(0, chunk.length));
      }
      return out;
    }}};
    return {asked, ...library(eda)};
  };
  const known = entry('C25744', '0402WGF1002TCE');
  const old = [entry('C15127', '', 'AO3401A_P'), entry('C15127', 'AO3401A'), entry('C20917', 'AO3400A'), known];
  {
    const {partEntries, entryOf, asked} = answering(old);
    const entries = await partEntries(['C15127', 'C20917', 'C7']);
    assert.equal(entryOf(entries, 'C15127').device.otherProperty['Manufacturer Part'], 'AO3401A');
    assert.equal(entryOf(entries, 'C20917').device.otherProperty['Manufacturer Part'], 'AO3400A');
    assert.deepEqual(entryOf(entries, 'C7'), {error:'is not in the part library'});
    assert.equal(asked.length, 1);
    assert.equal(new Set(asked[0]).size, asked[0].length);
  }
  // A full answer may lack something, so it is asked again with more room, and in the end not taken for the whole.
  const many = count => [...Array.from({length:count}, () => entry('C1', 'A')), entry('C2', 'B')];
  {
    const {partEntries, entryOf, asked} = answering(many(30));
    const entries = await partEntries(['C1', 'C2']);
    assert.equal(entryOf(entries, 'C2').device.name, 'C2');
    assert.deepEqual(entryOf(entries, 'C1'), {error:'matches 30 library devices'});
    assert.equal(asked.length, 3);
  }
  await assert.rejects(answering(many(500)).partEntries(['C1', 'C2']), /too many entries/);
  // Two entries of a number without a part number: nothing says which one is meant.
  assert.deepEqual(library({}).entryOf([entry('C3', ''), entry('C3', ' ')], 'C3'), {error:'matches 2 library devices'});
  assert.equal(library({}).entryOf([entry('C3', '')], 'C3').device.name, 'C3');
  // No answer at all is a failed request, not a library without these parts.
  assert.deepEqual(library({}).entryOf(await answering([known]).partEntries(['C7']), 'C7'), {error:'is not in the part library'});
  await assert.rejects(answering([]).partEntries(['C7']), /answered nothing, not even for C25744/);
  // 100 distinct parts (including C25744 itself and a 2-entry part C15127): each call stays <= 100 IDs
  // so no internal 100-ID chunk can silently drop a part, and C25744 is not duplicated across batches.
  {
    const hundredIds = ['C25744', 'C15127', ...Array.from({length:98}, (_, i) => 'C' + (1000 + i))];
    const catalog = [known, entry('C15127', '', 'AO3401A_P'), entry('C15127', 'AO3401A'),
      ...hundredIds.slice(2).map(id => entry(id, 'MPN_' + id))];
    const {partEntries, entryOf, asked} = answering(catalog);
    const entries = await partEntries(hundredIds);
    for (const id of hundredIds) {
      assert.equal(entryOf(entries, id).error, undefined, id + ' must resolve uniquely');
    }
    assert.equal(entries.filter(e => e.otherProperty['Supplier Part'] === 'C25744').length, 1);
    assert.ok(asked.length >= 3, '100 parts must be batched');
    assert.ok(asked.every(ids => ids.length <= 100 && new Set(ids).size === ids.length),
      'every getByLcscIds call must stay within 100 unique IDs');
  }
  // A 40-part batch where every part has 3 entries (120 > 100): adaptively splits until none is cut off.
  {
    const fortyIds = Array.from({length:40}, (_, i) => 'C' + (2000 + i));
    const catalog = [known, ...fortyIds.flatMap(id => [entry(id, ''), entry(id, ''), entry(id, 'MPN_' + id)])];
    const {partEntries, entryOf, asked} = answering(catalog);
    const entries = await partEntries(fortyIds);
    assert.ok(asked.every(ids => ids.length <= 100));
    for (const id of fortyIds) {
      assert.equal(entryOf(entries, id).device.otherProperty['Manufacturer Part'], 'MPN_' + id);
    }
  }
  // Even an input colliding with a placeholder ID keeps every call free of duplicate IDs.
  {
    const {partEntries, asked} = answering([known]);
    await partEntries(['C0000000000']);
    assert.equal(new Set(asked[0]).size, asked[0].length);
  }
});
