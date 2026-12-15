async function encodeOptional(file) {
  if (!file || !(file.size > 0)) return null;
  check(file.size <= 32 * 1024 * 1024, "rendered file exceeds 32 MiB limit");
  const data = await new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const text = String(reader.result || "");
      const idx = text.indexOf(",");
      if (idx < 0) reject(Error("invalid data URL for rendered file"));
      else resolve(text.slice(idx + 1));
    };
    reader.onerror = () => reject(Error("cannot read rendered file"));
    reader.readAsDataURL(file);
  });
  return { name: String(file.name || ""), size: file.size, base64: data };
}
await openDoc(target.page);
const schSvg = await eda.sch_ManufactureData.getSvgFile("schematic-svg");
const schPng = await eda.sch_ManufactureData.getPngFile("schematic-png", { width: 2048 });
// The PCB PDF is optional (a beta API), but say why it is missing rather than drop the error.
let pcbPdf = null;
let pcbPdfError = null;
try {
  await openDoc(target.pcb);
  pcbPdf = await encodeOptional(await eda.pcb_ManufactureData.getPdfFile("pcb-pdf"));
  if (!pcbPdf) pcbPdfError = "PCB PDF export returned no file";
} catch (e) {
  pcbPdfError = String(e?.message ?? e);
}
return {
  schematicSvg: await encodeOptional(schSvg),
  schematicPng: await encodeOptional(schPng),
  pcbPdf,
  pcbPdfError,
};
