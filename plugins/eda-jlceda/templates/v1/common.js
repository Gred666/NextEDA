const {target, changes} = __NEXTEDA_ARGS__;
const {projectId, schematicName, pageName} = target;
const identity = {projectId, schematicName, pageName};
function check(value, message) {
  if (!value) throw Error(message);
}
function inner(response) {
  check(response?.ok === true && response.value != null, JSON.stringify(response));
  return response.value;
}
async function openDoc(doc) {
  const tab = await eda.dmt_EditorControl.openDocument(doc);
  check(tab && await eda.dmt_EditorControl.waitForDocumentReady(tab, 8000), "document not ready");
  if (doc === target.page) {
    check((await eda.sch_Document.waitForAllDocsConsistent({timeoutMs:6000})).ok, "inconsistent schematic");
  }
}
async function persist() {
  const p = inner(await eda.sch_SourceDocument.waitForPersistReady({projectId,timeoutMs:6000}));
  check(!p.notApplicable && p.pendingDocs?.length === 0,"file persistence unconfirmed");
}
// Query only the project symbol. The canvas also exposes the originating library UUID,
// but looking up that library would use today's catalog instead of this project's copy.
async function singleUnit(canvas, source, pins, symbols) {
  const name = source.subPartName;
  const id = canvas.getState_Symbol()?.uuid;
  if (typeof id !== "string" || !id.trim() || typeof name !== "string" || !name.trim() ||
      canvas.getState_SubPartName() !== name) return null;
  if (!symbols.has(id)) {
    const symbol = await eda.lib_Symbol.get(id, "project");
    const names = symbol?.subPartNames;
    let evidence = null;
    if (symbol?.uuid === id && Array.isArray(names) && names.length === 1 &&
        typeof names[0] === "string" && names[0].trim()) {
      const geometry = await eda.lib_Symbol.getGeometry(id, "project", names[0]);
      if (geometry?.uuid === id && Array.isArray(geometry.pins) && geometry.pins.length) {
        evidence = {name:names[0], pins:geometry.pins};
      }
    }
    symbols.set(id, evidence);
  }
  const evidence = symbols.get(id);
  if (evidence?.name !== name || evidence.pins.length !== pins.length) return null;
  const remaining = new Map();
  for (const {pinNumber, pinName} of evidence.pins) {
    if (typeof pinNumber !== "string" || !pinNumber.trim() || typeof pinName !== "string" ||
        remaining.has(pinNumber)) return null;
    remaining.set(pinNumber, pinName);
  }
  for (const {pinNumber, pinName} of pins) {
    if (remaining.get(pinNumber) !== pinName || !remaining.delete(pinNumber)) return null;
  }
  return {symbolId:id, subPart:name, unit:1};
}
// A symbol of bare lines has no outline of its own, and since 4.1.148 the editor then gives no pin geometry for a part
// drawn with it, as its remarks say. It still does for the symbol, which is turned here as `pose` in `schematic.rs` does.
async function pinsOfSymbol(v, symbol) {
  const drawn = await eda.lib_Symbol.getGeometry(symbol.uuid, symbol.libraryUuid, v.subPartName || undefined);
  const turn = (x, y) => {
    const turned = {0:[x, y], 90:[-y, x], 180:[-x, -y], 270:[y, -x]}[v.rotation];
    check(turned, v.designator+" is turned by "+v.rotation);
    return [v.mirror ? -turned[0] : turned[0], turned[1]];
  };
  const sides = {left:[-1, 0], right:[1, 0], top:[0, 1], bottom:[0, -1]}, box = drawn?.bodyBBox;
  check(box, "no outline for the symbol of "+v.designator);
  const [a, b] = [turn(box.minX, box.minY), turn(box.maxX, box.maxY)];
  const bodyBBox = {minX:v.x + Math.min(a[0], b[0]), minY:v.y + Math.min(a[1], b[1]),
    maxX:v.x + Math.max(a[0], b[0]), maxY:v.y + Math.max(a[1], b[1])};
  return v.pins.map(({pinId, pinNumber, pinName, x, y}) => {
    const own = drawn.pins.find(p => pinId === v.primitiveId+"-"+p.pinId);
    check(own, "pin "+v.designator+"."+pinNumber+" is not in its symbol");
    const [dx, dy] = turn(...sides[own.side]);
    const side = Object.keys(sides).find(name => sides[name][0] === dx && sides[name][1] === dy);
    return {pinId, pinNumber, pinName, x, y, side, length:own.length, direction:own.direction, bodyBBox};
  });
}
async function part(id, symbol, observe) {
  const ref = {...identity,primitiveId:id};
  const v = inner(await eda.sch_SourcePrimitiveComponent.get(ref));
  // getGeometry gives the pins of every unit of the symbol, all placed as if they were on this one.
  const own = (v.pins ?? []).map(p => p.pinId);
  let pins = inner(await eda.sch_SourcePin.getGeometry(ref)).filter(p => own.includes(p.pinId));
  if (!pins.length && own.length) pins = await pinsOfSymbol(v, symbol);
  check(v.primitiveId===id && Number.isFinite(v.x) && Number.isFinite(v.y) && pins.length>0
    && pins.length===own.length, "incomplete component");
  if (observe) await observe(v, pins);
  return {id, x:v.x, y:v.y, pins, supplier_part:v.properties['Supplier Part'] ?? null,
    supplier:v.properties.Supplier ?? null, subPart:v.subPartName ?? null};
}
async function encode(file) {
  check(file && file.size > 0 && file.size <= 16*1024*1024,"invalid export size");
  return await new Promise((resolve,reject)=>{
    const reader = new FileReader();
    reader.onload=()=>resolve(String(reader.result).split(",")[1]);
    reader.onerror=()=>reject(Error("cannot read export"));
    reader.readAsDataURL(file);
  });
}
function nets(text) {
  check(text.startsWith("!PADS-") && text.includes("*END*"), "invalid PADS netlist");
  const result = Object.create(null);
  let current;
  for (const row of text.split(/\r?\n/)) {
    const line = row.trim();
    if (line.startsWith("*SIGNAL* ")) {
      const name = line.slice(9).trim();
      check(name && !result[name],"duplicate or missing net");
      current = result[name] = [];
    } else if(line.startsWith("*")) current = undefined;
    else if (current && line) current.push(...line.split(/\s+/));
  }
  for (const pins of Object.values(result)) pins.sort();
  return result;
}
// A part can be drawn as several symbols: the two halves of an LM358 share the designator and the
// symbol and differ in the unit. Such a part is its first unit with the pins of all of them, and
// `units` says where each one stands.
function joined(ref, drawn) {
  if (drawn.length === 1) return drawn[0].row;
  const symbol = drawn[0].symbol, names = drawn.map(d => d.row.subPart);
  check(symbol && drawn.every(d => d.symbol === symbol), "different parts are all called "+ref);
  check(names.every(Boolean) && new Set(names).size === names.length, "more than one part is called "+ref);
  const rows = drawn.map(d => d.row)
    .sort((a, b) => a.subPart.localeCompare(b.subPart, "en", {numeric:true}));
  const pins = new Map();
  for (const pin of rows.flatMap(row => row.pins)) {
    if (!pins.has(pin.pinNumber)) pins.set(pin.pinNumber, pin); // a supply pin may be on every unit
  }
  // Each unit has properties of its own; the editor's BOM takes the part number of the first.
  return {...rows[0], pins:[...pins.values()], units:rows.map(({id, x, y, subPart, supplier_part, pins}) =>
    ({id, x, y, subPart, supplier_part, pins:pins.map(p => p.pinNumber)}))};
}
async function schematic() {
  await openDoc(target.page);
  const parts = Object.create(null), singleUnits = Object.create(null), drawn = new Map();
  const symbols = new Map(); // scope to this read, not even the next read in the same session
  for (const v of await eda.sch_PrimitiveComponent.getAll("part")) {
    const ref = v.getState_Designator();
    check(ref, "a part has no designator");
    const symbol = {uuid:v.getState_Symbol()?.uuid, libraryUuid:"project"};
    const row = await part(v.getState_PrimitiveId(), symbol, async (source, pins) => {
      check(source.designator === ref, "source and canvas designators differ");
      const unit = await singleUnit(v, source, pins, symbols);
      if (unit) singleUnits[ref] = unit;
    });
    drawn.set(ref, [...drawn.get(ref) ?? [], {row, symbol:v.getState_Symbol()?.uuid}]);
  }
  for (const [ref, units] of drawn) parts[ref] = joined(ref, units);
  const wires = Object.create(null);
  for (const w of await eda.sch_PrimitiveWire.getAll()) {
    wires[w.getState_PrimitiveId()] = {line:w.getState_Line(),net:w.getState_Net()};
  }
  // The netlist is the whole schematic's, also on a page without parts: the other pages have nets.
  const file = await eda.sch_ManufactureData.getNetlistFile("design","PADS");
  check(file, "missing netlist");
  return {parts,wires,singleUnits,nets:nets(await file.text())};
}
function roundPcbValue(n) {
  check(Number.isFinite(n), "invalid PCB measurement");
  return Number(n.toFixed(6));
}
async function pcb() {
  await openDoc(target.pcb);
  const placements=Object.create(null);
  for (const c of await eda.pcb_PrimitiveComponent.getAll()) {
    const ref=c.getState_Designator();
    check(ref && !placements[ref],"invalid PCB reference");
    const id=c.getState_PrimitiveId();
    check(id,"missing PCB primitive ID");
    placements[ref]={id,x:roundPcbValue(c.getState_X()),y:roundPcbValue(c.getState_Y()),rotation:roundPcbValue(c.getState_Rotation()),layer:c.getState_Layer()};
  }
  const vias=Object.create(null);
  for (const v of await eda.pcb_PrimitiveVia.getAll()) {
    vias[v.getState_PrimitiveId()]={x:roundPcbValue(v.getState_X()),y:roundPcbValue(v.getState_Y()),hole:roundPcbValue(v.getState_HoleDiameter())};
  }
  const file=Object.keys(placements).length ? await eda.pcb_ManufactureData.getNetlistFile("design","PADS") : null;
  check(file || !Object.keys(placements).length, "missing PCB netlist");
  return {placements,vias,pcbNets:file ? nets(await file.text()) : Object.create(null)};
}
check((await eda.dmt_Project.getCurrentProjectInfo())?.uuid===projectId, "project changed");
