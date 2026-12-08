// 预加载暴露给渲染层的全部接口。渲染层碰不到 Node 和子进程，只能经这里问主进程。
export const CORE_VERSION_CHANNEL = "core:version";

export type CoreVersion = { ok: true; version: string } | { ok: false; reason: string };

export interface NextedaBridge {
  coreVersion(): Promise<CoreVersion>;
}
