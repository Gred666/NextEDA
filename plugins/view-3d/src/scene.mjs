// What a message from the desktop asks this page to show. No DOM here, so Node can test it.
const NOTHING_YET = "先完成 PCB 并导出 3D 模型，这里会直接显示。";

/** Texts of a failed tool call (MCP `CallToolResult`). */
const toolError = (result) =>
  (Array.isArray(result.content) ? result.content : [])
    .filter((c) => c?.type === "text" && typeof c.text === "string")
    .map((c) => c.text)
    .join("\n");

/**
 * `null`: not about this page, leave what is on screen alone. That covers a successful
 * `jlceda_export_3d`: it names files, which only the desktop can read and send as `nexteda/scene`.
 */
export function readScene(params) {
  if (!params || typeof params !== "object") return null;
  if (params.isError === true) return { kind: "error", text: toolError(params) || "导出 3D 文件失败。" };
  const scene = params.structuredContent ?? params;
  if (!scene || typeof scene !== "object") return null;
  // Before the model: a failed export has none, and its reason must not read as "nothing exported yet".
  if (scene.status === "error") return { kind: "error", text: scene.errorMessage || "导出或读取 3D 文件失败。" };
  if (scene.status === "empty") return { kind: "empty", text: scene.message || NOTHING_YET };
  if (typeof scene.objText !== "string") return null;
  return { kind: "model", objText: scene.objText, mtlText: scene.mtlText };
}

export { NOTHING_YET };

/** How far back the camera has to stand to see a ball of this radius, in a wide pane or a narrow one. */
export function viewDistance(radius, fovDegrees, aspect) {
  const vertical = (fovDegrees * Math.PI) / 360;
  const horizontal = Math.atan(Math.tan(vertical) * aspect);
  return radius / Math.sin(Math.min(vertical, horizontal));
}
