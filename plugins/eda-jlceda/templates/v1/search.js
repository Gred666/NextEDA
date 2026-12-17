// Keyword search of the system part library, no project needed. `batchSearchDevices` is the
// official choice for this but fails on 4.1.128 ("result.lists" is not an array), so one
// `search` per keyword. Fuzzy: results can be near matches or community pseudo numbers.
const {queries, limit} = __NEXTEDA_ARGS__;
function text(value) {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}
const results = [];
for (const query of queries) {
  let items;
  try {
    items = await eda.lib_Device.search(query, undefined, undefined, undefined, limit, 1);
  } catch (e) {
    // The library list is still loading for about 2 s after a cold start (API remarks).
    if (e?.code === "DOCUMENT_NOT_READY") return {pending:true};
    throw e;
  }
  if (!Array.isArray(items)) throw Error("part search returned no list for " + JSON.stringify(query));
  results.push({query, parts:items.slice(0, limit).map(item => {
    const p = item?.otherProperty ?? {};
    return {
      lcsc:text(item?.supplierId) ?? text(p["Supplier Part"]),
      name:text(item?.name),
      manufacturer:text(item?.manufacturer) ?? text(p.Manufacturer),
      mpn:text(item?.manufacturerId) ?? text(p["Manufacturer Part"]),
      package:text(p["Supplier Footprint"]),
      symbol:text(item?.symbolName),
      footprint:text(item?.footprintName),
      jlcpcbClass:text(p["JLCPCB Part Class"]),
      description:text(item?.description),
      datasheet:text(p.Datasheet),
      classification:Array.isArray(item?.classification) ? item.classification.filter(text) : [],
      deviceUuid:text(item?.uuid),
      libraryUuid:text(item?.libraryUuid),
    };
  })});
}
return {results};
