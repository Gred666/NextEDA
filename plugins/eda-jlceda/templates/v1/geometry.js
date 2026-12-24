// The board's shapes in the editor's own units and outline notation; src/geometry.rs checks and
// converts them. Reads only.
const design = {...await schematic(), ...await pcb()};
function contours(polygon) {
  const source = polygon?.getSource?.();
  check(Array.isArray(source) && source.length, "unreadable PCB outline");
  return Array.isArray(source[0]) ? source : [source];
}
const present = (await eda.pcb_Layer.getAllLayers()).filter(l => l.layerStatus !== 0);
const layers = present.map(l => ({id:l.id, name:l.name, color:l.color ?? null}));
const copper = present
  .filter(l => l.type === "SIGNAL" || l.type === "PLANE")
  .map(l => ({id:l.id, plane:l.type === "PLANE"}));
const isCopper = new Set(copper.map(l => l.id));
const EDGE = 11, MULTI = 12;
const routed = layer => isCopper.has(layer) || layer === EDGE;

// Holes drawn as fills inside a footprint appear in no primitive list of the PCB API, only in the
// footprint's own source: one `head||body` JSON pair per line. The pads next to them prove the
// placement transform.
function drawnCuts(source) {
  const fills = [], pads = [];
  for (const line of source.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const at = line.indexOf("||");
    check(at > 0, "unreadable footprint source");
    const {type, id} = JSON.parse(line.slice(0, at));
    if (type !== "FILL" && type !== "PAD") continue;
    const body = JSON.parse(line.slice(at + 2).replace(/\|$/, "")); // the last line has no `|`
    if (type === "PAD") pads.push({id, x:body.centerX, y:body.centerY});
    else if (body.layerId === MULTI) fills.push(body.path);
  }
  return fills.length ? {fills, pads} : null;
}

const components = Object.create(null), footprints = Object.create(null), owner = new Map();
for (const c of await eda.pcb_PrimitiveComponent.getAll()) {
  const ref = c.getState_Designator(), id = c.getState_PrimitiveId(), footprint = c.getState_Footprint();
  check(design.placements[ref]?.id === id && footprint?.uuid, "component changed while reading");
  const box = await eda.pcb_Primitive.getPrimitivesBBox([id]) ?? null; // pads and drawing, without the texts
  components[ref] = {id, footprint:footprint.name, footprintId:footprint.uuid, box};
  // A part without pads (a logo, a bare hole) answers undefined.
  for (const pad of await eda.pcb_PrimitiveComponent.getAllPinsByPrimitiveId(id) ?? []) {
    owner.set(pad.getState_PrimitiveId(), ref);
  }
  if (!(footprint.uuid in footprints)) {
    const source = await eda.lib_Footprint.getDocumentSource(footprint.uuid, "project");
    check(source, `no footprint source for ${ref}`);
    footprints[footprint.uuid] = drawnCuts(source);
  }
}
const pads = (await eda.pcb_PrimitivePad.getAll()).map(p => ({
  id:p.getState_PrimitiveId(), ref:owner.get(p.getState_PrimitiveId()) ?? null, number:p.getState_PadNumber(),
  net:p.getState_Net() || null, layer:p.getState_Layer(), x:p.getState_X(), y:p.getState_Y(),
  rotation:p.getState_Rotation(), shape:p.getState_Pad(), hole:p.getState_Hole() ?? null,
  offsetX:p.getState_HoleOffsetX() ?? 0, offsetY:p.getState_HoleOffsetY() ?? 0,
  plated:p.getState_Metallization() !== false,
}));
check(pads.filter(p => p.ref !== null).length === owner.size, "pads missing from the board list");

const tracks = [];
for (const l of await eda.pcb_PrimitiveLine.getAll()) {
  if (!routed(l.getState_Layer())) continue;
  tracks.push({kind:"line", id:l.getState_PrimitiveId(), net:l.getState_Net() || null, layer:l.getState_Layer(), width:l.getState_LineWidth(),
    path:[l.getState_StartX(), l.getState_StartY(), "L", l.getState_EndX(), l.getState_EndY()]});
}
for (const a of await eda.pcb_PrimitiveArc.getAll()) {
  if (!routed(a.getState_Layer())) continue;
  tracks.push({kind:"arc", id:a.getState_PrimitiveId(), net:a.getState_Net() || null, layer:a.getState_Layer(), width:a.getState_LineWidth(),
    path:[a.getState_StartX(), a.getState_StartY(), "ARC", a.getState_ArcAngle(), a.getState_EndX(), a.getState_EndY()]});
}
for (const p of await eda.pcb_PrimitivePolyline.getAll()) {
  if (!routed(p.getState_Layer())) continue;
  for (const path of contours(p.getState_Polygon())) {
    tracks.push({kind:"polyline", id:p.getState_PrimitiveId(), net:p.getState_Net() || null, layer:p.getState_Layer(), width:p.getState_LineWidth(), path});
  }
}
const fills = [];
for (const f of await eda.pcb_PrimitiveFill.getAll()) {
  if (!isCopper.has(f.getState_Layer()) && f.getState_Layer() !== MULTI) continue;
  fills.push({id:f.getState_PrimitiveId(), net:f.getState_Net() || null, layer:f.getState_Layer(), paths:contours(f.getState_ComplexPolygon())});
}
const pours = (await eda.pcb_PrimitivePour.getAll()).map(p => ({id:p.getState_PrimitiveId(),
  net:p.getState_Net() || null, layer:p.getState_Layer(), name:p.getState_PourName() ?? null,
  paths:contours(p.getState_ComplexPolygon())}));
const poured = (await eda.pcb_PrimitivePoured.getAll()).map(p => ({pour:p.getState_PourPrimitiveId(),
  layer:p.getState_Layer(), fills:p.getState_PourFills().map(f => ({paths:contours(f.path), solid:f.fill === true,
    width:f.lineWidth}))}));
const regions = (await eda.pcb_PrimitiveRegion.getAll()).map(r => ({id:r.getState_PrimitiveId(), layer:r.getState_Layer(),
  rules:r.getState_RuleType(), name:r.getState_RegionName() || null, paths:contours(r.getState_ComplexPolygon())}));
const vias = (await eda.pcb_PrimitiveVia.getAll()).map(v => ({id:v.getState_PrimitiveId(),
  net:v.getState_Net() || null, x:v.getState_X(), y:v.getState_Y(), hole:v.getState_HoleDiameter(),
  diameter:v.getState_Diameter(), blind:v.getState_ViaType() === 1}));
return {design, geometry:{copper, layers, components, footprints, pads, tracks, fills, pours, poured, regions, vias}};
