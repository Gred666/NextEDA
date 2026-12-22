// Run the PCB layout templates against a fake editor: what they send, read, and stop at.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const source = name => readFileSync(join(__dirname, '../templates/v1', name), 'utf8');
const run = (code, eda, args) => new AsyncFunction('eda', '__NEXTEDA_ARGS__', source('common.js') + code)(eda, args);

const target = {projectId:'p', schematicName:'S', pageName:'P1', page:'page', pcb:'pcb', schematic:'sch'};
const states = values => Object.fromEntries(Object.entries(values).map(([k, v]) => [`getState_${k}`, () => v]));

function editor(calls = [], answers = {}) {
  const log = (name, answer) => async (...args) => {
    calls.push([name, ...args]);
    return name in answers ? answers[name] : answer?.(...args) ?? true;
  };
  const rule = unit => ({isSetDefault:true, editName:'base', unit});
  const config = {
    Physics:{Track:{base:{...rule('mm'), form:{data:{1:{minValue:0.1, defaultValue:0.25, maxValue:0.4}}}}}},
    Spacing:{'Safe Spacing':{base:{...rule('mm'), tables:{1:{content:[[0.1], [0.1, 0.3]]}}}}},
  };
  const netRules = [
    {type:'net', name:'GND', Track:'default', 'Safe Spacing':'default'},
    {type:'netClass', name:'OLD', Track:'default', 'Safe Spacing':'default', sub:[{name:'B', Track:'default', 'Safe Spacing':'x'}]},
    {type:'netClass', name:'PWR', Track:'default', 'Safe Spacing':'default', sub:[
      {name:'V', Track:'default', 'Safe Spacing':'default'}, {name:'A', Track:'default', 'Safe Spacing':'default'}]}];
  const made = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async doc => { calls.push(['open', doc]); return 'tab'; }, waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_SourceDocument:{waitForPersistReady:log('persist', () => ({ok:true, value:{pendingDocs:[]}}))},
    pcb_Document:{importChanges:log('import'), save:log('save')},
    pcb_Layer:{setTheNumberOfCopperLayers:log('layers')},
    pcb_MathPolygon:{createPolygon:path => answers.polygon === null ? undefined : {path}},
    pcb_Drc:{
      getCurrentRuleConfiguration:async () => ({name:'n', config}),
      overwriteCurrentRuleConfiguration:log('rules'),
      getAllNetClasses:async () => [{name:'OLD'}, {name:'PWR'}],
      deleteNetClass:log('deleteClass'), createNetClass:log('createClass'),
      getNetRules:async () => netRules, overwriteNetRules:log('netRules'),
    },
    pcb_PrimitiveComponent:{getAll:async () => [states({Designator:'R1'}), states({Designator:'U1'})],
      modify:log('modify')},
  };
  for (const name of ['Line', 'Arc', 'Polyline', 'Via', 'Pour', 'Fill', 'Region']) {
    made[`pcb_Primitive${name}`] = {create:log(`create${name}`), delete:log(`delete${name}`)};
  }
  made.pcb_PrimitivePour.getAll = async () => answers.pours ?? [{}];
  made.pcb_PrimitivePour.rebuildAllCopperRegions = log('repour');
  return made;
}

const empty = () => ({importSchematic:false, layerCount:null, outline:null, remove:{}, netClasses:[], parts:[],
  keepouts:[], tracks:[], vias:[], pours:[]});
const edit = (eda, changes) => run(source('layout_edit.js'), eda, {target, edit:{...empty(), ...changes}});

test('layout_edit sends the plan in order, repours, and saves', async () => {
  const calls = [];
  const area = [0, 0, 'L', 9, 0, 9, 9, 0, 0];
  await edit(editor(calls), {
    importSchematic:true, layerCount:4, outline:['R', 0, 9, 9, 9, 0, 0],
    remove:{line:['l'], arc:['a'], polyline:['o'], via:['v'], pour:['p'], fill:['f'], region:['r']},
    parts:[{designator:'R1', x:1, y:2, rotation:90, layer:2}],
    keepouts:[{layer:12, rules:[5, 7], name:'ANT', path:area}],
    tracks:[{net:'GND', layer:1, width:8, from:[0, 1], to:[2, 3]}],
    vias:[{net:'GND', x:4, y:5, hole:12, diameter:24}],
    pours:[{net:'GND', layer:2, name:'G', path:area}],
  });
  assert.deepEqual(calls.map(c => c[0]), ['open', 'import', 'layers', 'deleteLine', 'deleteArc', 'deletePolyline',
    'deleteVia', 'deletePour', 'deleteFill', 'deleteRegion', 'createPolyline', 'modify', 'createRegion', 'createLine',
    'createVia', 'createPour', 'repour', 'save', 'persist']);
  const sent = name => calls.find(c => c[0] === name).slice(1);
  assert.deepEqual(sent('open'), ['pcb']);
  assert.deepEqual(sent('import'), ['sch', true]);
  assert.deepEqual(sent('layers'), [4]);
  assert.deepEqual(sent('deleteVia'), [['v']]);
  assert.deepEqual(sent('createPolyline'), ['', 11, {path:['R', 0, 9, 9, 9, 0, 0]}, 10]);
  assert.equal(sent('modify')[0].getState_Designator(), 'R1');
  assert.deepEqual(sent('modify')[1], {x:1, y:2, rotation:90, layer:2});
  assert.deepEqual(sent('createRegion'), [12, {path:area}, [5, 7], 'ANT', 10]);
  assert.deepEqual(sent('createLine'), ['GND', 1, 0, 1, 2, 3, 8]);
  assert.deepEqual(sent('createVia'), ['GND', 4, 5, 12, 24]);
  assert.deepEqual(sent('createPour'), ['GND', 2, {path:area}, 'solid', false, 'G']);
  assert.deepEqual(sent('save'), ['pcb']);
});

