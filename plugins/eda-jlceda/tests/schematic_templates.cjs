// Run the drawing templates against a fake editor: what they send, and what makes them stop.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const source = name => readFileSync(join(__dirname, '../templates/v1', name), 'utf8');
const run = (code, eda, args) => new AsyncFunction('eda', '__NEXTEDA_ARGS__', code)(eda, args);

const target = {projectId:'p', schematicName:'S', pageName:'P1', page:'page', pcb:'pcb'};
const ok = value => ({ok:true, value});

function editor(calls = [], placed = [{pinNumber:'2', x:20, y:0}, {pinNumber:'1', x:-20, y:0}]) {
  const parts = new Map([['old', {primitiveId:'old', designator:'C1',
    pins:[{pinId:'old-1', pinNumber:'1'}, {pinId:'old-2', pinNumber:'2'}],
    properties:{Value:'1uF', Note:'keep', Designator:'C1', 'Unique ID':'u', Footprint:'f', 'Supplier Part':'C1'}}]]);
  const log = (name, answer) => async options => { calls.push([name, options]); return answer(options); };
  return {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async () => 'tab', waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true}), save:log('save', () => true)},
    sch_SourceDocument:{waitForPersistReady:log('persist', () => ok({pendingDocs:[]}))},
    sch_SourcePrimitiveComponent:{
      add:log('add', o => { parts.set('new', {primitiveId:'new', designator:o.designator, pins:placed}); return ok(parts.get('new')); }),
      addNetFlag:log('addNetFlag', () => ok({primitiveId:'flag'})),
      remove:log('removeComponent', () => ok({})),
      removeNetFlag:log('removeNetFlag', () => ok({})),
      get:async o => ok([...parts.values()].find(p => p.designator === o.designator || p.primitiveId === o.primitiveId)),
      update:log('update', () => ok({})),
    },
    sch_SourcePin:{
      setNoConnect:log('setNoConnect', () => ok({})),
    },
    sch_SourcePrimitiveWire:{
      add:log('wire', o => ok({primitiveId:'w', net:o.net ?? ''})),
      remove:log('removeWire', () => ok({})),
    },
  };
}

const drawing = () => ({
  target, reserved:['Footprint', 'Unique ID'], units:{}, remove:{parts:[], wires:[], symbols:{}},
  parts:[{designator:'R1', libraryUuid:'l', name:'n', x:0, y:0, rotation:0, mirror:false, pins:[['1', -20, 0], ['2', 20, 0]]}],
  wires:[{line:[[20, 0, 60, 0]], net:'A'}, {line:[[-20, 0, -40, 0]], net:null}],
  symbols:[{type:'Ground', net:'GND', x:-40, y:0, rotation:270}],
  noConnect:[['C1', '2']],
  properties:{C1:{Note:'new', Tolerance:'10%'}},
});
const draw = (eda, args) => run(source('common.js') + source('draw.js'), eda, args);

test('draw sends the plan to the target page and saves it', async () => {
  const calls = [];
  assert.deepEqual(await draw(editor(calls), drawing()), {written:true});
  const page = {projectId:'p', schematicName:'S', pageName:'P1'};
  assert.deepEqual(calls.filter(([name]) => name !== 'persist'), [
    ['add', {...page, designator:'R1', libraryUuid:'l', name:'n', x:0, y:0, rotation:0, mirror:false}],
    ['wire', {...page, line:[[20, 0, 60, 0]], net:'A'}],
    ['wire', {...page, line:[[-20, 0, -40, 0]]}],
    ['addNetFlag', {...page, type:'Ground', net:'GND', x:-40, y:0, rotation:270}],
    ['setNoConnect', {...page, primitiveId:'old', pinId:'old-2', noConnect:true}],
    // `update` replaces the whole table, so the others must be sent along.
    ['update', {...page, primitiveId:'old',
      properties:{Value:'1uF', Note:'new', Designator:'C1', 'Supplier Part':'C1', Tolerance:'10%'}}],
    ['save', undefined],
  ]);
});

