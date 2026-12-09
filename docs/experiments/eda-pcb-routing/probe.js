const { manifest, phase, lineId } = __CLI__.args;
const net = "M0_LINK", top = 1, outlineLayer = 11, through = 0;
const editorVersion = eda.sys_Environment.getEditorCurrentVersion();
function requireProbe(condition, message) {
  if (!condition) throw Error(message);
}
requireProbe(editorVersion === "4.1.123" && eda.sys_Environment.isHalfOfflineMode(),
  "wrong editor version or mode");
const parent = manifest.split("/").slice(0, -2).join("/").toLowerCase();
const roots = await eda.sys_FileSystem.getProjectsPaths();
requireProbe(roots.some(root => root.replaceAll("\\", "/").replace(/\/$/, "").toLowerCase() === parent),
  "fixture outside configured project roots");
if (!await eda.dmt_Project.waitForReady(manifest, 8000)) return { pending: true };
const project = await eda.dmt_Project.getCurrentProjectInfo();
const name = manifest.split("/").at(-1).slice(0, -6);
requireProbe(project?.uuid && project.friendlyName?.toLowerCase() === name.toLowerCase(),
  "wrong active project");

async function open(uuid) {
  const tab = await eda.dmt_EditorControl.openDocument(uuid);
  requireProbe(tab && await eda.dmt_EditorControl.waitForDocumentReady(tab, 10000), "document not ready");
}
const schematics = await eda.dmt_Schematic.getAllSchematicsInfo();
const pcbs = await eda.dmt_Pcb.getAllPcbsInfo();
requireProbe(schematics.length === 1 && schematics[0].page?.length === 1 && pcbs.length === 1
  && schematics[0].parentBoardName && schematics[0].parentBoardName === pcbs[0].parentBoardName,
  "expected one single-page board");
await open(schematics[0].page[0].uuid);
requireProbe((await eda.sch_Document.waitForAllDocsConsistent({timeoutMs: 8000})).ok, "schematic not consistent");
const schematic = await eda.sch_ManufactureData.getNetlistFile("routing", "PADS");
await open(pcbs[0].uuid);

const components = await eda.pcb_PrimitiveComponent.getAll();
const pads = [];
for (const component of components) {
  for (const pad of await component.getAllPins()) {
    pads.push({
      pin: component.getState_Designator() + "." + pad.getState_PadNumber(),
      id: pad.getState_PrimitiveId(), net: pad.getState_Net(), layer: pad.getState_Layer(),
      x: pad.getState_X(), y: pad.getState_Y(),
    });
  }
}
pads.sort((a, b) => a.pin.localeCompare(b.pin));
const links = pads.filter(pad => pad.net === net);
requireProbe(components.length === 2 && pads.map(pad => pad.pin).join() === "R1.1,R1.2,R2.1,R2.2"
  && links.map(pad => pad.pin).join() === "R1.2,R2.1"
  && pads.every(pad => pad.id && pad.layer === top && [pad.x,pad.y].every(Number.isFinite)),
  "unexpected dual-resistor fixture pad geometry");

function lineState(line) {
  return {
    id: line.getState_PrimitiveId(), net: line.getState_Net(), layer: line.getState_Layer(),
    start: [line.getState_StartX(), line.getState_StartY()], end: [line.getState_EndX(), line.getState_EndY()],
    widthMil: line.getState_LineWidth(), locked: line.getState_PrimitiveLock(),
  };
}
function viaState(via) {
  return {
    id: via.getState_PrimitiveId(), net: via.getState_Net(), center: [via.getState_X(), via.getState_Y()],
    holeMil: via.getState_HoleDiameter(), diameterMil: via.getState_Diameter(),
    type: via.getState_ViaType(), blindRule: via.getState_DesignRuleBlindViaName(), locked: via.getState_PrimitiveLock(),
  };
}
const timingsMs = {};
async function timed(label, action) {
  const start = performance.now();
  const result = await action();
  timingsMs[label] = performance.now() - start;
  return result;
}
function drc() {
  return eda.pcb_Drc.checkDetailed({includeGroups: false});
}

