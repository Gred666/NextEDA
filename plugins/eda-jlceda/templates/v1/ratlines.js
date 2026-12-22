// Every connection the netlist asks for and no copper makes yet, with the two ends it would join.
const {net} = __NEXTEDA_ARGS__;
await openDoc(target.pcb);
const ratlines = [];
let cursor, more = true;
while (more) {
  const page = await eda.pcb_Document.getRatlines({limit:200, ...(net ? {net} : {}), ...(cursor ? {cursor} : {})});
  check(Array.isArray(page?.items) && typeof page.hasMore === "boolean", "unreadable ratlines");
  for (const {net, startId, endId, start, end, length} of page.items) {
    check(net && startId && endId && start && end, "incomplete ratline");
    const at = ({x, y}) => ({x:roundPcbValue(x), y:roundPcbValue(y)});
    ratlines.push({net, startId, endId, start:at(start), end:at(end), length:roundPcbValue(length)});
  }
  more = page.hasMore;
  check(!more || (page.nextCursor && page.nextCursor !== cursor), "ratline list does not advance");
  cursor = page.nextCursor;
}
const refs = new Map((await eda.pcb_PrimitiveComponent.getAll()).map(c => [c.getState_PrimitiveId(), c.getState_Designator()]));
const pins = Object.create(null);
for (const [id, ref] of refs) {
  for (const pad of await eda.pcb_PrimitiveComponent.getAllPinsByPrimitiveId(id) ?? []) {
    pins[pad.getState_PrimitiveId()] = ref + "." + pad.getState_PadNumber();
  }
}
// An end that is no part's pad is a track, via, pour or free pad.
return ratlines.map(({startId, endId, ...line}) => ({...line, from:pins[startId] ?? null, to:pins[endId] ?? null}));
