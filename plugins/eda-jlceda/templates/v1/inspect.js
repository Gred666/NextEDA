// The checked read plus what it does not carry: rotation, mirror, no-connect marks and properties.
const drawn = await schematic();
const details = Object.create(null);
for (const c of await eda.sch_PrimitiveComponent.getAll("part")) {
  const v = inner(await eda.sch_SourcePrimitiveComponent.get({...identity,primitiveId:c.getState_PrimitiveId()}));
  details[v.designator] = {rotation:v.rotation,mirror:v.mirror,properties:v.properties,
    noConnect:(await c.getAllPins()).filter(p=>p.getState_NoConnected()).map(p=>p.getState_PinNumber())};
}
return {snapshot:{...drawn,...await pcb()},details};
