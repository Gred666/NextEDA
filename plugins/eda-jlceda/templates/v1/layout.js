// The rest of what a layout edit is checked against. `shapes` and `ratlines` come from
// geometry.js and ratlines.js, which run before this in the same script (`arrange.rs`).
const classes = Object.create(null);
for (const {type, name, sub, Track:track, "Safe Spacing":spacing} of await eda.pcb_Drc.getNetRules()) {
  if (type === "netClass") classes[name] = {nets:sub.map(n => n.name).sort(), track, spacing,
    uniform:sub.every(n => n.Track === track && n["Safe Spacing"] === spacing)};
}
const {config} = await eda.pcb_Drc.getCurrentRuleConfiguration();
const found = await eda.pcb_Drc.checkDetailed({includeGroups:false});
check(Array.isArray(found?.violations) && found.totalCount === found.violations.length
  && ["passed","failed"].includes(found.state) && !found.failedItems, "incomplete DRC");
const drc = found.violations.map(v => ({rule:v.ruleName, error:v.errorType, layers:v.layerIds,
  position:v.obj1 ? v.position : null, ids:[v.obj1 || null, v.obj2 || null],
  types:[v.obj1Type || null, v.obj2Type || null], distance:v.minDistance ?? null, required:v.clearance ?? null}));
await openDoc(target.page);
const pageParts = Object.create(null);
for (const part of await eda.sch_PrimitiveComponent.getAll("part")) {
  pageParts[part.getState_Designator()] = part.getState_AddIntoPcb() !== false;
}
return {...shapes, layout:{classes, trackRules:config.Physics.Track, spacingRules:config.Spacing["Safe Spacing"],
  pageParts, ratlines, drc}};
