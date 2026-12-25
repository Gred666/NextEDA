// Run the actual geometry template with a local, read-only editor fixture.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const AsyncFunction = Object.getPrototypeOf(async function() {}).constructor;
const template = name => readFileSync(join(__dirname, '../templates/v1', name), 'utf8');
const read = new AsyncFunction('eda', '__NEXTEDA_ARGS__', template('common.js') + '\n' + template('geometry.js'));

// An editor object answers `getState_X()` for every state it has and throws for any other.
const shape = states => Object.fromEntries(Object.entries(states).map(([k, v]) => [`getState_${k}`, () => v]));
const polygon = source => ({getSource:() => source});
const source = [
  '{"type":"DOCHEAD","ticket":1}||{"docType":"FOOTPRINT"}|',
  '{"type":"PAD","ticket":2,"id":"e1"}||{"layerId":1,"centerX":-10,"centerY":5}|',
  '{"type":"FILL","ticket":3,"id":"e2"}||{"layerId":3,"path":[["CIRCLE",0,0,1]]}|',
  '{"type":"FILL","ticket":4,"id":"e3"}||{"layerId":12,"path":[["CIRCLE",7,8,12]],"note":"a||b"}|',
  '{"type":"ATTR","ticket":5,"id":"e4"}||{"value":"x"}|',
  '{"type":"PAD","ticket":6,"id":"e5"}||{"layerId":1,"centerX":10,"centerY":5}', // no `|` at the end
].join('\r\n');

function fixture() {
  const data = {source, sources:[], lists:{
    PrimitivePad:[
      shape({PrimitiveId:'j1e1', PadNumber:'1', Net:'GND', Layer:1, X:90, Y:205, Rotation:0,
        Pad:['RECT',10,20,0], Hole:undefined, HoleOffsetX:0, HoleOffsetY:0, Metallization:true}),
      shape({PrimitiveId:'free', PadNumber:'TP', Net:'', Layer:12, X:1, Y:2, Rotation:0,
        Pad:['ELLIPSE',50,50], Hole:['ROUND',30], HoleOffsetX:undefined, HoleOffsetY:undefined, Metallization:false}),
    ],
    PrimitiveLine:[
      shape({PrimitiveId:'l', Net:'SDA', Layer:15, LineWidth:6, StartX:0, StartY:1, EndX:2, EndY:3}),
      shape({Net:'', Layer:3, LineWidth:6, StartX:0, StartY:1, EndX:2, EndY:3}),
    ],
    PrimitiveArc:[shape({PrimitiveId:'a', Net:'', Layer:11, LineWidth:10, StartX:0, StartY:0, EndX:5, EndY:5, ArcAngle:-90})],
    PrimitivePolyline:[shape({PrimitiveId:'o', Net:null, Layer:11, LineWidth:10, Polygon:polygon(['R',0,0,100,50,0,0])})],
    PrimitiveFill:[
      shape({PrimitiveId:'f', Net:'GND', Layer:2, ComplexPolygon:polygon([['CIRCLE',0,0,5],['CIRCLE',0,0,2]])}),
      shape({Net:null, Layer:4, ComplexPolygon:polygon(['CIRCLE',0,0,5])}),
      shape({PrimitiveId:'g', Net:null, Layer:12, ComplexPolygon:polygon(['CIRCLE',9,9,5])}),
    ],
    PrimitivePour:[shape({PrimitiveId:'pr', Net:'GND', Layer:2, PourName:'G', ComplexPolygon:polygon([0,0,'L',9,0,9,9,0,0])})],
    PrimitivePoured:[shape({PourPrimitiveId:'pr', Layer:2,
      PourFills:[{path:polygon([[0,0,'L',1,0,1,1,0,0]]), fill:true, lineWidth:0}]})],
    PrimitiveRegion:[shape({PrimitiveId:'k', Layer:1, RuleType:[5], RegionName:'', ComplexPolygon:polygon(['CIRCLE',1,1,1])})],
    PrimitiveVia:[
      shape({PrimitiveId:'v', Net:'GND', X:5, Y:6, HoleDiameter:12, Diameter:24, ViaType:2}),
      shape({PrimitiveId:'w', Net:'', X:7, Y:6, HoleDiameter:12, Diameter:24, ViaType:1}),
    ],
  }};
  const component = (ref, id, footprint) => shape({Designator:ref, PrimitiveId:id, X:100, Y:200, Rotation:0,
    Layer:1, Footprint:{uuid:footprint, name:'F-' + footprint}});
  data.lists.PrimitiveComponent = [component('J1','j1','usb'), component('J2','j2','usb'), component('H1','h1','logo')];
  const editor = {
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async () => 'tab', waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_PrimitiveComponent:{getAll:async () => []},
    sch_PrimitiveWire:{getAll:async () => []},
    sch_ManufactureData:{getNetlistFile:async () => ({text:async () => '!PADS-\n*END*'})},
    pcb_ManufactureData:{getNetlistFile:async () => ({text:async () => '!PADS-\n*END*'})},
    pcb_Layer:{getAllLayers:async () => [
      {id:1,type:'SIGNAL',layerStatus:1,name:'Top Layer',color:'#ff0000'}, {id:2,type:'SIGNAL',layerStatus:2}, {id:3,type:'SILKSCREEN',layerStatus:1},
      {id:15,type:'SIGNAL',layerStatus:1}, {id:16,type:'PLANE',layerStatus:1}, {id:17,type:'SIGNAL',layerStatus:0}]},
    pcb_Primitive:{getPrimitivesBBox:async ([id]) => id === 'h1' ? undefined : {minX:1, minY:2, maxX:3, maxY:id.length}},
    lib_Footprint:{getDocumentSource:async (id, library) => {
      data.sources.push([id, library]);
      return id === 'usb' ? data.source : '{"type":"FILL","ticket":1,"id":"e1"}||{"layerId":3,"path":[]}|';
    }},
  };
  for (const [name, list] of Object.entries(data.lists)) editor[`pcb_${name}`] = {getAll:async () => list};
  editor.pcb_PrimitiveComponent.getAllPinsByPrimitiveId =
    async id => id === 'j1' ? [shape({PrimitiveId:'j1e1'})] : id === 'j2' ? [] : undefined;
  const run = async () => (await read(editor, {target:{projectId:'p', page:'sheet', pcb:'board'}}));
  return {data, editor, run};
}

