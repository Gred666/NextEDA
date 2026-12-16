import type { WorkerState } from "./agent-protocol";
import type { SaveResult, SettingsUpdate, SettingsView } from "./settings";

// 预加载暴露给渲染层的全部接口。渲染层碰不到 Node 和子进程，只能经这里问主进程。
export const APP_INFO_CHANNEL = "app:info";

export interface AppInfo {
  version: string;
  architecture: "v2";
  hostConnected: boolean;
}

export interface AgentBridge {
  /**
   * 请主进程发一个直通 Agent Worker 的 MessagePort。端口以 window 消息送进页面
   * （`data.channel === AGENT_PORT_WINDOW_MESSAGE`，`event.ports[0]`），Worker 重启后会再送一个新的。
   * 先挂好 window 的 message 监听再调用。
   */
  connect(): void;
  /** 重启 Agent Worker；已经在启动或在跑时也会换成新进程 */
  restart(): Promise<void>;
  /** 订阅 Worker 状态；订阅后立刻收到当前状态。返回退订函数 */
  onState(listener: (state: WorkerState) => void): () => void;
}

export interface SettingsBridge {
  /** 设置和每家是否已保存密钥；没有密钥内容 */
  get(): Promise<SettingsView>;
  /** 保存并重启 Agent Worker 让新设置生效 */
  save(update: SettingsUpdate): Promise<SaveResult>;
}

export interface NextedaBridge {
  appInfo(): Promise<AppInfo>;
  agent: AgentBridge;
  settings: SettingsBridge;
}
