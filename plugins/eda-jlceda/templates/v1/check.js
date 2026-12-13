await openDoc(target.page);
const erc=await eda.sch_Drc.check(true,false,true);
check(Array.isArray(erc),"missing ERC details");
await openDoc(target.pcb);
const stack=await eda.pcb_Layer.getStackup();
check(stack?.unit==="mil" && stack.layers?.length && stack.totalThickness>0,"missing stackup");
const drc=await eda.pcb_Drc.checkDetailed({includeGroups:false});
check(Array.isArray(drc?.violations) && drc.totalCount===drc.violations.length && typeof drc.state==="string", "incomplete DRC");
for (const v of drc.violations) {
  check(v.obj1 && v.ruleName && Number.isFinite(v.position?.x) && Number.isFinite(v.position?.y),"insufficient DRC position or identity");
}
return {erc,stack,drc};
