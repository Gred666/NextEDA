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
// Power, ground and port symbols: not parts, but they connect and must stay where they are.
const symbols = Object.create(null);
for (const c of await eda.sch_PrimitiveComponent.getAll()) {
  const type = c.getState_ComponentType();
  if (type === "part" || type === "sheet") continue;
  symbols[c.getState_PrimitiveId()] = {type, net:c.getState_Net?.() ?? "", x:c.getState_X(), y:c.getState_Y(),
    rotation:c.getState_Rotation(), pins:(await c.getAllPins()).map(p=>[p.getState_X(),p.getState_Y()])};
}
return {snapshot:{...drawn,...await pcb()},details,symbols};
