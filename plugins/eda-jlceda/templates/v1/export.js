const sch=await schematic();
const netlist=await eda.sch_ManufactureData.getNetlistFile("design","PADS");
check(JSON.stringify(nets(await netlist.text()))===JSON.stringify(sch.nets),"exported networks differ");
// Answers undefined once the PCB is the active document.
const enet=await eda.sch_ManufactureData.getNetlistFile("board","JLCEDA");
const bom=await eda.sch_ManufactureData.getBomFile("design","csv");
const board=await pcb();
const pos=await eda.pcb_ManufactureData.getPickAndPlaceFile("design","csv","mm");
const gerber=await eda.pcb_ManufactureData.getGerberFile("design",false,"mm");
return {design:{...sch,...board},files:{"design.asc":await encode(netlist),"board.enet":await encode(enet),"bom.csv":await encode(bom),
  "positions.csv":await encode(pos),"gerber.zip":await encode(gerber)}};
