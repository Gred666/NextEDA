async function encode(file) {
  check(file && file.size > 0 && file.size <= 16*1024*1024,"invalid export size");
  return await new Promise((resolve,reject)=>{
    const reader = new FileReader();
    reader.onload=()=>resolve(String(reader.result).split(",")[1]);
    reader.onerror=()=>reject(Error("cannot read export"));
    reader.readAsDataURL(file);
  });
}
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
