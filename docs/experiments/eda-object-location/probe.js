async function getSelection(control) {
  const ids = await control.getAllSelectedPrimitives_PrimitiveId();
  check(Array.isArray(ids), "selection IDs unavailable");
  return ids.slice().sort();
}

async function locate(control, docId, primitiveId) {
  const tab = await eda.dmt_EditorControl.openDocument(docId);
  check(tab && await eda.dmt_EditorControl.waitForDocumentReady(tab, 8000), "location document not ready");
  await control.clearSelected();
  check((await getSelection(control)).length === 0, "cannot clear initial selection");

  const selected = await control.doSelectPrimitives(primitiveId);
  const selectedIds = await getSelection(control);
  const viewport = await eda.dmt_EditorControl.zoomToSelectedPrimitives(tab);

  await control.clearSelected();
  const missing = await control.doSelectPrimitives("nexteda-probe-no-such-primitive");
  const missingIds = await getSelection(control);
  await control.clearSelected();

  return {selected, selectedIds, viewport, missing, missingIds};
}

const sch = await schematic();
const schematicObjects = Object.fromEntries(Object.entries(sch.parts).map(([ref, part]) => {
  check(part.pins.every(pin => JSON.stringify(pin.bodyBBox) === JSON.stringify(part.pins[0].bodyBBox)),
    "inconsistent schematic body bounds");
  return [ref, {id: part.id, x: part.x, y: part.y, bodyBBox: part.pins[0].bodyBBox,
    pins: part.pins.map(pin => ({id: pin.pinId, number: pin.pinNumber, x: pin.x, y: pin.y}))}];
}));
check(schematicObjects.R1 && schematicObjects.R2, "expected R1 and R2 in schematic");
const schematicLocation = await locate(eda.sch_SelectControl, target.page, schematicObjects.R1.id);

const board = await pcb();
const pcbObjects = Object.create(null);
for (const part of await eda.pcb_PrimitiveComponent.getAll()) {
  const ref = part.getState_Designator();
  const id = part.getState_PrimitiveId();
  check(ref && id && board.placements[ref] && !pcbObjects[ref], "missing or duplicate PCB identity");
  pcbObjects[ref] = {id, ...board.placements[ref]};
}
check(pcbObjects.R1 && pcbObjects.R2, "expected R1 and R2 in PCB");
const pcbLocation = await locate(eda.pcb_SelectControl, target.pcb, pcbObjects.R1.id);

return {
  snapshot: {projectId, schematicPage: target.page, pcbPage: target.pcb, schematicObjects,
    wires: sch.wires, pcbObjects, schematicNets: sch.nets, pcbNets: board.pcbNets},
  locations: {schematic: schematicLocation, pcb: pcbLocation},
};
