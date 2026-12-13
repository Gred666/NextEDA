// Editor-native schematic units used by the two-resistor M0 round-trip fixture.
const ROW_START_SCH_UNITS = 160;
const PART_GAP_SCH_UNITS = 40;
const ROW_Y_SCH_UNITS = 200;

const before = await schematic();
const {parts,wires,nets:expected} = before;
const newWires = Object.create(null);
function resolve(endpoint) {
  const matches=parts[endpoint.component]?.pins.filter(pin=>pin.pinNumber===endpoint.pin);
  check(matches?.length===1,"missing or ambiguous endpoint "+endpoint.component+"."+endpoint.pin);
  return [matches[0].x,matches[0].y];
}
for (const change of changes) {
  if (change.kind==="Place") {
    const {supplier_part, designator} = change;
    check(/^C\d+$/.test(supplier_part) && /^[A-Z]+[1-9]\d*$/.test(designator) && !parts[designator],"invalid or duplicate component");
    const found=(await eda.lib_Device.getByLcscIds([supplier_part],undefined,true)).flat();
    const exact=found.filter(d=>d?.otherProperty?.['Supplier Part']===supplier_part);
    check(exact.length===1,"expected unique library match for "+supplier_part);
    const device=exact[0];
    const bounds=(await eda.lib_Symbol.getGeometry(device.symbol.uuid,device.symbol.libraryUuid)).fullBBox;
    let edge=ROW_START_SCH_UNITS;
    for (const comp of Object.values(parts)) {
      for (const pin of comp.pins) edge=Math.max(edge,pin.x,pin.bodyBBox.maxX);
    }
    const x=edge+PART_GAP_SCH_UNITS-bounds.minX, y=ROW_Y_SCH_UNITS;
    const added=inner(await eda.sch_SourcePrimitiveComponent.add({...identity,libraryUuid:device.libraryUuid,name:device.name,x,y,designator}));
    const placed=await part(added.primitiveId);
    check(added.designator===designator && placed.supplier_part===supplier_part && placed.x===x && placed.y===y, "placement mismatch");
    parts[designator]=placed;
  } else if (change.kind==="Connect") {
    const {from,to,net}=change;
    const start=resolve(from),end=resolve(to);
    check(/^[A-Z][A-Z0-9_]*$/.test(net) && !expected[net],"invalid or duplicate net");
    check(start[0]!==end[0] || start[1]!==end[1],"coincident endpoints");
    const line=[start];
    if(start[0]!==end[0] && start[1]!==end[1]) line.push([end[0],start[1]]);
    line.push(end);
    const w=inner(await eda.sch_SourcePrimitiveWire.add({...identity,line:line.flat(),net}));
    check(w.primitiveId && w.net===net,"wire creation failed");
    newWires[w.primitiveId]={net,line:line.flat()};
    expected[net]=[from,to].map(p=>p.component+"."+p.pin).sort();
  } else throw Error("unknown action");
}
await persist();
await openDoc(target.page);
check(await eda.sch_Document.save(),"schematic save failed");
await persist();
const after=await schematic();
function equalMap(want,got,label) {
  check(Object.keys(want).length===Object.keys(got).length,label+" count changed");
  for (const key of Object.keys(want)) check(JSON.stringify(want[key])===JSON.stringify(got[key]),label+" mismatch "+key);
}
equalMap(parts,after.parts,"component");
equalMap(expected,after.nets,"network");
for(const [id,{net,line}] of Object.entries(newWires)) {
  check(after.wires[id]?.net===net && JSON.stringify(after.wires[id].line.flat())===JSON.stringify(line),"wire geometry mismatch "+id);
  wires[id]=after.wires[id];
}
equalMap(wires,after.wires,"wire");
await openDoc(target.pcb);
check(await eda.pcb_Document.importChanges(target.schematic,true),"PCB import failed");
check(await eda.pcb_Document.save(),"PCB save failed");
await persist();
const board = await pcb();
equalMap(expected,board.pcbNets,"PCB network");
check(JSON.stringify(Object.keys(parts).sort())===JSON.stringify(Object.keys(board.placements).sort()),"PCB designators differ");
return {...after,...board};
