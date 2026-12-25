// Read library parts by LCSC number: maker, part number, package and symbol pins. Opens no project.
const {lcsc} = __NEXTEDA_ARGS__;
let entries;
try {
  entries = await partEntries(lcsc);
} catch (e) {
  // The library list is still loading for about 2 s after a cold start (API remarks).
  if (e?.code === "DOCUMENT_NOT_READY") return {pending:true};
  throw e;
}
async function read(number) {
  const {device:d, error} = entryOf(entries, number);
  if (error) return {lcsc:number,error};
  const p = d.otherProperty;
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
