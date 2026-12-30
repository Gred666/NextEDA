// 导出交付包：调宿主的 `workspace_export_bundle`（交付 ZIP，含整个工程和 SHA-256 清单）。
// 输出路径只来自主进程的系统保存对话框（用户亲手选的），不来自渲染进程。
import type { HostToolResult } from "@nexteda/agent-runtime";
import type { ExportStatus } from "../shared/agent-protocol";

export const EXPORT_TOOL = "workspace_export_bundle";
/** 项目大时打包要一会儿；超过这个时间报超时 */
export const EXPORT_TIMEOUT_MS = 10 * 60_000;

export interface ExportHost {
  callTool(
    name: string,
    args: Record<string, unknown>,
    options?: { signal?: AbortSignal; timeoutMs?: number },
  ): Promise<HostToolResult>;
}

const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : 0);

/** 导出并把进度（进行中、完成、失败）一条条报出去；不抛错 */
export async function exportBundle(
  host: ExportHost,
  outputPath: string,
  publish: (status: ExportStatus) => void,
): Promise<void> {
  publish({ state: "running", path: outputPath });
  try {
    const result = await host.callTool(EXPORT_TOOL, { outputPath }, { timeoutMs: EXPORT_TIMEOUT_MS });
    if (result.isError) {
      publish({ state: "failed", path: outputPath, message: result.text.trim() || "没有说明原因" });
      return;
    }
    const report = result.structuredContent ?? {};
    const named = Array.isArray(report.namesLocalFolders)
      ? report.namesLocalFolders.filter((n): n is string => typeof n === "string")
      : [];
    const leftOut = (Array.isArray(report.leftOut) ? report.leftOut : [])
      .map((left: { path?: unknown } | null) => left?.path)
      .filter((path): path is string => typeof path === "string");
    publish({
      state: "done",
      path: typeof report.outputPath === "string" ? report.outputPath : outputPath,
      fileCount: num(report.fileCount),
      totalBytes: num(report.totalBytes),
      ...(typeof report.keyId === "string" ? { keyId: report.keyId } : {}),
      ...(named.length > 0 ? { namesLocalFolders: named } : {}),
      ...(leftOut.length > 0 ? { leftOut } : {}),
    });
  } catch (err) {
    publish({ state: "failed", path: outputPath, message: err instanceof Error ? err.message : String(err) });
  }
}
