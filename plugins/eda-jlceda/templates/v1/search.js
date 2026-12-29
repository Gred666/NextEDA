// Library parts by LCSC number, or by part number or keyword. Opens no project.
// `batchSearchDevices` is the official choice for the second but fails on 4.1.128 ("result.lists" is not an array),
// and `searchByProperties` finds nothing by part number there. `search` is fuzzy: a part can sit behind 40 others that
// only resemble it, so whole pages are read and the caller picks out the ones that match.
const {numbers, texts} = __NEXTEDA_ARGS__;
const PAGE = 100, PAGES = 3;
function row(item) {
  const p = item?.otherProperty ?? {};
  return {
    lcsc:text(item?.supplierId) ?? text(p["Supplier Part"]),
    mpn:text(item?.manufacturerId) ?? text(p["Manufacturer Part"]),
    manufacturer:text(item?.manufacturer) ?? text(p.Manufacturer),
    package:text(p["Supplier Footprint"]),
    jlcpcbClass:text(p["JLCPCB Part Class"]),
    description:text(item?.description),
  };
}
async function search(query) {
  const parts = [];
  for (let page = 1; ; page++) {
    const items = await eda.lib_Device.search(query, undefined, undefined, undefined, PAGE, page);
    if (!Array.isArray(items)) throw Error("part search returned no list for " + JSON.stringify(query));
    parts.push(...items.map(row));
    if (items.length < PAGE) return {query, parts, complete:true};
    // Later pages are for finding a part number, which has no spaces.
    const found = parts.some(part=>part.mpn?.toLowerCase() === query.toLowerCase());
    if (found || page === PAGES || /\s/.test(query)) return {query, parts, complete:false};
  }
}
try {
  const entries = numbers.length ? await partEntries(numbers) : [];
  return {
    byNumber:numbers.map(number=>{
      const {device, error} = entryOf(entries, number);
      return error ? {query:number, error} : {query:number, part:row(device)};
    }),
    byText:await Promise.all(texts.map(search)),
  };
} catch (e) {
  // The library list is still loading for about 2 s after a cold start (API remarks).
  if (e?.code === "DOCUMENT_NOT_READY") return {pending:true};
  throw e;
}
