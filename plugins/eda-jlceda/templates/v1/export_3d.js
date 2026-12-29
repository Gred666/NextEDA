// Export 3D OBJ+MTL model via official BETA API `PCB_ManufactureData.get3DFile`.
const fmt = __NEXTEDA_ARGS__.format || "obj";
check(fmt === "obj", `unsupported 3D export format "${fmt}": only "obj" is supported`);
check(target.pcb, "project has no PCB document to export 3D");
await openDoc(target.pcb);
const comps = (await eda.pcb_PrimitiveComponent.getAll()) ?? [];
const lines = (await eda.pcb_PrimitiveLine.getAll()) ?? [];
check(comps.length > 0 || lines.length > 0, "PCB has no board outline or components to export 3D");

const started = Date.now();
let file;
try {
  file = await eda.pcb_ManufactureData.get3DFile(
    "board",
    fmt,
    ["Component Model", "Via", "Silkscreen", "Wire In Signal Layer"],
    "Outfit",
    true,
  );
} catch (e) {
  throw Error(`BETA API PCB_ManufactureData.get3DFile failed: ${e?.message ?? e}`);
}
const durationMs = Date.now() - started;
check(
  file && file.size > 0,
  "BETA API PCB_ManufactureData.get3DFile returned no file (empty PCB or unsupported board)",
);
check(file.size <= 32 * 1024 * 1024, "exported 3D file exceeds 32 MiB limit");
const base64 = await new Promise((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => {
    const text = String(reader.result || "");
    const idx = text.indexOf(",");
    if (idx < 0) reject(Error("invalid data URL for 3D export"));
    else resolve(text.slice(idx + 1));
  };
  reader.onerror = () => reject(Error("cannot read exported 3D file"));
  reader.readAsDataURL(file);
});
return { format: fmt, name: String(file.name || ""), size: file.size, durationMs, base64 };
