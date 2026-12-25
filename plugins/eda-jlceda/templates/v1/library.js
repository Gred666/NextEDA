// Look parts up by LCSC number. Included in front of the scripts that need it.
function text(value) {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}
/** A part every library has, asked for along with the others: a failed request answers an empty list, too (API remarks). */
const KNOWN_PART = "C25744";
/**
 * `getByLcscIds` answers no more entries than it was asked different numbers, and a number can have several entries
 * (both seen on 4.1.128): then others are missing without a word. An answer shorter than the question left nothing out.
 */
async function partEntries(numbers) {
  for (let spare = numbers.length + 10; spare <= 160; spare *= 2) {
    const ask = [...new Set([...numbers, KNOWN_PART])];
    // Numbers no part has.
    for (let i = 0; i < spare; i++) ask.push("C" + String(i).padStart(10, "0"));
    const entries = (await eda.lib_Device.getByLcscIds(ask, undefined, true)).flat();
    if (!entries.length) throw Error("the part library answered nothing, not even for " + KNOWN_PART + "; the request may have failed, so try again");
    if (entries.length < ask.length) return entries;
  }
  throw Error("the part library has too many entries for these numbers; ask for fewer at once");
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
