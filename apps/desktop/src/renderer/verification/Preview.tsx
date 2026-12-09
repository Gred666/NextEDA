// 开发态预览（#63）：只在 electron-vite dev 构建里由 main.tsx 动态引入，生产包里没有。
// 地址带 #preview=<名字> 时整窗显示对应样例的核验面板，否则照常显示应用。协议接入前截图靠它。
import { type ReactNode, useSyncExternalStore } from "react";
import { BLOCKED, HISTORICAL, PASSED } from "./fixtures";
import type { PanelView } from "./model";
import { VerificationPanel } from "./Panel";

const VIEWS: Record<string, PanelView> = {
  blocked: { kind: "ready", report: BLOCKED },
  passed: { kind: "ready", report: PASSED },
  historical: { kind: "ready", report: HISTORICAL },
  mismatch: { kind: "ready", report: { ...BLOCKED, gate: { ...BLOCKED.gate, verdict: "pass" } } },
  computing: { kind: "unavailable", reason: "computing", text: "正在核验…" },
  reclaiming: { kind: "unavailable", reason: "reclaiming", text: "交回后重新核验中…" },
  noProject: { kind: "unavailable", reason: "noProject", text: "还没打开工程" },
};

const subscribe = (onChange: () => void) => {
  window.addEventListener("hashchange", onChange);
  return () => window.removeEventListener("hashchange", onChange);
};

export function DevRoot({ app }: { app: ReactNode }) {
  const hash = useSyncExternalStore(subscribe, () => location.hash);
  const view = VIEWS[/^#preview=(\w+)$/.exec(hash)?.[1] ?? ""];
  if (!view) return app;
  return (
    <div style={{ height: "100vh", overflowY: "auto", background: "var(--bg)" }}>
      <VerificationPanel view={view} />
    </div>
  );
}
