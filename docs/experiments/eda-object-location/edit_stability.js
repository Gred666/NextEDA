const {step} = __CLI__.args;
const sch = await schematic();
let edited = null;
if (step === "renumber") {
  check(sch.parts.R1 && sch.parts.R2 && !sch.parts.R17, "expected original resistor references");
  edited = inner(await eda.sch_SourcePrimitiveComponent.update({
    ...identity, primitiveId: sch.parts.R1.id, designator: "R17",
  }));
} else if (step === "rename_net") {
  const wires = Object.entries(sch.wires).filter(([, wire]) => wire.net === "M0_LINK");
  check(wires.length === 1, "expected one original wire");
  const wire = await eda.sch_PrimitiveWire.modify(wires[0][0], {net: "RENAMED_LINK"});
  check(wire, "wire net modification failed");
  edited = {id: wire.getState_PrimitiveId(), net: wire.getState_Net()};
} else if (step === "move_symbol") {
  check(sch.parts.R17, "expected renumbered symbol");
  const {id, x, y} = sch.parts.R17;
  edited = inner(await eda.sch_SourcePrimitiveComponent.update({
    ...identity, primitiveId: id, x: x - 10, y: y + 10,
  }));
}

if (edited !== null) {
  await persist();
  await openDoc(target.page);
  check(await eda.sch_Document.save(), "schematic save failed");
  await persist();
}

const schematicAfter = edited === null ? sch : await schematic();
if (step === "renumber") {
  check(!schematicAfter.parts.R1 && schematicAfter.parts.R17 &&
    schematicAfter.nets.M0_LINK?.join() === "R17.2,R2.1", "renumber readback mismatch");
} else if (step === "rename_net") {
  check(!schematicAfter.nets.M0_LINK &&
    schematicAfter.nets.RENAMED_LINK?.join() === "R17.2,R2.1", "net rename readback mismatch");
} else if (step === "move_symbol") {
  check(schematicAfter.parts.R17?.x === sch.parts.R17.x - 10 &&
    schematicAfter.parts.R17?.y === sch.parts.R17.y + 10, "symbol move readback mismatch");
}

let board = await pcb();
if (step === "move_footprint") {
  check(board.placements.R1 && board.placements.R2, "expected PCB resistor references");
  const {id, x, y} = board.placements.R1;
  const options = {x: x + 10, y: y + 20, rotation: 37.5, layer: 2};
  const part = await eda.pcb_PrimitiveComponent.modify(id, options);
  check(part, "footprint modification failed");
  edited = {id: part.getState_PrimitiveId(), options};
  check(await eda.pcb_Document.save(), "PCB save failed");
  await persist();
  board = await pcb();
  const readback = board.placements.R1;
  check(readback?.x === roundPcbValue(options.x) && readback?.y === roundPcbValue(options.y) &&
    readback?.rotation === options.rotation && readback?.layer === options.layer,
    "footprint move readback mismatch");
}

const pads = Object.fromEntries((await eda.pcb_PrimitiveComponent.getAll()).map(part => [
  part.getState_Designator(),
  Object.fromEntries(part.getState_Pads().map(pad => [pad.padNumber, pad.primitiveId])),
]));
return {step, edited, snapshot: {projectId, page: target.page, pcb: target.pcb,
  schematic: schematicAfter, board, pads}};
