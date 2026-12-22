// Write a checked drawing plan (`schematic.rs`). What was saved is read back after a reopen,
// so this only confirms each answer and that the files are on disk.
const {parts,wires,symbols,noConnect,properties,reserved} = __NEXTEDA_ARGS__;
const near = (a,b) => Math.abs(a-b) <= 0.25;
async function byDesignator(designator) {
  return inner(await eda.sch_SourcePrimitiveComponent.get({...identity,designator}));
}
for (const {pins,...options} of parts) {
  const {primitiveId,designator} = inner(await eda.sch_SourcePrimitiveComponent.add({...identity,...options}));
  check(designator === options.designator,"placed "+designator+" instead of "+options.designator);
  const placed = inner(await eda.sch_SourcePin.getGeometry({...identity,primitiveId}));
  check(placed.length === pins.length && pins.every(([number,x,y])=>
    placed.some(p=>p.pinNumber===number && near(p.x,x) && near(p.y,y))),"pins of "+designator+" are not where planned");
}
for (const {line,net} of wires) {
  const wire = inner(await eda.sch_SourcePrimitiveWire.add({...identity,line,...(net ? {net} : {})}));
  check(wire.primitiveId && wire.net === (net ?? ""),"wire of "+net+" was named "+wire.net);
}
for (const symbol of symbols) inner(await eda.sch_SourcePrimitiveComponent.addNetFlag({...identity,...symbol}));
for (const [designator,number] of noConnect) {
  const {primitiveId,pins} = await byDesignator(designator);
  const pin = pins.filter(p=>p.pinNumber===number);
  check(pin.length === 1,"no single pin "+designator+"."+number);
  inner(await eda.sch_SourcePin.setNoConnect({...identity,primitiveId,pinId:pin[0].pinId,noConnect:true}));
}
for (const [designator,wanted] of Object.entries(properties)) {
  const {primitiveId,properties:current} = await byDesignator(designator);
  // `update` replaces the whole table and refuses the keys the editor maintains.
  const table = Object.fromEntries(Object.entries({...current,...wanted}).filter(([key])=>!reserved.includes(key)));
  inner(await eda.sch_SourcePrimitiveComponent.update({...identity,primitiveId,properties:table}));
}
await persist();
await openDoc(target.page);
check(await eda.sch_Document.save(),"schematic save failed");
await persist();
return {written:true};