test('layout_edit gives a net class rules of its own and leaves the defaults alone', async () => {
  const calls = [];
  await edit(editor(calls), {netClasses:[
    {name:'PWR', nets:['A', 'V'], track:{min:0.3, preferred:0.5}, clearance:0.2},
    {name:'NEW', nets:['GND'], track:null, clearance:null}]}).then(assert.fail, error =>
    assert.match(error.message, /net class NEW was not created/));
  const sent = name => calls.filter(c => c[0] === name).map(c => c.slice(1));
  const [[{Physics, Spacing}]] = sent('rules');
  assert.deepEqual(Physics.Track.PWR.form.data[1], {minValue:0.3, defaultValue:0.5, maxValue:0.5});
  assert.deepEqual([Physics.Track.PWR.editName, Physics.Track.PWR.isSetDefault], ['PWR', false]);
  assert.deepEqual(Physics.Track.base.form.data[1], {minValue:0.1, defaultValue:0.25, maxValue:0.4});
  assert.deepEqual(Spacing['Safe Spacing'].PWR.tables[1].content, [[0.2], [0.2, 0.3]]);
  assert.deepEqual(Spacing['Safe Spacing'].base.tables[1].content, [[0.1], [0.1, 0.3]]);
  assert.ok(!('NEW' in Physics.Track) && !('NEW' in Spacing['Safe Spacing']));
  // Only an existing class is deleted first; a color must be given.
  assert.deepEqual(sent('deleteClass'), [['PWR']]);
  assert.deepEqual(sent('createClass').map(c => c.slice(0, 2)), [['PWR', ['A', 'V']], ['NEW', ['GND']]]);
  assert.equal(typeof sent('createClass')[0][2].alpha, 'number');

  calls.length = 0;
  await edit(editor(calls), {netClasses:[{name:'PWR', nets:['A', 'V'], track:null, clearance:0.2}]});
  const [[rows]] = sent('netRules');
  const pwr = rows.find(r => r.name === 'PWR');
  for (const row of [pwr, ...pwr.sub]) assert.deepEqual([row.Track, row['Safe Spacing']], ['default', 'PWR']);
  assert.equal(rows.find(r => r.name === 'OLD').sub[0]['Safe Spacing'], 'x');
});

test('layout_edit stops, before saving, at anything the editor does not confirm', async () => {
  const line = {net:'GND', layer:1, width:8, from:[0, 1], to:[2, 3]};
  const area = {net:'GND', layer:1, name:'', rules:[5], path:[0, 0, 'L', 1, 1]};
  const cases = [
    [{import:false}, {importSchematic:true}], [{layers:false}, {layerCount:4}],
    [{deleteVia:false}, {remove:{via:['v']}}], [{createPolyline:null}, {outline:['R', 0, 9, 9, 9, 0, 0]}],
    [{polygon:null}, {outline:['R', 0, 9, 9, 9, 0, 0]}], [{}, {parts:[{designator:'X9', x:0, y:0}]}],
    [{modify:null}, {parts:[{designator:'R1', x:0, y:0}]}], [{createRegion:null}, {keepouts:[area]}],
    [{createLine:null}, {tracks:[line]}], [{createVia:null}, {vias:[{net:'GND'}]}],
    [{createPour:null}, {pours:[area]}], [{rules:false}, {netClasses:[{name:'PWR', nets:['A']}]}],
    [{deleteClass:false}, {netClasses:[{name:'PWR', nets:['A']}]}],
    [{createClass:false}, {netClasses:[{name:'PWR', nets:['A']}]}],
    [{netRules:false}, {netClasses:[{name:'PWR', nets:['A']}]}],
  ];
  for (const [answers, changes] of cases) {
    const calls = [];
    await assert.rejects(edit(editor(calls, answers), changes), Error, JSON.stringify([answers, changes]));
    assert.ok(!calls.some(c => c[0] === 'save'), JSON.stringify(answers));
  }
  await assert.rejects(edit(editor([], {save:false}), {tracks:[line]}), /PCB save failed/);
  const calls = [];
  await edit(editor(calls, {pours:[]}), {tracks:[line]});
  assert.ok(!calls.some(c => c[0] === 'repour'));
});

