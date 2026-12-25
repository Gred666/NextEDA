// Look up each LCSC number in the part library, and the page frame. Places nothing.
const {lcsc} = __NEXTEDA_ARGS__;
const library = Object.create(null);
const entries = lcsc.length ? await partEntries(lcsc) : [];
async function lookUp(number) {
  const {device, error} = entryOf(entries, number);
  if (error) return {error};
  const {name,libraryUuid,symbol} = device;
  const units = (await eda.lib_Symbol.get(symbol.uuid,symbol.libraryUuid))?.subPartNames;
  if (units?.length > 1) return {error:"has a symbol of "+units.length+" units, which this tool cannot place yet"};
  const geometry = units?.length === 1 ? await eda.lib_Symbol.getGeometry(symbol.uuid,symbol.libraryUuid) : null;
  return geometry?.pins?.length ? {name,libraryUuid,body:geometry.bodyBBox,pins:geometry.pins} : {error:"has no usable symbol"};
}
const answers = await Promise.all(lcsc.map(lookUp));
lcsc.forEach((number,i)=>{library[number] = answers[i];});
await openDoc(target.page);
const frame = (await eda.sch_PrimitiveComponent.getAll("sheet")).map(s=>s.getState_PrimitiveId());
return {library,sheet:frame.length === 1 ? await eda.sch_Primitive.getPrimitivesBBox(frame) : null};
