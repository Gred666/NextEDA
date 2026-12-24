// Read library parts by LCSC number: maker, part number, package and symbol pins. Opens no project.
const {lcsc} = __NEXTEDA_ARGS__;
function text(value) {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}
let found;
try {
  found = (await eda.lib_Device.getByLcscIds(lcsc,undefined,true)).flat();
} catch (e) {
  // The library list is still loading for about 2 s after a cold start (API remarks).
  if (e?.code === "DOCUMENT_NOT_READY") return {pending:true};
  throw e;
}
async function read(number) {
  const exact = found.filter(d=>d?.otherProperty?.['Supplier Part']===number);
  if (exact.length !== 1) {
    return {lcsc:number,error:exact.length ? "matches "+exact.length+" library devices" : "is not in the part library"};
  }
  const d = exact[0], p = d.otherProperty;
  const part = {
    lcsc:number,
    name:text(d.name),
    manufacturer:text(d.manufacturer) ?? text(p.Manufacturer),
    mpn:text(d.manufacturerId) ?? text(p["Manufacturer Part"]),
    package:text(p["Supplier Footprint"]),
    datasheet:text(p.Datasheet),
    value:text(p.Value),
  };
  const symbol = d.symbol;
  const units = (await eda.lib_Symbol.get(symbol.uuid,symbol.libraryUuid))?.subPartNames;
  if (units?.length > 1) return {...part,pinsError:"the symbol has "+units.length+" units, whose pins this tool cannot read yet"};
  const geometry = units?.length === 1 ? await eda.lib_Symbol.getGeometry(symbol.uuid,symbol.libraryUuid) : null;
  if (!geometry?.pins?.length) return {...part,pinsError:"the part has no usable symbol"};
  return {...part,pins:geometry.pins.map(pin=>({pinNumber:pin.pinNumber,pinName:pin.pinName}))};
}
return {parts:await Promise.all(lcsc.map(read))};