test('draw deletes wires, netflags, other symbols and parts before adding anything', async () => {
  const calls = [];
  const plan = {
    ...drawing(),
    noConnect:[], properties:{}, wires:[], symbols:[],
    remove:{wires:['w1'], symbols:{f1:'netflag', p1:'netport'}, parts:['old1']},
  };
  assert.deepEqual(await draw(editor(calls), plan), {written:true});
  const page = {projectId:'p', schematicName:'S', pageName:'P1'};
  assert.deepEqual(calls, [
    ['removeWire', {...page, primitiveId:'w1'}],
    ['removeNetFlag', {...page, primitiveId:'f1'}],
    ['removeComponent', {...page, primitiveId:'p1'}],
    ['removeComponent', {...page, primitiveId:'old1'}],
    ['persist', {projectId:'p', timeoutMs:6000}],
    ['add', {...page, designator:'R1', libraryUuid:'l', name:'n', x:0, y:0, rotation:0, mirror:false}],
    ['persist', {projectId:'p', timeoutMs:6000}],
    ['save', undefined],
    ['persist', {projectId:'p', timeoutMs:6000}],
  ]);
});

test('draw stops immediately if any remove call fails', async () => {
  const plan = {
    ...drawing(),
    remove:{wires:['w1'], symbols:{f1:'netflag', p1:'netport'}, parts:['old1']},
  };
  const failures = [
    e => { e.sch_SourcePrimitiveWire.remove = async () => ({ok:false, error:{code:'W_FAIL'}}); },
    e => { e.sch_SourcePrimitiveComponent.removeNetFlag = async () => ({ok:false, error:{code:'F_FAIL'}}); },
    e => { e.sch_SourcePrimitiveComponent.remove = async () => ({ok:false, error:{code:'C_FAIL'}}); },
  ];
  for (const breakIt of failures) {
    const calls = [], eda = editor(calls);
    breakIt(eda);
    await assert.rejects(draw(eda, plan), /FAIL/);
    assert.equal(calls.some(([name]) => name === 'add' || name === 'save'), false);
  }
});

test('draw reaches every unit of a part by its ID', async () => {
  const calls = [], eda = editor(calls);
  const half = (id, pin) => ({primitiveId:id, pins:[{pinId:`${id}-${pin}`, pinNumber:pin}], properties:{Of:id, Footprint:'f', Designator:'U4'}});
  const halves = {a:half('a', '1'), b:half('b', '7')};
  eda.sch_SourcePrimitiveComponent.get = async o =>
    o.designator ? {ok:false, error:{code:'DUPLICATE_DESIGNATOR'}} : ok(halves[o.primitiveId]);
  const plan = {...drawing(), parts:[], wires:[], symbols:[], units:{U4:['a', 'b']}, noConnect:[['U4', '7']], properties:{U4:{Note:'n'}}};
  await draw(eda, plan);
  const page = {projectId:'p', schematicName:'S', pageName:'P1'};
  assert.deepEqual(calls.filter(([name]) => name !== 'persist'), [
    ['setNoConnect', {...page, primitiveId:'b', pinId:'b-7', noConnect:true}],
    ['update', {...page, primitiveId:'a', properties:{Of:'a', Note:'n'}}],
    ['update', {...page, primitiveId:'b', properties:{Of:'b', Note:'n'}}],
    ['save', undefined],
  ]);
  await assert.rejects(draw(eda, {...plan, noConnect:[['U4', '9']]}), /no single pin U4\.9/);
});

test('draw stops at the first answer that is not the plan', async () => {
  const cases = [
    [e => { Object.assign(e, editor([], [{pinNumber:'1', x:-20, y:0}, {pinNumber:'2', x:25, y:0}])); }, /pins of R1 are not where planned/],
    [e => { Object.assign(e, editor([], [{pinNumber:'1', x:-20, y:0}])); }, /pins of R1/],
    [e => { e.sch_SourcePrimitiveComponent.add = async () => ok({primitiveId:'new', designator:'R1?'}); }, /placed R1\? instead of R1/],
    [e => { e.sch_SourcePrimitiveWire.add = async o => ok({primitiveId:'w', net:(o.net ?? '') + '1'}); }, /wire of A was named A1/],
    [e => { e.sch_SourcePrimitiveComponent.addNetFlag = async () => ({ok:false, error:{code:'X'}}); }, /"code":"X"/],
    [e => { e.sch_Document.save = async () => false; }, /save failed/],
    [e => { e.sch_SourceDocument.waitForPersistReady = async () => ok({pendingDocs:['P1']}); }, /persistence unconfirmed/],
  ];
  for (const [change, message] of cases) {
    const eda = editor();
    change(eda);
    await assert.rejects(draw(eda, drawing()), message);
  }
});

