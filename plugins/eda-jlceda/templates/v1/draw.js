// Write a checked drawing plan (`schematic.rs`). What was saved is read back after a reopen,
// so this only confirms each answer and that the files are on disk.
const {parts,wires,symbols,noConnect,properties,reserved,units,remove} = __NEXTEDA_ARGS__;
const near = (a,b) => Math.abs(a-b) <= 0.25;
// The editor refuses to look up a designator that several units share, so those come with their IDs.
async function drawnAs(designator) {
  const keys = units[designator]?.map(primitiveId=>({primitiveId})) ?? [{designator}];
  return Promise.all(keys.map(async key=>inner(await eda.sch_SourcePrimitiveComponent.get({...identity,...key}))));
}
// What goes, goes first: a new part may take the designator or the place of a removed one.
// `removePinWires` and `withWires` are not used: they take whole wire objects with other pins on them.
for (const primitiveId of remove.wires) inner(await eda.sch_SourcePrimitiveWire.remove({...identity,primitiveId}));
for (const [primitiveId,type] of Object.entries(remove.symbols)) {
  if (type === "netflag") inner(await eda.sch_SourcePrimitiveComponent.removeNetFlag({...identity,primitiveId}));
  else inner(await eda.sch_SourcePrimitiveComponent.remove({...identity,primitiveId}));
}
for (const primitiveId of remove.parts) inner(await eda.sch_SourcePrimitiveComponent.remove({...identity,primitiveId}));
await persist();
for (const {pins,...options} of parts) {
  const {primitiveId,designator} = inner(await eda.sch_SourcePrimitiveComponent.add({...identity,...options}));
  check(designator === options.designator,"placed "+designator+" instead of "+options.designator);
  const {pins:placed = []} = inner(await eda.sch_SourcePrimitiveComponent.get({...identity,primitiveId}));
  check(placed.length === pins.length && pins.every(([number,x,y])=>
    placed.some(p=>p.pinNumber===number && near(p.x,x) && near(p.y,y))),"pins of "+designator+" are not where planned");
}
for (const {line,net} of wires) {
  const wire = inner(await eda.sch_SourcePrimitiveWire.add({...identity,line,...(net ? {net} : {})}));
  check(wire.primitiveId && wire.net === (net ?? ""),"wire of "+net+" was named "+wire.net);
}
for (const symbol of symbols) inner(await eda.sch_SourcePrimitiveComponent.addNetFlag({...identity,...symbol}));
for (const [designator,number] of noConnect) {
  const found = (await drawnAs(designator)).flatMap(({primitiveId,pins})=>
    pins.filter(p=>p.pinNumber===number).map(({pinId})=>({primitiveId,pinId})));
  check(found.length === 1,"no single pin "+designator+"."+number);
  inner(await eda.sch_SourcePin.setNoConnect({...identity,...found[0],noConnect:true}));
}
for (const [designator,wanted] of Object.entries(properties)) {
  // Sending units the designator they share is refused as a duplicate; left out, it stays.
  const kept = units[designator] ? [...reserved,"Designator"] : reserved;
  for (const {primitiveId,properties:current} of await drawnAs(designator)) {
    // `update` replaces the whole table and refuses the keys the editor maintains.
    const table = Object.fromEntries(Object.entries({...current,...wanted}).filter(([key])=>!kept.includes(key)));
    inner(await eda.sch_SourcePrimitiveComponent.update({...identity,primitiveId,properties:table}));
  }
}
await persist();
await openDoc(target.page);
check(await eda.sch_Document.save(),"schematic save failed");
await persist();
return {written:true};
