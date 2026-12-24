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
async function part(id, observe) {
  const ref = {...identity,primitiveId:id};
  const v = inner(await eda.sch_SourcePrimitiveComponent.get(ref));
  const pins = inner(await eda.sch_SourcePin.getGeometry(ref));
  check(v.primitiveId===id && Number.isFinite(v.x) && Number.isFinite(v.y) && pins.length>0, "incomplete component");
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
async function schematic() {
  await openDoc(target.page);
  const parts = Object.create(null), singleUnits = Object.create(null);
  const symbols = new Map(); // scope to this read, not even the next read in the same session
  for (const v of await eda.sch_PrimitiveComponent.getAll("part")) {
    const ref = v.getState_Designator();
    check(ref && !parts[ref],"missing or duplicate designator");
    parts[ref] = await part(v.getState_PrimitiveId(), async (source, pins) => {
      check(source.designator === ref, "source and canvas designators differ");
      const unit = await singleUnit(v, source, pins, symbols);
      if (unit) singleUnits[ref] = unit;
    });
  }
  const wires = Object.create(null);
  for (const w of await eda.sch_PrimitiveWire.getAll()) {
    wires[w.getState_PrimitiveId()] = {line:w.getState_Line(),net:w.getState_Net()};
  }
  const file = Object.keys(parts).length ? await eda.sch_ManufactureData.getNetlistFile("design","PADS") : null;
  check(file || !Object.keys(parts).length, "missing netlist");
  return {parts,wires,singleUnits,nets:file ? nets(await file.text()) : Object.create(null)};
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
