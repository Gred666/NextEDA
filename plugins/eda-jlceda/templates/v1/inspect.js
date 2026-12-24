// The checked read plus what it does not carry: rotation, mirror, no-connect marks and properties.
const drawn = await schematic();
const details = Object.create(null), units = new Map();
for (const c of await eda.sch_PrimitiveComponent.getAll("part")) {
  const v = inner(await eda.sch_SourcePrimitiveComponent.get({...identity,primitiveId:c.getState_PrimitiveId()}));
  units.set(v.primitiveId, {rotation:v.rotation,mirror:v.mirror,properties:v.properties,
    noConnect:(await c.getAllPins()).filter(p=>p.getState_NoConnected()).map(p=>p.getState_PinNumber())});
}
for (const [ref, part] of Object.entries(drawn.parts)) {
  if (!part.units) { details[ref] = units.get(part.id); continue; }
  const all = part.units.map(u => units.get(u.id));
  details[ref] = {...all[0], noConnect:[...new Set(all.flatMap(u => u.noConnect))],
    unitProperties:all.map(u => u.properties)};
}
return {snapshot:{...drawn,...await pcb()},details};
