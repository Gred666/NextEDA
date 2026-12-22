// Look up each LCSC number in the part library, and the page frame. Places nothing.
const {lcsc} = __NEXTEDA_ARGS__;
const library = Object.create(null);
const found = lcsc.length ? (await eda.lib_Device.getByLcscIds(lcsc,undefined,true)).flat() : [];
for (const number of lcsc) {
  const exact = found.filter(d=>d?.otherProperty?.['Supplier Part']===number);
  if (exact.length !== 1) {
    library[number] = {error:exact.length ? "matches "+exact.length+" library devices" : "is not in the part library"};
    continue;
  }
  const {name,libraryUuid,symbol} = exact[0];
  const units = (await eda.lib_Symbol.get(symbol.uuid,symbol.libraryUuid))?.subPartNames;
  const geometry = units?.length === 1 ? await eda.lib_Symbol.getGeometry(symbol.uuid,symbol.libraryUuid) : null;
  library[number] = geometry?.pins?.length
    ? {name,libraryUuid,body:geometry.bodyBBox,pins:geometry.pins}
    : {error:units?.length > 1 ? "has a symbol of "+units.length+" units, which this tool cannot place yet" : "has no usable symbol"};
}
await openDoc(target.page);
const frame = (await eda.sch_PrimitiveComponent.getAll("sheet")).map(s=>s.getState_PrimitiveId());
return {library,sheet:frame.length === 1 ? await eda.sch_Primitive.getPrimitivesBBox(frame) : null};
