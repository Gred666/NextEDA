import { useState } from "react";
import type { ExportStatus } from "../../shared/agent-protocol";

/** 项目上那几个要先问一句或会失败的动作：项目菜单和图上方的两个按钮用同一套状态和对话框 */
export function useProjectActions(exportStatus: ExportStatus | null) {
  const [trustAsked, setTrustAsked] = useState(false);
  const [openInEda, setOpenInEda] = useState(false);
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
    openInEda,
    setOpenInEda,
    exportBundle,
    exportBusy: exporting || exportStatus?.state === "running",
    exportError,
    exportStatus,
  };
}

export type ProjectActions = ReturnType<typeof useProjectActions>;
