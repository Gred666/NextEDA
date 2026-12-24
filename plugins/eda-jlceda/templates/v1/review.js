// What a schematic review reads. Without `read`: the netlist, the BOM, the official check, the drawings and the
// pages of the whole schematic. With `read`, a page of that list: its parts with pins and boxes, and its wiring.
// A drawing with mistakes in it is what a review is for, so nothing here refuses one.
const {read} = __NEXTEDA_ARGS__;
const number = n => { check(Number.isFinite(n), "invalid schematic measurement"); return Number(n.toFixed(4)); };
async function boxes(ids) {
  const found = Object.create(null);
  for (let i = 0; i < ids.length; i += 16) {
    const part = ids.slice(i, i + 16);
    const read = await Promise.all(part.map(id => eda.sch_Primitive.getPrimitivesBBox([id])));
    part.forEach((id, k) => {
      const b = read[k];
      if (b) found[id] = {minX:number(b.minX),minY:number(b.minY),maxX:number(b.maxX),maxY:number(b.maxY)};
    });
  }
  return found;
}
const ends = async c => (await c.getAllPins()).map(p => ({
  number:p.getState_PinNumber(),name:p.getState_PinName(),pinType:p.getState_pinType() ?? "",
  noConnect:p.getState_NoConnected() === true,x:number(p.getState_X()),y:number(p.getState_Y())}));
if (read === undefined) {
  await openDoc(target.page);
  // Writing the netlist makes the editor number such parts, give them IDs and save the project.
  const unnumbered = (await eda.sch_PrimitiveComponent.getAll("part", true))
    .filter(c => /^\D*\?$/.test(c.getState_Designator() ?? "?") || !c.getState_UniqueId()).length;
  if (unnumbered) return {unnumbered};
  const own = (await eda.dmt_Schematic.getAllSchematicsInfo()).find(s => s.uuid === target.schematic);
  check(own?.page?.length, "missing schematic pages");
  const drc = await eda.sch_Drc.check(true,false,true);
  check(Array.isArray(drc), "missing ERC details");
  return {unnumbered, drc, pages:own.page.map(p => ({id:p.uuid,name:p.name})),
    enet:await encode(await eda.sch_ManufactureData.getNetlistFile("board","JLCEDA")),
    bom:await encode(await eda.sch_ManufactureData.getBomFile("design","csv")),
    drawings:await encode(await eda.sch_ManufactureData.getSvgFile("schematic"))};
}
await openDoc(read.page);
const parts = [], names = [], links = [], other = [];
for (const c of await eda.sch_PrimitiveComponent.getAll()) {
  const kind = c.getState_ComponentType(), id = c.getState_PrimitiveId();
  if (kind === "sheet") continue;
  const row = {id,uid:c.getState_UniqueId() ?? "",pins:await ends(c)};
  if (kind === "part") parts.push({...row,designator:c.getState_Designator() ?? "",unit:c.getState_SubPartName() ?? ""});
  else if (kind === "netflag" || kind === "netport") names.push({...row,kind,net:c.getState_Net() ?? ""});
  else if (kind === "short_symbol") links.push(row);
  else other.push({id,kind});
}
const wires = (await eda.sch_PrimitiveWire.getAll()).map(w => ({
  id:w.getState_PrimitiveId(),net:w.getState_Net() ?? "",line:w.getState_Line().flat().map(number)}));
return {parts,names,links,other,wires,boxes:await boxes([...parts.map(p => p.id), ...read.ids])};
