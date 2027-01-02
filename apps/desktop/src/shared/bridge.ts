import type { WorkerState } from "./agent-protocol";
import type {
  ExportStart,
  FileOpenResult,
  OpenRecentResult,
  ProjectFilesResult,
  ProjectView,
  RecentProject,
  RecentStatus,
} from "./project";
import type { SaveResult, SettingsUpdate, SettingsView } from "./settings";

// 预加载暴露给渲染层的全部接口。渲染层碰不到 Node 和子进程，只能经这里问主进程。
export const APP_INFO_CHANNEL = "app:info";
export const OPEN_EXTERNAL_CHANNEL = "app:open-external";
export const NOTICES_CHANNEL = "app:notices";
export const PICK_PLUGIN_CHANNEL = "app:pick-plugin";
export const CLOSING_STAKE_CHANNEL = "window:stake";
export const CLOSING_ASK_CHANNEL = "window:ask";
export const CLOSING_HEARD_CHANNEL = "window:heard";
export const CLOSING_AGREE_CHANNEL = "window:agree";

/** 第三方许可声明（`resources/THIRD-PARTY-NOTICES.txt`，安装包里才有） */
export type NoticesResult =
  | { state: "found"; text: string; path: string }
  /** 没有或读不了：`reason` 说明为什么（开发环境、安装不完整等） */
  | { state: "missing"; reason: string };

export interface AppInfo {
  version: string;
  architecture: "v2";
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

export interface ProjectBridge {
  get(): Promise<ProjectView>;
  /** 弹出系统的选文件夹对话框；用户取消返回 null。路径由主进程选，渲染进程不能指定 */
  open(): Promise<ProjectView | null>;
  /** 信任或取消信任当前项目；会重启 Agent Worker */
  setTrusted(trusted: boolean): Promise<ProjectView>;
  close(): Promise<ProjectView>;
  /** 最近打开过的项目，新的在前 */
  recent(): Promise<RecentProject[]>;
  /** 打开列表里的一个。`dir` 必须是记过的；信任仍按目录记，没信任过的照样是只读 */
  openRecent(dir: string): Promise<OpenRecentResult>;
  /** 从列表里移除，并撤掉对它的信任；返回移除后的列表 */
  forget(dir: string): Promise<RecentProject[]>;
  /** 首页上摆的样子：上次画的板子正面，SVG 原文，不可信。没画过是 null */
  boardLook(dir: string): Promise<string | null>;
  /** 记下这个项目现在的状态（只改列表里已有的条目） */
  noteStatus(dir: string, status: RecentStatus): Promise<void>;
  /** 项目里的工程文件，哪些算由插件的清单说（只读列出） */
  files(): Promise<ProjectFilesResult>;
  /** 交给系统打开其中一个（`file` 必须是 `files` 列出来的）；会开出可见的编辑器窗口 */
  openFile(file: string): Promise<FileOpenResult>;
  /** 弹出系统的保存对话框选位置，选了就让助手那一侧导出交付包；结果经对话端口回来（`export` 消息） */
  exportBundle(): Promise<ExportStart>;
}

/** 关窗口、退出应用：有事在做时不直接关，先让页面问 */
export interface ClosingBridge {
  /** 现在关会不会丢东西；不会丢时窗口直接关，不经过页面 */
  setStake(stake: boolean): void;
  /** 用户要关窗口。返回值用来取消监听 */
  onAsk(ask: () => void): () => void;
  /** 用户同意了，真的关 */
  agree(): void;
}

export interface NextedaBridge {
  appInfo(): Promise<AppInfo>;
  /** 用系统浏览器打开 http(s) 链接；别的协议主进程不理，返回是否真的打开了 */
  openExternal(url: string): Promise<boolean>;
  /** 读第三方许可声明；没有时说明原因 */
  notices(): Promise<NoticesResult>;
  /** 弹出系统的对话框选一个插件：文件夹或压缩包，返回路径；用户取消返回 null。装不装还会再问 */
  pickPlugin(kind: "folder" | "zip"): Promise<string | null>;
  agent: AgentBridge;
  settings: SettingsBridge;
  project: ProjectBridge;
  closing: ClosingBridge;
}
