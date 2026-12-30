// What a tool result asks this page to show. No DOM here, so Node can test it.
const NOTHING_YET = "先完成 PCB 并导出 3D 模型，这里会直接显示。";

/** Texts of a failed tool call (MCP `CallToolResult`). */
const toolError = (result) =>
  (Array.isArray(result.content) ? result.content : [])
    .filter((c) => c?.type === "text" && typeof c.text === "string")
    .map((c) => c.text)
    .join("\n");

const fileName = (link) => String(link.name ?? link.uri ?? "").split("/").pop().toLowerCase();

/**
 * What a tool result (MCP `CallToolResult`) brings: `null` when it is not about this page, so what
 * is on screen stays. The files are only linked; the page reads them with `resources/read`.
 */
export function readScene(result) {
  if (!result || typeof result !== "object") return null;
  if (result.isError === true) return { kind: "error", text: toolError(result) || "导出 3D 文件失败。" };
  const links = (Array.isArray(result.content) ? result.content : []).filter((c) => c?.type === "resource_link" && typeof c.uri === "string");
  const obj = links.find((link) => link.mimeType === "model/obj");
  if (!obj) return null;
  // The materials that go with it have its name; a run may hold several models.
  const stem = fileName(obj).replace(/\.obj$/, "");
  const materials = links.filter((link) => link.mimeType === "model/mtl");
  const mtl = materials.find((link) => fileName(link) === `${stem}.mtl`) ?? (materials.length === 1 ? materials[0] : undefined);
  return { kind: "model", obj: obj.uri, mtl: mtl?.uri };
}

export { NOTHING_YET };

/** How far back the camera has to stand to see a ball of this radius, in a wide pane or a narrow one. */
export function viewDistance(radius, fovDegrees, aspect) {
  const vertical = (fovDegrees * Math.PI) / 360;
  const horizontal = Math.atan(Math.tan(vertical) * aspect);
  return radius / Math.sin(Math.min(vertical, horizontal));
}
