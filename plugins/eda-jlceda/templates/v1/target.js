const args = __NEXTEDA_ARGS__;
const editorVer = eda.sys_Environment.getEditorCurrentVersion();
if (typeof args.expectedVersion !== "string" || !args.expectedVersion ||
    (editorVer !== args.expectedVersion && editorVer !== args.expectedBuild) ||
    !eda.sys_Environment.isHalfOfflineMode()) {
  throw Error("editor build or mode changed");
}
if (!await eda.dmt_Project.waitForReady(undefined,4000)) {
  let id = args.projectId;
  if (!id) {
    const ids = await eda.dmt_Project.getAllProjectsUuid();
    if (ids?.length > 2000) throw Error("project lookup exceeds 2000 entries");
    if (!ids) return {pending:true};
    const found=[];
    for (const uuid of ids) {
      const entry=await eda.dmt_Project.getProjectInfo(uuid);
      if (entry?.friendlyName?.toLowerCase()===args.name.toLowerCase()) found.push(uuid);
    }
    if (found.length !== 1) return {pending:true};
    id=found[0];
  }
  if (!await eda.dmt_Project.openProject(id) || !await eda.dmt_Project.waitForReady(id,5000)) return {pending:true};
}
const project = await eda.dmt_Project.getCurrentProjectInfo();
const schematics = await eda.dmt_Schematic.getAllSchematicsInfo();
const boards = await eda.dmt_Pcb.getAllPcbsInfo();
if (!project?.uuid || !schematics?.length || !boards?.length) return {pending:true};
if (project?.friendlyName?.toLowerCase() !== args.name.toLowerCase()) throw Error("wrong project or project tree unavailable");
const matches = schematics?.filter(s => s.parentBoardName && (!args.board || s.parentBoardName === args.board));
if (matches?.length !== 1) throw Error("select a unique board: "+schematics.map(s=>s.parentBoardName).filter(Boolean).join(", "));
const sch = matches[0];
const named = sch.page?.filter(p => !args.page || p.name === args.page) ?? [];
const pages = args.firstPage ? named.slice(0,1) : named;
if (pages.length !== 1) throw Error("select one schematic page: "+(sch.page ?? []).map(p=>p.name).join(", "));
const page = pages[0];
const pcbs = boards.filter(b => b.parentBoardName === sch.parentBoardName);
if (pcbs.length !== 1 || !pcbs[0].uuid || !sch.uuid || !page.uuid) throw Error("missing or ambiguous board documents");
return {projectId:project.uuid, schematicName:sch.name, pageName:page.name, board:sch.parentBoardName,
  schematic:sch.uuid, page:page.uuid, pcb:pcbs[0].uuid};
