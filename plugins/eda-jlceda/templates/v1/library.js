// Look parts up by LCSC number. Included in front of the scripts that need it.
function text(value) {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}
/** A part every library has, asked for along with the others: a failed request answers an empty list, too (API remarks). */
const KNOWN_PART = "C25744";
/**
 * `getByLcscIds` splits internally into chunks of 100 IDs and each chunk answers no more entries than its own
 * distinct IDs, while one number can have several entries (both seen on 4.1.128): asking >100 IDs at once puts
 * padding in later chunks so chunk 1 can still silently drop parts. Keep every call <= 100 IDs and split if full.
 */
const MAX_ASK = 100;
const MAX_BATCH = 40;
async function lookupBatch(batch) {
  const base = [...new Set([...batch, KNOWN_PART])];
  const room = MAX_ASK - base.length;
  for (let spare = batch.length + 10; ; spare *= 2) {
    const add = Math.min(spare, room);
    const seen = new Set(base);
    const ask = [...base];
    // Numbers no part has.
    for (let i = 0; ask.length < base.length + add; i++) {
      const pad = "C" + String(i).padStart(10, "0");
      if (!seen.has(pad)) { seen.add(pad); ask.push(pad); }
    }
    const entries = (await eda.lib_Device.getByLcscIds(ask, undefined, true)).flat();
    if (!entries.length) throw Error("the part library answered nothing, not even for " + KNOWN_PART + "; the request may have failed, so try again");
    if (entries.length < ask.length) {
      const want = new Set(batch);
      return entries.filter(d=>want.has(d?.otherProperty?.["Supplier Part"]));
    }
    if (add >= room) break;
  }
  if (batch.length > 1) {
    const mid = batch.length >> 1;
    return [...await lookupBatch(batch.slice(0, mid)), ...await lookupBatch(batch.slice(mid))];
  }
  throw Error("the part library has too many entries for these numbers; ask for fewer at once");
}
async function partEntries(numbers) {
  const unique = [...new Set(numbers)];
  const out = [];
  for (let i = 0; i < unique.length; i += MAX_BATCH) {
    out.push(...await lookupBatch(unique.slice(i, i + MAX_BATCH)));
  }
  return out;
}
/** The one entry of a number: `{device}`, or `{error}`. */
function entryOf(entries, number) {
  let own = entries.filter(d=>d?.otherProperty?.["Supplier Part"] === number);
  const count = own.length;
  // An old entry without a part number can sit beside the current one, as for C15127.
  if (count > 1) own = own.filter(d=>text(d.manufacturerId) ?? text(d.otherProperty["Manufacturer Part"]));
  if (own.length === 1) return {device:own[0]};
  return {error:count ? "matches "+count+" library devices" : "is not in the part library"};
}