test('resolve answers every number and never guesses a part', async () => {
  const device = (part, symbol) => ({name:part + '_n', libraryUuid:'lib', otherProperty:{'Supplier Part':part}, symbol:{uuid:symbol, libraryUuid:'lib'}});
  const eda = {
    ...editor(),
    lib_Device:{getByLcscIds:async () => [[device('C1', 'one')], [device('C2', 'one'), device('C2', 'one')],
      [device('C3', 'two')], [device('C4', 'none')], [device('C55', 'one')]]},
    lib_Symbol:{
      get:async id => id === 'none' ? undefined : {subPartNames:id === 'two' ? ['a.1', 'a.2'] : ['a.1']},
      getGeometry:async () => ({bodyBBox:'body', pins:['pin']}),
    },
    sch_PrimitiveComponent:{getAll:async type => type === 'sheet' ? [{getState_PrimitiveId:() => 'frame'}] : []},
    sch_Primitive:{getPrimitivesBBox:async ids => ids},
  };
  const found = await run(source('common.js') + source('library.js') + source('resolve.js'), eda, {target, lcsc:['C1', 'C2', 'C3', 'C4', 'C5']});
  assert.deepEqual(found.library.C1, {name:'C1_n', libraryUuid:'lib', body:'body', pins:['pin']});
  assert.match(found.library.C2.error, /matches 2 library devices/);
  assert.match(found.library.C3.error, /2 units/);
  assert.match(found.library.C4.error, /no usable symbol/);
  assert.match(found.library.C5.error, /not in the part library/);
  assert.deepEqual(found.sheet, ['frame']);
});

test('target needs a page name only when the board has several pages', async () => {
  const project = pages => ({
    sys_Environment:{getEditorCurrentVersion:() => '4', isHalfOfflineMode:() => true, getUserInfo:() => ({uuid:'u'})},
    dmt_Project:{waitForReady:async () => true, getCurrentProjectInfo:async () => ({uuid:'p', friendlyName:'n'})},
    dmt_Schematic:{getAllSchematicsInfo:async () => [{uuid:'s', name:'S', parentBoardName:'B', page:pages.map(name => ({name, uuid:'u' + name}))}]},
    dmt_Pcb:{getAllPcbsInfo:async () => [{uuid:'pcb', parentBoardName:'B'}]},
  });
  const pick = (pages, page, firstPage) => run(source('target.js'), project(pages), {name:'n', page, firstPage, expectedVersion:'4', expectedBuild:'4'});
  assert.equal((await pick(['P1'])).page, 'uP1');
  assert.equal((await pick(['P1', 'P2'], 'P2')).pageName, 'P2');
  await assert.rejects(pick(['P1', 'P2']), /select one schematic page: P1, P2/);
  await assert.rejects(pick(['P1'], 'P3'), /select one schematic page: P1/);
  // The schematic review reads every page and needs just one to start from.
  assert.equal((await pick(['P1', 'P2'], undefined, true)).pageName, 'P1');
  await assert.rejects(pick([], undefined, true), /select one schematic page/);
});

test('a placed part is the current library entry of its number, not an old one', async () => {
  const entry = (name, mpn) => ({name, libraryUuid:'lib', symbol:{uuid:'s', libraryUuid:'lib'}, otherProperty:{'Supplier Part':'C15127', 'Manufacturer Part':mpn}});
  const added = [];
  const eda = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:target.projectId})},
    lib_Device:{getByLcscIds:async ids => [[entry('AO3401A_P', ''), entry('AO3401A_C15127', 'AO3401A')].slice(0, ids.length)]},
    lib_Symbol:{getGeometry:async () => ({fullBBox:{minX:0}})},
    sch_SourcePrimitiveComponent:{add:async options => {added.push(options.name); return {ok:false};}},
  };
  const place = supplier_part => run(source('common.js').replace(/async function schematic\(\) \{/, 'async function schematic() { return {parts:{}, wires:{}, nets:{}};') +
    source('library.js') + source('edit.js'), eda, {target, changes:[{kind:'Place', supplier_part, designator:'Q1'}]});
  await assert.rejects(place('C15127'), /"ok":false/);
  assert.deepEqual(added, ['AO3401A_C15127']);
  await assert.rejects(place('C7'), /C7 is not in the part library/);
});