let input, created, baseline, fault;
if (phase === "write") {
  requireProbe((await eda.pcb_PrimitiveLine.getAll(undefined, top)).length === 0
    && (await eda.pcb_PrimitiveVia.getAll()).length === 0
    && (await eda.pcb_PrimitivePolyline.getAll(undefined, outlineLayer)).length === 0,
    "expected a fixture without top tracks, vias or a polyline outline");
  const marginMil = 100;
  const left = Math.floor(Math.min(...pads.map(pad => pad.x))) - marginMil;
  const right = Math.ceil(Math.max(...pads.map(pad => pad.x))) + marginMil;
  const bottom = Math.floor(Math.min(...pads.map(pad => pad.y))) - marginMil;
  const upper = Math.ceil(Math.max(...pads.map(pad => pad.y))) + marginMil;
  const outline = eda.pcb_MathPolygon.createPolygon([left, bottom, "L", right, bottom, right, upper, left, upper, left, bottom]);
  requireProbe((await eda.pcb_PrimitivePolyline.create("", outlineLayer, outline, 4))?.getState_PrimitiveId(),
    "could not create outline");
  baseline = await timed("baselineDrc", drc);

  const [from, to] = links.map(({x, y}) => [x, y]);
  const center = from.map((coordinate, index) => Math.round((coordinate + to[index]) * 5) / 10);
  const widthMil = 10, holeMil = 12, diameterMil = 24;
  input = {net, layer: top, from, center, to, widthMil, holeMil, diameterMil, type: through, locked: true};
  const via = await timed("createVia", () =>
    eda.pcb_PrimitiveVia.create(net, ...center, holeMil, diameterMil, through, null, null, true));
  const first = await timed("createFirstLine", () =>
    eda.pcb_PrimitiveLine.create(net, top, ...from, ...center, widthMil, true));
  const second = await timed("createSecondLine", () =>
    eda.pcb_PrimitiveLine.create(net, top, ...center, ...to, widthMil, true));
  requireProbe(via?.getState_PrimitiveId() && first?.getState_PrimitiveId() && second?.getState_PrimitiveId(),
    "create did not return all routing primitives");
  created = {via: viaState(via), lines: [lineState(first), lineState(second)]};
  requireProbe(await timed("save", () => eda.pcb_Document.save()), "PCB save failed");
} else if (phase === "width") {
  const assignment = (await eda.pcb_Drc.getNetRules()).find(rule => rule.name === net);
  const {config} = await eda.pcb_Drc.getCurrentRuleConfiguration();
  const tracks = Object.values(config.Physics.Track);
  const rule = tracks.find(rule => assignment?.Track === "default" ? rule.isSetDefault : rule.editName === assignment?.Track);
  const minMm = rule?.form?.data?.[top]?.minValue;
  requireProbe(rule?.unit === "mm" && Number.isFinite(minMm) && minMm > 0, "missing active track width rule");
  const mmPerMil = 0.0254;
  const halfMinMil = minMm / mmPerMil / 2;
  const widthMil = Math.floor(halfMinMil * 10) / 10;
  const current = await eda.pcb_PrimitiveLine.get(lineId);
  requireProbe(current && current.getState_Net() === net && current.getState_Layer() === top
    && current.getState_LineWidth() * mmPerMil >= minMm && widthMil > 0, "wrong target for width fault");
  const modified = await timed("modifyWidth", () => eda.pcb_PrimitiveLine.modify(lineId, {lineWidth: widthMil}));
  requireProbe(modified?.getState_PrimitiveId() === lineId, "width modification failed");
  fault = {lineId, ruleName: rule.editName, minMm, widthMil};
} else {
  requireProbe(phase === "reopen", "unknown probe phase");
}

const lines = (await eda.pcb_PrimitiveLine.getAll(undefined, top)).map(lineState);
const vias = (await eda.pcb_PrimitiveVia.getAll()).map(viaState);
const pcb = await eda.pcb_ManufactureData.getNetlistFile("routing", "PADS");
requireProbe(schematic?.size && pcb?.size, "empty PADS netlist");
return {
  editorVersion, projectId: project.uuid, pcbId: pcbs[0].uuid, pads, input, created, lines, vias,
  schematicNetlist: await schematic.text(), pcbNetlist: await pcb.text(), baseline,
  drc: await timed("drc", drc), fault, timingsMs,
};
