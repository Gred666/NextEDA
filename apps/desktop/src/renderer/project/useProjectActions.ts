import { useState } from "react";
import type { BoardPlugin, ExportStatus } from "../../shared/agent-protocol";

/** 打开工程文件的按钮上写什么；没有插件认得工程文件时没有这个按钮 */
export function openLabel(plugins: readonly BoardPlugin[] | undefined): string | null {
  const editors = new Set(plugins?.flatMap((p) => p.projectFiles ?? []).map((kind) => kind.openWith));
  if (editors.size === 0) return null;
  return editors.size === 1 ? `用${[...editors][0]}打开` : "打开工程文件";
}

/** 项目上那几个要先问一句或会失败的动作：项目菜单和图上方的两个按钮用同一套状态和对话框 */
export function useProjectActions(exportStatus: ExportStatus | null) {
  const [trustAsked, setTrustAsked] = useState(false);
  const [picking, setPicking] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);
  const exportBundle = async () => {
    setExporting(true);
    setExportError(null);
    try {
      const r = await window.nexteda.project.exportBundle();
      if (!r.started && r.reason) setExportError(r.reason);
    } catch (e) {
      setExportError(e instanceof Error ? e.message : String(e));
    } finally {
      setExporting(false);
    }
  };
  return {
    trustAsked,
    setTrustAsked,
    picking,
    setPicking,
    exportBundle,
    exportBusy: exporting || exportStatus?.state === "running",
    exportError,
    exportStatus,
  };
}

export type ProjectActions = ReturnType<typeof useProjectActions>;
