// 渲染进程、主进程、Agent Worker 三方约定。Agent 跑在 utilityProcess 里（docs/桌面端.md）：
// 对话数据走 MessagePort，渲染进程直连 Worker，不经主进程；Worker 的状态走 IPC，因为 Worker 死了端口也跟着死。

/** 渲染进程 → 主进程（send）：我准备好收端口了 */
export const AGENT_CONNECT_CHANNEL = "agent:connect";
/** 主进程 → 渲染进程（postMessage，带一个 MessagePort） */
export const AGENT_PORT_CHANNEL = "agent:port";
/** 主进程 → 渲染进程：Worker 状态变化 */
export const AGENT_STATE_CHANNEL = "agent:state";
/** 渲染进程 → 主进程（invoke）：重启 Worker */
export const AGENT_RESTART_CHANNEL = "agent:restart";
/** 预加载把端口转进页面主世界时用的 window 消息名 */
export const AGENT_PORT_WINDOW_MESSAGE = "nexteda:agent-port";

export type WorkerState = { phase: "starting" } | { phase: "ready" } | { phase: "crashed"; reason: string };

/** Worker 从这个环境变量读配置：fork 的 env 是同步给的，不用等握手 */
export const WORKER_CONFIG_ENV = "NEXTEDA_WORKER_CONFIG";

/** 主进程交给 Worker 的配置，不含任何密钥：密钥只在 Worker 自己的进程环境里 */
export interface WorkerConfig {
  /** 主程模型，`provider/model#effort`，格式同 agent-runtime 的 parseModelSpec */
  model: string;
  /** 独立复核用的模型，同样的写法；不设就和主程一样 */
  reviewer?: string;
  /** 自定义兼容端点（厂商 id 是 `custom`）：协议和网址；密钥在 Worker 的环境变量里 */
  custom?: { wireApi: "openai-chat-completions" | "anthropic-messages"; baseUrl: string };
  /** 覆盖主程厂商的网址（开发和测试指向本机网关） */
  baseUrl?: string;
  /** 没有项目目录时只读：不开本机 shell、不落盘 */
  projectDir?: string;
  readonly: boolean;
}

/** Worker 通过 `process.parentPort` 发给主进程的消息 */
export type WorkerReport = { type: "ready" } | { type: "fatal"; message: string };

export interface TranscriptEntry {
  role: "user" | "assistant";
  text: string;
}

/** 渲染进程 → Worker。渲染进程不可信，Worker 逐项核对（main/guard.ts 的 parseClientMessage） */
export type ClientMessage =
  | { type: "turn/start"; turnId: string; input: string }
  | { type: "turn/cancel"; turnId: string };

export type TurnEvent =
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  | { kind: "tool"; name: string; blocked?: string }
  | { kind: "usage"; inputTokens: number; outputTokens: number }
  | { kind: "notice"; text: string };

export type TurnOutcome = "done" | "aborted" | "failed";

/** Worker → 渲染进程 */
export type ServerMessage =
  /** 端口接通时发一次：Worker 手里已有的对话（有项目目录时来自 .nexteda/sessions），重启后靠它恢复界面 */
  | { type: "hello"; transcript: TranscriptEntry[] }
  | { type: "turn/event"; turnId: string; event: TurnEvent }
  | {
      type: "turn/end";
      turnId: string;
      outcome: TurnOutcome;
      message?: string;
      /** 失败多半要去设置里改（密钥、额度、模型名）：界面给一个「打开设置」 */
      action?: "open-settings";
    };
