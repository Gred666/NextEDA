// 核验面板的开发态样例（#63）：由 DevRoot 在 electron-vite dev 构建里引入，生产包里没有。
// 地址带 #preview=<名字> 时整窗显示对应样例，协议接入前截图靠它。
import type { ReactNode } from "react";
import { BLOCKED, HISTORICAL, PASSED } from "./fixtures";
import type { PanelView } from "./model";
import { VerificationPanel } from "./Panel";

export const VIEWS: Record<string, PanelView> = {
  blocked: { kind: "ready", report: BLOCKED },
  passed: { kind: "ready", report: PASSED },
  historical: { kind: "ready", report: HISTORICAL },
  mismatch: { kind: "ready", report: { ...BLOCKED, gate: { ...BLOCKED.gate, verdict: "pass" } } },
  computing: { kind: "unavailable", reason: "computing", message: "正在核验…" },
  reclaiming: { kind: "unavailable", reason: "reclaiming", message: "交回后重新核验中…" },
  noProject: { kind: "unavailable", reason: "noProject", message: "还没打开工程" },
};

export function verificationPreview(name: string): ReactNode {
  const view = VIEWS[name];
  if (!view) return null;
  return (
    <div style={{ height: "100vh", overflowY: "auto", background: "var(--bg)" }}>
      <VerificationPanel view={view} />
    </div>
  );
}
