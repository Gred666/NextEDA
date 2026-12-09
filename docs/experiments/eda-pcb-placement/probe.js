const { manifest, move } = __CLI__.args;
const folder = manifest.slice(0, manifest.lastIndexOf("/"));
const stem = folder.split("/").at(-1);
const roots = await eda.sys_FileSystem.getProjectsPaths();
const parent = folder.slice(0, folder.lastIndexOf("/")).toLowerCase();
const editorVersion = eda.sys_Environment.getEditorCurrentVersion();
if (editorVersion !== "4.1.123" || !eda.sys_Environment.isHalfOfflineMode() ||
    !stem.startsWith("nexteda-pcb-placement-") || manifest !== `${folder}/${stem}.eprj3` ||
    !roots.some(root => root.replaceAll("\\", "/").replace(/\/$/, "").toLowerCase() === parent)) {
  throw Error("unexpected editor build, mode, or fixture path");
}
if (!await eda.dmt_Project.waitForReady(manifest, 8000)) return { pending: true };
const project = await eda.dmt_Project.getCurrentProjectInfo();
const pcbs = await eda.dmt_Pcb.getAllPcbsInfo();
const schematics = await eda.dmt_Schematic.getAllSchematicsInfo();
if (project?.friendlyName?.toLowerCase() !== stem || !project.uuid ||
    pcbs.length !== 1 || schematics.length !== 1 || schematics[0].page?.length !== 1 ||
    !pcbs[0].parentBoardName || pcbs[0].parentBoardName !== schematics[0].parentBoardName) {
  throw Error("expected the temporary fixture with one board and one schematic page");
}
const page = schematics[0].page[0].uuid;
const pcb = pcbs[0].uuid;

async function openDoc(id) {
  const tab = await eda.dmt_EditorControl.openDocument(id);
  if (!tab || !await eda.dmt_EditorControl.waitForDocumentReady(tab, 8000)) {
    throw Error(`document not ready: ${id}`);
  }
}

async function exportFile(name, getter) {
  let started = performance.now();
  const file = await getter();
  const apiMs = performance.now() - started;
  if (!file?.size) throw Error(`empty export: ${name}`);
  started = performance.now();
  const saved = await eda.sys_FileSystem.saveFileToFileSystem(`${folder}/${name}`, file);
  if (!saved) throw Error(`failed to write export: ${name}`);
  return { name, fileName: file.name, bytes: file.size, type: file.type, apiMs,
    fileWriteMs: performance.now() - started, saved };
}

function placement(c) {
  return { ref: c.getState_Designator(), id: c.getState_PrimitiveId(), layer: c.getState_Layer(),
    x: c.getState_X(), y: c.getState_Y(), rotation: c.getState_Rotation() };
}

async function sample(label) {
  const started = performance.now();
  const parts = (await eda.pcb_PrimitiveComponent.getAll()).map(placement)
    .sort((a, b) => a.ref.localeCompare(b.ref));
  const readMs = performance.now() - started;
  if (parts.map(p => p.ref).join(",") !== "R1,R2") throw Error("expected R1 and R2");
  return {
    parts, readMs,
    netlist: await exportFile(`${label}-pcb.asc`,
      () => eda.pcb_ManufactureData.getNetlistFile("placement", "PADS")),
    positions: await exportFile(`${label}-positions.csv`,
      () => eda.pcb_ManufactureData.getPickAndPlaceFile("placement", "csv", "mm")),
  };
}

async function modify(id, options) {
  const started = performance.now();
  const changed = await eda.pcb_PrimitiveComponent.modify(id, options);
  const apiMs = performance.now() - started;
  if (!changed || changed.getState_PrimitiveId() !== id) throw Error(`modify failed: ${id}`);
  return { options, returned: placement(changed), apiMs };
}

const label = move ? "before" : "reopened";
await openDoc(page);
const consistency = await eda.sch_Document.waitForAllDocsConsistent({ timeoutMs: 6000 });
if (!consistency.ok) throw Error(`inconsistent schematic: ${JSON.stringify(consistency)}`);
const schematicNetlist = await exportFile(`${label}-schematic.asc`,
  () => eda.sch_ManufactureData.getNetlistFile("placement", "PADS"));
await openDoc(pcb);
const result = { editorVersion, projectId: project.uuid, page, pcb, consistency, schematicNetlist,
  samples: { [label]: await sample(label) } };
if (move) {
  const [r1, r2] = result.samples.before.parts;
  if (r1.layer !== 1 || r1.rotation !== 0 || r2.layer !== 1 ||
      r1.x === move.x || r1.y === move.y || move.rotation === 0) {
    throw Error("expected two top-side resistors and a nonzero move and rotation for R1");
  }
  result.move = await modify(r1.id, move);
  result.samples.top = await sample("top");
  result.flip = await modify(r1.id, { layer: 2 });
  const started = performance.now();
  const ok = await eda.pcb_Document.save();
  result.save = { ok, apiMs: performance.now() - started };
  if (!ok) throw Error("PCB save failed");
  result.samples.bottom = await sample("bottom");
}
return result;
