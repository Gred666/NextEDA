// 预加载暴露给渲染层的全部接口。渲染层碰不到 Node 和子进程，只能经这里问主进程。
export const APP_INFO_CHANNEL = "app:info";

export interface AppInfo {
  version: string;
  architecture: "v2";
  hostConnected: boolean;
}

export interface NextedaBridge {
  appInfo(): Promise<AppInfo>;
}
