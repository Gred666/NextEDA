// 核验面板的开发态样例（#63）：由 DevRoot 在 electron-vite dev 构建里引入，生产包里没有。
// 地址带 #preview=<名字> 时整窗显示对应样例，协议接入前截图靠它。
import type { ReactNode } from "react";
import { TitleBar } from "../shell/TitleBar";
import { BLOCKED, HISTORICAL, PASSED } from "./fixtures";
import type { PanelView } from "./model";
import { VerificationPanel } from "./Panel";

export const VIEWS: Record<string, PanelView> = {
  blocked: { kind: "ready", report: BLOCKED },
  passed: { kind: "ready", report: PASSED },
  historical: { kind: "ready", report: HISTORICAL },
  baseline: {
    kind: "ready",
    report: {
      ...BLOCKED,
      findings: BLOCKED.findings.map((f, i) => {
        // 「变好」各配一条失败和一条通过，两种说法都看得到
        const baseline = (["new", "improved", "worsened", "absent", "improved", "unchanged"] as const)[i];
        return baseline ? { ...f, baseline } : f;
      }),
    },
  },
  mismatch: { kind: "ready", report: { ...BLOCKED, gate: { ...BLOCKED.gate, verdict: "pass" } } },
  computing: { kind: "unavailable", reason: "computing" },
  reclaiming: { kind: "unavailable", reason: "reclaiming" },
  noProject: { kind: "unavailable", reason: "noProject" },
  coreError: { kind: "unavailable", reason: "coreError", message: "规则包 power 加载失败：版本不匹配" },
  notWired: { kind: "error", cause: "notWired", detail: "桌面不支持 verification/report" },
  connection: { kind: "error", cause: "connection", detail: "核心启动失败：spawn nexteda-core ENOENT" },
};

export function verificationPreview(name: string): ReactNode {
  const view = VIEWS[name];
  if (!view) return null;
  // 窗口没有系统标题栏，样例也要有顶栏才拖得动、才给窗口按钮让位
  return (
    <div style={{ height: "100vh", display: "flex", flexDirection: "column" }}>
      <TitleBar />
      <div style={{ flex: "1 1 auto", minHeight: 0, overflowY: "auto" }}>
        <VerificationPanel view={view} nav={{ onRetry: () => undefined }} />
      </div>
    </div>
  );
}
