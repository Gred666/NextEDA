const name = __NEXTEDA_ARGS__.name;
if (!eda.sys_Environment.isHalfOfflineMode()) throw Error("expected local project mode");
const id = await eda.dmt_Project.createProject(name, name);
if (!id || !await eda.dmt_Project.openProject(id) || !await eda.dmt_Project.waitForReady(id, 8000)) {
  throw Error("cannot initialize new project");
}
if ((await eda.dmt_Project.getCurrentProjectInfo())?.uuid !== id) throw Error("wrong project");
let board;
for (let attempt=0; attempt<3; attempt++) {
  const schematics = (await eda.dmt_Schematic.getAllSchematicsInfo())?.filter(s => s.parentBoardName);
  if (schematics?.length === 1) board = schematics[0].parentBoardName;
  if (board) break;
  if (attempt<2) await new Promise(resolve=>eda.sys_Timer.setTimeoutTimer("initial-board",1500,resolve));
}
if (!board || !await eda.dmt_Project.waitForReady(id, 8000)) throw Error("board creation failed");
const p = await eda.sch_SourceDocument.waitForPersistReady({projectId:id,timeoutMs:6000});
if (!p.ok || p.value.notApplicable) throw Error("project persistence failed");
return {id,board};
