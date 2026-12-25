// Run the manufacturing export against a fake editor: which components of the board it says are only printed.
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
const run = eda => new AsyncFunction('eda', 'FileReader', '__NEXTEDA_ARGS__',
  template('common.js') + '\n' + template('export.js'))(eda, FileReader, {target:{projectId:'p', page:'sheet', pcb:'board'}});

const pads = {r1:[], u6:undefined, logo:[], h1:[{}]};
const placed = (ref, id) => ({getState_Designator:() => ref, getState_PrimitiveId:() => id, getState_X:() => 0,
  getState_Y:() => 0, getState_Rotation:() => 0, getState_Layer:() => 2});

test('components of the board without pads are printed, unless the schematic has them', async () => {
  const file = async () => new Blob(['!PADS-\n*END*']);
  const asked = [];
  const {design, files} = await run({
    dmt_Project:{getCurrentProjectInfo:async () => ({uuid:'p'})},
    dmt_EditorControl:{openDocument:async () => 'tab', waitForDocumentReady:async () => true},
    sch_Document:{waitForAllDocsConsistent:async () => ({ok:true})},
    sch_PrimitiveComponent:{getAll:async () => [
      {...placed('R1', 'c1'), getState_SubPartName:() => 'r.1', getState_Symbol:() => undefined}]},
    sch_SourcePrimitiveComponent:{get:async () => ({ok:true, value:{
      primitiveId:'c1', designator:'R1', subPartName:'r.1', x:0, y:0, properties:{}, pins:[{pinId:'p1'}]}})},
    sch_SourcePin:{getGeometry:async () => ({ok:true, value:[{pinId:'p1', pinNumber:'1', pinName:'A'}]})},
    sch_PrimitiveWire:{getAll:async () => []},
    sch_ManufactureData:{getNetlistFile:file, getBomFile:file},
    pcb_PrimitiveComponent:{
      getAll:async () => [placed('R1', 'r1'), placed('U6', 'u6'), placed('LOGO1', 'logo'), placed('H1', 'h1')],
      getAllPinsByPrimitiveId:async id => { asked.push(id); return pads[id]; },
    },
    pcb_PrimitiveVia:{getAll:async () => []},
    pcb_ManufactureData:{getNetlistFile:file, getPickAndPlaceFile:file, getGerberFile:file},
  });
  assert.deepEqual(design.printed, ['U6', 'LOGO1']);
  assert.deepEqual(asked, ['u6', 'logo', 'h1']);
  assert.deepEqual(Object.keys(design.placements), ['R1', 'U6', 'LOGO1', 'H1']);
  assert.deepEqual(Object.keys(files), ['design.asc', 'board.enet', 'bom.csv', 'positions.csv', 'gerber.zip']);
});
