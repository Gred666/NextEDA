// Write a checked layout plan (`layout.rs`). The copy is read back after a reopen, so this only
// confirms each answer. Any error makes the caller put the saved files back.
const {edit} = __NEXTEDA_ARGS__;
await openDoc(target.pcb);
const polygon = source => {
  const made = eda.pcb_MathPolygon.createPolygon(source);
  check(made, "the editor refused an outline");
  return made;
};
if (edit.importSchematic) {
  check(await eda.pcb_Document.importChanges(target.schematic, true), "PCB import failed");
}
if (edit.layerCount) {
  check(await eda.pcb_Layer.setTheNumberOfCopperLayers(edit.layerCount), "cannot change the number of copper layers");
}
// Deleting an unknown ID also answers true; the plan only holds IDs read from this board.
const remove = {
  line:ids => eda.pcb_PrimitiveLine.delete(ids), arc:ids => eda.pcb_PrimitiveArc.delete(ids),
  polyline:ids => eda.pcb_PrimitivePolyline.delete(ids), via:ids => eda.pcb_PrimitiveVia.delete(ids),
  pour:ids => eda.pcb_PrimitivePour.delete(ids), fill:ids => eda.pcb_PrimitiveFill.delete(ids),
  region:ids => eda.pcb_PrimitiveRegion.delete(ids),
};
for (const [kind, ids] of Object.entries(edit.remove)) check(await remove[kind](ids), "cannot delete " + kind);

if (edit.netClasses.length) {
  const {config} = await eda.pcb_Drc.getCurrentRuleConfiguration();
  const kinds = {track:config.Physics.Track, spacing:config.Spacing["Safe Spacing"]};
  const copy = kind => {
    const rule = Object.values(kinds[kind]).find(r => r.isSetDefault);
    check(rule?.unit === "mm", "no default " + kind + " rule in mm");
    return JSON.parse(JSON.stringify(rule));
  };
  for (const {name, track, clearance} of edit.netClasses) {
    if (track) {
      const rule = kinds.track[name] = {...copy("track"), editName:name, isSetDefault:false};
      for (const width of Object.values(rule.form.data)) {
        width.minValue = track.min;
        width.defaultValue = track.preferred;
        width.maxValue = Math.max(width.maxValue, track.preferred);
      }
    }
    if (clearance) {
      const rule = kinds.spacing[name] = {...copy("spacing"), editName:name, isSetDefault:false};
      for (const table of Object.values(rule.tables)) {
        table.content = table.content.map(row => row.map(value => Math.max(value, clearance)));
      }
    }
  }
  check(await eda.pcb_Drc.overwriteCurrentRuleConfiguration(config), "cannot write the design rules");
  const existing = new Set((await eda.pcb_Drc.getAllNetClasses()).map(c => c.name));
  for (const {name, nets} of edit.netClasses) {
    if (existing.has(name)) check(await eda.pcb_Drc.deleteNetClass(name), "cannot replace net class " + name);
    check(await eda.pcb_Drc.createNetClass(name, nets, {r:255, g:153, b:0, alpha:1}), "cannot create net class " + name);
  }
  const rules = await eda.pcb_Drc.getNetRules();
  for (const {name, track, clearance} of edit.netClasses) {
    const row = rules.find(r => r.type === "netClass" && r.name === name);
    check(row, "net class " + name + " was not created");
    for (const entry of [row, ...row.sub]) {
      entry.Track = track ? name : "default";
      entry["Safe Spacing"] = clearance ? name : "default";
    }
  }
  check(await eda.pcb_Drc.overwriteNetRules(rules), "cannot assign the net class rules");
}
if (edit.outline) check(await eda.pcb_PrimitivePolyline.create("", 11, polygon(edit.outline), 10), "no board outline made");
if (edit.parts.length) {
  const placed = new Map((await eda.pcb_PrimitiveComponent.getAll()).map(c => [c.getState_Designator(), c]));
  for (const {designator, ...pose} of edit.parts) {
    check(placed.has(designator), designator + " is not on the PCB");
    check(await eda.pcb_PrimitiveComponent.modify(placed.get(designator), pose), "cannot place " + designator);
  }
}
for (const {layer, rules, name, path} of edit.keepouts) {
  check(await eda.pcb_PrimitiveRegion.create(layer, polygon(path), rules, name, 10), "no keepout made");
}
for (const {net, layer, width, from, to} of edit.tracks) {
  check(await eda.pcb_PrimitiveLine.create(net, layer, ...from, ...to, width), "no track made on " + net);
}
for (const {net, x, y, hole, diameter} of edit.vias) {
  check(await eda.pcb_PrimitiveVia.create(net, x, y, hole, diameter), "no via made on " + net);
}
for (const {net, layer, name, path} of edit.pours) {
  check(await eda.pcb_PrimitivePour.create(net, layer, polygon(path), "solid", false, name), "no pour made on " + net);
}
// Copper poured before this edit would now touch what was moved or added.
if ((await eda.pcb_PrimitivePour.getAll()).length) await eda.pcb_PrimitivePour.rebuildAllCopperRegions();
check(await eda.pcb_Document.save(target.pcb), "PCB save failed");
await persist();
return {written:true};
