// 开发态预览的入口：只在 electron-vite dev 构建里由 main.tsx 动态引入，生产包里没有。
// 地址带 #preview=<名字> 时整窗显示对应模块的样例（核验面板 #63，EDA 能力页 #101，图标样张 #115），否则照常显示应用。
import { type ReactNode, useSyncExternalStore } from "react";
import { capabilityPreview } from "./capability/Preview";
import { iconPreview } from "./icon/Preview";
import { verificationPreview } from "./verification/Preview";

const subscribe = (onChange: () => void) => {
  window.addEventListener("hashchange", onChange);
  return () => window.removeEventListener("hashchange", onChange);
};

export function DevRoot({ app }: { app: ReactNode }) {
  const hash = useSyncExternalStore(subscribe, () => location.hash);
  const name = /^#preview=(\w+)$/.exec(hash)?.[1];
  if (!name) return app;
  return capabilityPreview(name) ?? verificationPreview(name) ?? iconPreview(name) ?? app;
}