test('ratlines are read page by page with the pins they start and end at', async () => {
  const asked = [];
  const line = (net, startId, endId) => ({primitiveId:'x', net, startId, endId, start:{x:0.1 + 0.2, y:0}, end:{x:1, y:1}, length:1, locked:false});
  const pages = [{items:[line('A', 'p1', 'p2')], hasMore:true, nextCursor:'c1'}, {items:[line('B', 'p2', 't')], hasMore:false}];
  const eda = {
    ...editor(),
    pcb_Document:{getRatlines:async options => { asked.push(options); return pages[asked.length - 1]; }},
    pcb_PrimitiveComponent:{
      getAll:async () => [states({PrimitiveId:'r', Designator:'R1'}), states({PrimitiveId:'h', Designator:'H1'})],
      getAllPinsByPrimitiveId:async id => id === 'r'
        ? [states({PrimitiveId:'p1', PadNumber:'1'}), states({PrimitiveId:'p2', PadNumber:'2'})] : undefined},
  };
  const read = args => run(source('ratlines.js'), eda, {target, ...args});
  assert.deepEqual(await read({}), [
    {net:'A', start:{x:0.3, y:0}, end:{x:1, y:1}, length:1, from:'R1.1', to:'R1.2'},
    {net:'B', start:{x:0.3, y:0}, end:{x:1, y:1}, length:1, from:'R1.2', to:null}]);
  assert.deepEqual(asked, [{limit:200}, {limit:200, cursor:'c1'}]);

  asked.length = 0;
  pages[0] = {items:[], hasMore:false};
  assert.deepEqual(await read({net:'A'}), []);
  assert.deepEqual(asked, [{limit:200, net:'A'}]);
  for (const [bad, says] of [
    [{items:[], hasMore:true}, /does not advance/], [{items:null, hasMore:false}, /unreadable/], [undefined, /unreadable/],
    [{items:[{net:'A', startId:'a', endId:'b', length:1}], hasMore:false}, /incomplete ratline/]]) {
    asked.length = 0;
    pages[0] = bad;
    await assert.rejects(read({}), says);
  }
});

test('layout reads net classes, DRC and which parts belong on the PCB', async () => {
  const violation = {ruleName:'r', errorType:'Safe Spacing', layerIds:[1], position:{x:1, y:2}, obj1:'a', obj1Type:'Pad',
    obj2:'', obj2Type:'', minDistance:0, clearance:0.6};
  const found = {state:'failed', totalCount:2, violations:[violation,
    {ruleName:'Import Changes', errorType:'Netlist Error', layerIds:[], position:{x:0, y:0}}]};
  const eda = {...editor(),
    sch_PrimitiveComponent:{getAll:async () => [states({Designator:'R1', AddIntoPcb:true}), states({Designator:'X1', AddIntoPcb:false})]}};
  eda.pcb_Drc.checkDetailed = async () => found;
  const read = () => run('const shapes = {design:1, geometry:2}, ratlines = [3];' + source('layout.js'), eda, {target});
  const {layout, ...shapes} = await read();
  assert.deepEqual(shapes, {design:1, geometry:2});
  assert.deepEqual(layout.classes, {
    __proto__:null,
    OLD:{nets:['B'], track:'default', spacing:'default', uniform:false},
    PWR:{nets:['A', 'V'], track:'default', spacing:'default', uniform:true}});
  assert.deepEqual(layout.pageParts, {__proto__:null, R1:true, X1:false});
  assert.deepEqual(layout.ratlines, [3]);
  assert.deepEqual(layout.drc, [
    {rule:'r', error:'Safe Spacing', layers:[1], position:{x:1, y:2}, ids:['a', null], types:['Pad', null], distance:0, required:0.6},
    {rule:'Import Changes', error:'Netlist Error', layers:[], position:null, ids:[null, null], types:[null, null], distance:null, required:null}]);
  assert.ok(layout.trackRules.base && layout.spacingRules.base);
  for (const bad of [{totalCount:3}, {state:'running'}, {failedItems:1}, {violations:null}]) {
    eda.pcb_Drc.checkDetailed = async () => ({...found, ...bad});
    await assert.rejects(read(), /incomplete DRC/);
  }
});
