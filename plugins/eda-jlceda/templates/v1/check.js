await openDoc(target.page);
const erc=await eda.sch_Drc.check(true,false,true);
check(Array.isArray(erc),"missing ERC details");
await openDoc(target.pcb);
const stack=await eda.pcb_Layer.getStackup();
check(stack?.unit==="mil" && stack.layers?.length && stack.totalThickness>0,"missing stackup");
const drc=await eda.pcb_Drc.checkDetailed({includeGroups:false});
check(Array.isArray(drc?.violations) && drc.totalCount===drc.violations.length
  && ["passed","failed"].includes(drc.state) && !drc.failedItems, "incomplete DRC");
for (const v of drc.violations) {
  check(v.ruleName,"DRC violation without a rule");
  // Violations of the whole board, such as "Import Changes" (the PCB does not match the schematic),
  // name no object. The editor puts them at (0,0), which is not where anything is wrong.
  if (!v.obj1) v.position=null;
  else check(Number.isFinite(v.position?.x) && Number.isFinite(v.position?.y),"insufficient DRC position or identity");
}
return {erc,stack,drc};
