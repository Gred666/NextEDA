async function encodeOptional(file) {
  if (!file || !(file.size > 0) || file.size > 32 * 1024 * 1024) return null;
  const data = await new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(",")[1]);
    reader.onerror = () => reject(Error("cannot read rendered file"));
    reader.readAsDataURL(file);
  });
  return { name: String(file.name || ""), size: file.size, base64: data };
}
await schematic();
const schSvg = await eda.sch_ManufactureData.getSvgFile("schematic-svg");
const schPng = await eda.sch_ManufactureData.getPngFile("schematic-png", { width: 2048 });
let pcbPdf = null;
try {
  await pcb();
  pcbPdf = await eda.pcb_ManufactureData.getPdfFile("pcb-pdf");
} catch (_) {
  pcbPdf = null;
}
return {
  schematicSvg: await encodeOptional(schSvg),
  schematicPng: await encodeOptional(schPng),
  pcbPdf: await encodeOptional(pcbPdf),
};
