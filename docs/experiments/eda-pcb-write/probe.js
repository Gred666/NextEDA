const { manifest, output, prepare } = __CLI__.args;
const editorVersion = eda.sys_Environment.getEditorCurrentVersion();
if (editorVersion !== "4.1.123" || !eda.sys_Environment.isHalfOfflineMode()) {
  throw Error("wrong editor version or mode");
}
const allowedRoots = await eda.sys_FileSystem.getProjectsPaths();
const projectRoot = manifest.slice(0, manifest.lastIndexOf("/"));
const parent = projectRoot.slice(0, projectRoot.lastIndexOf("/")).toLowerCase();
if (!allowedRoots.some(root => root.replaceAll("\\", "/").replace(/\/$/, "").toLowerCase() === parent)) {
  throw Error("fixture is outside the configured project roots");
}
if (!await eda.dmt_Project.waitForReady(manifest, 10000)) {
  return { pending: true };
}
const project = await eda.dmt_Project.getCurrentProjectInfo();
const stem = manifest.split("/").at(-1).slice(0, -6);
if (!project?.uuid || project.friendlyName?.toLowerCase() !== stem.toLowerCase()) {
  throw Error("the active project is not the temporary fixture");
}
const boards = await eda.dmt_Pcb.getAllPcbsInfo();
if (boards.length !== 1) throw Error("expected one PCB in the fixture");
const pcbId = boards[0].uuid;
const tab = await eda.dmt_EditorControl.openDocument(pcbId);
if (!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab, 10000)) {
  throw Error("the fixture PCB did not become ready");
}
const components = await eda.pcb_PrimitiveComponent.getAll();
const parts = components.map(part => part.getState_Designator()).sort();
if (parts.join(",") !== "R1,R2") throw Error("expected the R1/R2 fixture");
const linkedPads = [];
for (const part of components) {
  for (const pad of await part.getAllPins()) {
    if (pad.getState_Net() === "M0_LINK") {
      linkedPads.push({
        component: part.getState_Designator(),
        number: String(pad.getState_PadNumber()),
        id: pad.getState_PrimitiveId(),
        x: pad.getState_X(),
        y: pad.getState_Y(),
      });
    }
  }
}
linkedPads.sort((a, b) => a.component.localeCompare(b.component));
const outlineLayer = 11;
const getOutlines = async () => (await eda.pcb_PrimitivePolyline.getAll(undefined, outlineLayer))
  .map(line => ({ id: line.getState_PrimitiveId(), path: line.getState_Polygon().getSource() }));
let outlines = await getOutlines();
let withoutOutline;
let prepared;
if (prepare && outlines.length === 0) {
  if ((await eda.pcb_PrimitiveLine.getAll(undefined, outlineLayer)).length !== 0) {
    throw Error("fixture has a board outline made of separate lines");
  }
  const started = performance.now();
  const file = await eda.pcb_ManufactureData.getDsnFile("nexteda-route");
  withoutOutline = {
    exportMs: performance.now() - started,
    returned: file === undefined ? "undefined" : file === null ? "null" : "File",
    size: file?.size,
  };
  const x = components.map(part => part.getState_X());
  const y = components.map(part => part.getState_Y());
  const marginMil = 100;
  const left = Math.floor(Math.min(...x)) - marginMil;
  const right = Math.ceil(Math.max(...x)) + marginMil;
  const bottom = Math.floor(Math.min(...y)) - marginMil;
  const top = Math.ceil(Math.max(...y)) + marginMil;
  const path = [left, bottom, "L", right, bottom, right, top, left, top, left, bottom];
  const polygon = eda.pcb_MathPolygon.createPolygon(path);
  const start = performance.now();
  const outline = await eda.pcb_PrimitivePolyline.create("", outlineLayer, polygon, 4);
  const id = outline?.getState_PrimitiveId();
  if (!id || !await eda.pcb_Document.save()) {
    throw Error("creating or saving the fixture outline failed");
  }
  outlines = await getOutlines();
  if (!outlines.some(line => line.id === id)) throw Error("fixture outline missing after save");
  prepared = { id, layer: outlineLayer, path, widthMil: 4, durationMs: performance.now() - start };
}
if (outlines.length !== 1) throw Error("expected one closed polyline board outline");
const started = performance.now();
const file = await eda.pcb_ManufactureData.getDsnFile("nexteda-route");
const exportMs = performance.now() - started;
const metadata = file && { name: file.name, size: file.size, type: file.type };
const saved = file?.size ? await eda.sys_FileSystem.saveFileToFileSystem(output, file) : false;
return {
  editorVersion, projectId: project.uuid, pcbId, parts, linkedPads, outlines, withoutOutline, prepared,
  saved, exportMs, file: metadata, returned: file === undefined ? "undefined" : file === null ? "null" : "File",
};
