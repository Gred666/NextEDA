// Run the actual v1 read template with a local, read-only editor fixture.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const read = new AsyncFunction('eda', '__CLI__', readFileSync(join(__dirname,
  '../templates/v1/common.js'), 'utf8') + '\nreturn await schematic();');

const name = 'resistor.1';
const pins = [{pinNumber:'1', pinName:'A'}, {pinNumber:'2', pinName:'B'}];
function fixture() {
  const data = {names:[name], symbol:'s', geometry:'s', source:name, canvas:name,
    geometryPins:pins, componentPins:pins.toReversed(), calls:[]};
  const editor = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async () => 'tab', waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_PrimitiveComponent:{getAll:async () => ['R1','R2'].map(ref => ({
      getState_Designator:() => ref, getState_PrimitiveId:() => ref,
      getState_SubPartName:() => data.canvas,
      getState_Symbol:() => ({uuid:'s', libraryUuid:'origin-not-project'}),
    }))},
    sch_SourcePrimitiveComponent:{get:async ({primitiveId:id}) => ({ok:true, value:{
      primitiveId:id, designator:id, subPartName:data.source, x:0, y:0, properties:{},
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
  const run = async () => (await read(editor, {args:{target:{projectId:'p',page:'sheet'}}})).singleUnits;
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

test('a project library exception is not an empty result or an invitation to query another library', async () => {
  const {editor,run} = fixture();
  editor.lib_Symbol.get = async () => {throw Error('project worker unavailable');};
  await assert.rejects(run(), /project worker unavailable/);
});