test('geometry.js returns the native shapes the Rust side converts, and nothing from other layers', async () => {
  const {data, run} = fixture();
  const {design, geometry} = await run();
  assert.equal(design.placements.J1.id, 'j1');
  assert.deepEqual(geometry.copper, [{id:1,plane:false},{id:2,plane:false},{id:15,plane:false},{id:16,plane:true}]);
  assert.deepEqual(geometry.components.J1, {id:'j1', footprint:'F-usb', footprintId:'usb', box:{minX:1, minY:2, maxX:3, maxY:2}});
  assert.equal(geometry.components.H1.box, null);
  assert.deepEqual(geometry.layers.map(l => l.id), [1, 2, 3, 15, 16]);
  assert.deepEqual(geometry.layers[0], {id:1, name:'Top Layer', color:'#ff0000'});
  assert.equal(geometry.layers[1].color, null);
  assert.deepEqual(geometry.pads.map(p => [p.id, p.ref, p.net, p.hole, p.offsetX, p.plated]),
    [['j1e1','J1','GND',null,0,true], ['free',null,null,['ROUND',30],0,false]]);
  assert.deepEqual(geometry.tracks.map(t => [t.kind, t.id, t.layer, t.net, t.path]), [
    ['line', 'l', 15, 'SDA', [0,1,'L',2,3]],
    ['arc', 'a', 11, null, [0,0,'ARC',-90,5,5]],
    ['polyline', 'o', 11, null, ['R',0,0,100,50,0,0]]]);
  assert.deepEqual(geometry.fills.map(f => [f.id, f.layer, f.paths.length]), [['f',2,2],['g',12,1]]);
  assert.deepEqual(geometry.poured, [{pour:'pr', layer:2, fills:[{paths:[[0,0,'L',1,0,1,1,0,0]], solid:true, width:0}]}]);
  assert.deepEqual(geometry.regions, [{id:'k', layer:1, rules:[5], name:null, paths:[['CIRCLE',1,1,1]]}]);
  assert.deepEqual(geometry.vias.map(v => [v.id, v.net, v.blind]), [['v','GND',false],['w',null,true]]);
  // Holes drawn in a footprint come from its source, read once per footprint.
  assert.deepEqual(geometry.footprints.usb, {fills:[[['CIRCLE',7,8,12]]], pads:[{id:'e1',x:-10,y:5},{id:'e5',x:10,y:5}]});
  assert.equal(geometry.footprints.logo, null);
  assert.deepEqual(data.sources, [['usb','project'],['logo','project']]);
  JSON.stringify(geometry); // what the CLI does with it
});

test('geometry.js refuses a board it cannot read completely', async () => {
  const cases = [
    [({data}) => { data.source = 'not a footprint'; }, /unreadable footprint source/],
    [({data}) => { data.source = ''; }, /no footprint source for J1/],
    [({data}) => { data.lists.PrimitivePad.shift(); }, /pads missing from the board list/],
    [({data}) => { data.lists.PrimitiveFill[0].getState_ComplexPolygon = () => undefined; }, /unreadable PCB outline/],
    [({data}) => { data.lists.PrimitiveComponent[0].getState_Footprint = () => undefined; }, /changed while reading/],
  ];
  for (const [spoil, message] of cases) {
    const board = fixture();
    spoil(board);
    await assert.rejects(board.run(), message);
  }
});
