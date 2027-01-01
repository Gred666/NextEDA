// 渲染进程、主进程、Agent Worker 三方约定。Agent 跑在 utilityProcess 里（docs/桌面端.md）：
// 对话数据走 MessagePort，渲染进程直连 Worker，不经主进程；Worker 的状态走 IPC，因为 Worker 死了端口也跟着死。
import type { Paste } from "./paste";
import type { ShopAction, ShopState } from "./plugin-shop";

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

/** 工程宿主（nexteda-host）的连接状态，Worker 就绪时一并报上来 */
export type HostStatus =
  | { state: "none" }
  | { state: "connected"; tools: number }
  | { state: "failed"; message: string };

export type WorkerState =
  | { phase: "starting" }
  | { phase: "ready"; host: HostStatus }
  | { phase: "crashed"; reason: string };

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
  /** 用户在设置页选的上下文（token）：整理历史前最多用到多少，按厂商和模型名登记给运行时（#238） */
  contextWindows?: Array<{ provider: string; model: string; tokens: number }>;
  /** 覆盖主程厂商的网址（开发和测试指向本机网关） */
  baseUrl?: string;
  projectDir?: string;
  /** 这个项目画好的板子存在哪，下次打开还看得到。在应用自己的目录里，不进项目 */
  boardFile?: string;
  /** 同上，上次写进工程的原理图 */
  sheetFile?: string;
  /** 没有项目目录或没有信任时只读：不开本机 shell、不落盘，宿主也只读 */
  readonly: boolean;
  /** 看板核对宿主状态的最短间隔（毫秒），默认 5000；测试里调短或调长 */
  boardPollMs?: number;
  /** 找得到宿主程序才有；有项目目录时才连它，插件页没有项目也能用 */
  host?: {
    bin: string;
    pluginsDir?: string;
    dataDir?: string;
    reviewTimeoutSecs?: number;
    privateDirs?: string[];
    readOnlyDirs?: string[];
  };
}

/** 插件画的板子（docs/插件规范.md「板子的图」），都是 SVG 原文，不可信，净化过才能放进页面 */
export interface BoardDrawing {
  /** 布好线的板子，一层一组 */
  pcb?: string;
  /** 成品板子的正面和反面 */
  top?: string;
  bottom?: string;
  /** 阻焊颜色是不是用户选的 */
  maskColorChosen: boolean;
  /** 画的时候用的工程文件，和现在工程里的不一样了 */
  edited?: true;
}

/** 上次写进工程的那次改动，改后的原理图。图是插件画的，不可信，净化过才能放进页面 */
export interface WrittenSheet {
  image: DiffImage;
  /** 写进去以后，那几个文件又变了 */
  edited?: true;
}

/** Worker 通过 `process.parentPort` 发给主进程的消息 */
export type WorkerReport =
  | { type: "ready"; host: HostStatus }
  | { type: "fatal"; message: string }
  /** 哪些文件是工程，用什么打开：主进程只听它的，不听界面的 */
  | { type: "projectFiles"; kinds: ProjectFileKind[] };

/** 一个模型能告诉界面的事实；不知道的字段不带 */
export interface ModelInfo {
  id: string;
  name?: string;
  /** 一次请求最长能带多少 token */
  contextWindow?: number;
  /** 不带 `effort` 就是没有出处：界面照原样让用户选，服务端不认会报错。`levels` 是空的就是发不出档位 */
  effort?: { levels: string[]; default?: string };
}

export interface ProviderModels {
  provider: string;
  /** 能对话的模型；列不出来时是空的，仍可以手输名字 */
  models: ModelInfo[];
  /** 列表里因为不能对话被去掉的个数 */
  filtered: number;
  /** 列表没读到或没读完的原因（厂商接口的原话或状态码） */
  error?: string;
}

export interface ModelsReport {
  providers: ProviderModels[];
  lead: ModelInfo & { provider: string };
  reviewer?: ModelInfo & { provider: string };
}

/** 上一轮没做完时，恢复的对话下面那一句 */
export interface UnfinishedTurn {
  /** `off`：有意停下的；`fail`：出错或被打断 */
  mark: "off" | "fail";
  text: string;
}

/** 主程能派的一个角色（子 Agent） */
export interface RoleInfo {
  name: string;
  /** 什么时候用它，一行 */
  description: string;
  /** 自带、用户自己的、项目带的 */
  source: "builtin" | "user" | "project";
  readOnly: boolean;
  /** 实际用的模型，`provider/model` */
  runsOn: string;
  /** 角色文件的完整路径；自带的没有 */
  file?: string;
}

/** 一个角色文件有问题，别的角色照常用。`message` 写了哪里错、怎么改，直接给用户看 */
export interface RoleProblem {
  /** 文件的完整路径；整个文件夹读不了时是文件夹 */
  file: string;
  source: RoleInfo["source"];
  name: string;
  message: string;
  /** 假：这个角色没有用上。真：能用，但文件里有的写法不起作用 */
  loaded: boolean;
}

export interface RolesReport {
  roles: RoleInfo[];
  problems: RoleProblem[];
  /** 项目里有角色文件，但项目没有信任，所以没读 */
  projectRolesOff: boolean;
}

/**
 * 对话里说过的一句话、做过的一步；`fold` 是更早的部分从给模型的历史里整理走的地方，`nudge` 是主程说了要做却停下、
 * 运行时提醒过它的地方
 */
export type TranscriptEntry =
  | { role: "user" | "assistant"; text: string; pastes?: Paste[] }
  | { role: "fold" }
  | { role: "nudge" }
  /** 主程的一次工具调用，字段和进行中收到的一样；没有 `result` 的是停下时还没有结果 */
  | ({ role: "step"; name: string; title?: string; result?: { isError: boolean; text: string } } & ToolInput);

/** 一次调用的参数。`args` 在参数太长或出现过密钥时没有 */
export interface ToolInput {
  input: string;
  args?: Record<string, unknown>;
}

/** 在跑的一轮的一条消息，重载的窗口按顺序过一遍。`decision/answered` 是这张卡在原来的窗口里答过了 */
export type TurnReplay =
  | Extract<ServerMessage, { type: "turn/event" | "turn/signal" | "decision/request" | "decision/closed" }>
  | { type: "decision/answered"; id: string; approved: boolean };

export interface RunningTurn {
  turnId: string;
  /** 用户这一轮说的话 */
  input: string;
  pastes?: Paste[];
  /** 点过停止，还没停下来 */
  stopping: boolean;
  replay: TurnReplay[];
}

/** 渲染进程 → Worker。渲染进程不可信，Worker 逐项核对（main/guard.ts 的 parseClientMessage） */
export type ClientMessage =
  /** `pastes`：粘贴进来的长内容，和打的字分开。太长的由运行时存进项目，对话里只留开头和编号 */
  | { type: "turn/start"; turnId: string; input: string; pastes?: string[] }
  | { type: "turn/cancel"; turnId: string }
  | { type: "decision/answer"; id: string; approved: boolean }
  /** 授权一个插件的工具：宿主把它读到的工具描述给人看，人同意才放行（决策卡） */
  | { type: "plugin/authorize"; pluginId: string }
  /** 打开插件带的一个页面 */
  | { type: "page/open"; uri: string }
  | ({ type: "page/call" } & PageCall)
  /** 插件页上的一个动作；要不要做由插件管理服务再问用户 */
  | { type: "shop/do"; action: ShopAction }
  | { type: "shop/answer"; id: string; approved: boolean };

/** 一张并排对照的渲染图。`data` 是 base64，界面自己拼 `data:` 地址，只认下面两种格式 */
export interface DiffImage {
  /** 图在宿主那里的地址，只用来区分 */
  name: string;
  mime: "image/svg+xml" | "image/png";
  data: string;
}

/** 转正决策卡上的「改了什么」：每一次由做它的插件自己说，宿主没有核对；要写哪些文件看确认的原文 */
export interface DecisionDiff {
  /** 从早到晚，`by` 是插件的名字 */
  changes: { by: string; lines: string[]; notes: string[] }[];
  /** 最后一次改完时的状态，比如还有几处没接 */
  now: string[];
  /** 改了、但没有哪个插件说过的文件 */
  untold: string[];
  before?: DiffImage;
  after?: DiffImage;
  /** 有图却没拿到时，写明是哪张、为什么 */
  missing: string[];
}

/** 用户在卡上点了不同意时，运行时写进那一步结果里的原因；界面靠它认出来不是出错 */
export const DECLINED = "用户拒绝了";

/** 要用户拿主意的事（决策卡）：运行时的副作用审批，或宿主经 MCP elicitation 发来的确认 */
export interface DecisionRequest {
  id: string;
  /** 在跑的那一轮；卡片画在这一轮里 */
  turnId: string | null;
  category:
    | "native_eda_write"
    | "external_network_upload"
    | "destructive_file_op"
    | "account_order_payment"
    | "host_confirmation";
  /** 动作名：工具名或命令 */
  action: string;
  /** 宿主或运行时按真实改动生成的说明，只给人看 */
  summary: string;
  /** 转正确认时附上的语义 Diff 与渲染图对照 */
  diff?: DecisionDiff;
  /** 插件请你确认的：谁说的、说了什么，一行一项 */
  asks?: { by: string; says: string[] };
}

export type TurnEvent =
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  /** 一次工具调用开始（或被拦下）；`callId` 在一轮里递增，结果做完就发，用它对上 */
  | {
      kind: "tool";
      callId: number;
      name: string;
      /** 工具给自己起的名字；插件的是插件写的，钉住工具时一起钉住 */
      title?: string;
      /** 参数的 JSON 文本，太长会截断 */
      input: string;
      /** 参数没被截断时的对象，界面据此写一句话摘要 */
      args?: Record<string, unknown>;
      blocked?: string;
      /** 子助手做的步：这一轮里第几个子助手（从 1 起）；主程的步没有 */
      helper?: number;
    }
  | { kind: "tool_result"; callId: number; isError: boolean; text: string }
  /** 一次模型请求的用量，连同会话累计（#238） */
  | ({
      kind: "usage";
      role: string;
      scope: "lead" | "subagent";
      total: SessionUsage;
      /** 主程的上下文；子助手的请求不带 */
      context?: ContextUsage;
    } & ModelRef &
      TokenCounts)
  | { kind: "notice"; text: string };

export interface ModelRef {
  provider: string;
  model: string;
}

/** 缓存和思考的数厂商没给就没有这个字段，界面写「未知」，不当 0 */
export interface TokenCounts {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens?: number;
  cacheCreationTokens?: number;
  reasoningTokens?: number;
}

/** 会话累计，主程和子助手都算。`cacheHitRate` 是 0–1：缓存读 ÷ 给了缓存数的那些请求的全部输入 */
export interface SessionUsage extends TokenCounts {
  cacheHitRate?: number;
}

/** 圆环：已用 ÷ `limitTokens`（到这里就整理历史）；不整理历史时没有上限 */
export interface ContextUsage {
  usedTokens: number;
  limitTokens?: number;
}

/** 运行时做了什么，只传数据，界面决定怎么说。`role` 是发生在谁身上（`lead` 或子助手名） */
export type TurnSignal =
  | { kind: "context_compacted"; role: string; beforeTokens: number; afterTokens: number }
  | ({ kind: "context_window_lowered"; role: string; windowTokens: number } & ModelRef)
  | ({ kind: "images_withheld"; role: string; count: number } & ModelRef)
  | ({ kind: "optional_fields_dropped"; role: string; fields: string[] } & ModelRef)
  | { kind: "unfinished_nudge"; role: string };

export type TurnOutcome = "done" | "aborted" | "failed";

/** 看板：宿主报上来的工程状态（`workspace_status`）、证据（`workspace_list_evidence`）、插件（`plugins_list`） */
export interface BoardStatus {
  /** `readonly` 或 `managed` */
  mode: string;
  /** `host_controlled`、`user_editing` 或只读时的 `readonly` */
  handoverMode: string;
  approvalEpoch: number;
  docsPresent: string[];
  fileCount: number;
  /** 绑定的文件改了而失效的证据条数，不算已经代替、作废的 */
  staleEvidenceCount: number;
}

/** 宿主能不能担保这条记录：`unconfirmed`、`otherKey`、`newer`、`altered` 都不算数 */
export type BoardIntegrity = "sound" | "unconfirmed" | "otherKey" | "newer" | "altered";

export interface BoardEvidence {
  id: number;
  subject: string;
  verdict: string;
  /** 六级证据来源：measurement、tool、datasheet、user、inference、unverified */
  source: string;
  reference: string;
  stale: boolean;
  staleReasons: string[];
  /** 是哪个工具查的；宿主核过那次运行才有。`script` 是工具跑的助手自己写的脚本 */
  by?: { plugin: string; version: string; tool: string; at: number; script?: true };
  /** 唯一的名字；`id` 只是给人看的序号，两个分支合到一起时会重 */
  key: string;
  /** 不写就是 `sound` */
  integrity?: BoardIntegrity;
  /** 不是本机签的时，是哪把密钥；`name` 是用户确认过的叫法 */
  signer?: { keyId: string; name?: string };
  /** 被新的代替了，或者所在的工作副本扔掉了：原因，宿主的原话 */
  archived?: string;
  /** 说是工具或手册，但宿主没见过那次运行或那句原文 */
  sourceUnverified?: boolean;
  /** 实测是在改版之前的样机上量的 */
  fromEarlierDesign?: boolean;
  /** 设计改过，但重新导出的内容没变，所以还有效 */
  madeAgain?: boolean;
  /** 涉及哪些需求、取舍、器件，如 `req:R-1` */
  dependsOn?: string[];
  instrument?: string;
  reading?: string;
  /** 宿主在工具读那份手册的输出里找到的原文；工具不分页时没有页码 */
  quotes?: { page?: number; text: string }[];
  review?: { independent: boolean; outcome: string; model: string };
  /** 插件当时留下的文件不在了或被改过：宿主的中文说明 */
  originalsNote?: string;
}

/** `project.md` 里一条编号的需求，和谁说它满足没有 */
export interface BoardRequirement {
  number: string;
  title: string;
  state: "failed" | "passed" | "outdated" | "open" | "unchecked" | "ambiguous";
  evidenceIds: number[];
  /** 有的说满足，有的说不满足；在他们一致或用户拍板之前算不满足 */
  disputed?: boolean;
}

/** 插件清单里写的一种工程文件，双击它会由 `openWith` 打开 */
export interface ProjectFileKind {
  extension: string;
  openWith: string;
}

export interface BoardPlugin {
  id: string;
  name: string;
  version: string;
  kind: string;
  /** 谁给它作保：宿主核过签名写的那句，不是插件自己说的 */
  vouched: string;
  /** 插件的工具是否已经经人授权（知识包没有工具，不带这一项）；没授权助手用不了它的工具 */
  authorized?: boolean;
  /** 它认得的工程文件 */
  projectFiles?: ProjectFileKind[];
  /** 它带的页面 */
  pages?: { uri: string; title: string }[];
}

/** 插件页面的框里先放的空页（主进程给，自带策略）；页面的内容由界面送进去 */
export const PAGE_SCHEME = "nexteda-page";
export const PAGE_FRAME_URL = `${PAGE_SCHEME}://frame/`;

/** 一次工具调用的结果，样子照 MCP 的 `CallToolResult`；文件只给链接，页面自己来读 */
export interface PageResult {
  content: (
    | { type: "text"; text: string }
    | { type: "resource_link"; uri: string; name?: string; mimeType?: string }
  )[];
  structuredContent?: Record<string, unknown>;
  isError: boolean;
}

/** 插件页面要助手进程替它做的一件事：调自己的一个只读工具，或读一个交给过它的文件 */
export type PageCall = { uri: string; id: string } & (
  | { method: "tools/call"; name: string; arguments: Record<string, unknown> }
  | { method: "resources/read"; resource: string }
);

export interface BoardSnapshot {
  /** 取到这份数据的时间（毫秒时间戳） */
  at: number;
  status: BoardStatus;
  evidence: BoardEvidence[];
  plugins: BoardPlugin[];
  requirements: BoardRequirement[];
  /** 证据文件里对不上的地方，宿主的原话 */
  logProblems: string[];
}

/** 界面手里的看板数据：最近一份，连续取不到时带 `error` */
export interface ChatBoard {
  snapshot: BoardSnapshot | null;
  error?: string;
  /** 助手进程退出前的最后一份 */
  stale?: true;
}

/** 某个位号是什么件，来自读过设计的工具（哪个插件都行）；没写的就是设计里没有 */
export interface PartFact {
  value?: string;
  /** 厂家型号 */
  model?: string;
  /** 供应商的料号，和是哪家 */
  supplierPart?: string;
  supplier?: string;
}

/** 导出交付包的结果（Worker 调宿主 `workspace_export_bundle` 后发出） */
export type ExportStatus =
  | { state: "running"; path: string }
  | {
      state: "done";
      path: string;
      fileCount: number;
      totalBytes: number;
      /** 给这个包签名的密钥编号，要用别的途径告诉收的人 */
      keyId?: string;
      /** 包里提到本机文件夹的文件 */
      namesLocalFolders?: string[];
      /** 工程里有、没放进包的文件和文件夹 */
      leftOut?: string[];
    }
  | { state: "failed"; path: string; message: string };

/** 主进程 → Worker（utilityProcess 的父端口）：只有主进程能发，渲染进程碰不到 */
export type WorkerControl = { type: "export-bundle"; outputPath: string };

/** Worker → 渲染进程 */
export type ServerMessage =
  /** 插件页；用户打开过才有，有变化就整份发 */
  | { type: "shop"; state: ShopState }
  /**
   * 端口接通时发一次：Worker 手里已有的对话（有项目目录时来自 .nexteda/sessions），重启和重载后靠它恢复界面。
   * 收到它之前窗口不知道有没有在跑的一轮，不接新的话。有一轮在跑时 `transcript` 不含这一轮，它在 `running` 里
   */
  | {
      type: "hello";
      transcript: readonly TranscriptEntry[];
      usage?: SessionUsage;
      context?: ContextUsage;
      unfinished?: UnfinishedTurn;
      running?: RunningTurn;
    }
  | ({ type: "decision/request" } & DecisionRequest)
  /** 决策已经没有意义（这一轮停了、Worker 重启）：卡片标成失效 */
  | { type: "decision/closed"; id: string }
  /** 看板数据变了（宿主推送，或低频核对发现用户手改了文件）；连续取不到时带 error，snapshot 仍是上一份 */
  | { type: "board"; snapshot: BoardSnapshot | null; error?: string }
  /** 助手最近一次读到的器件表；`edited`：之后工程又改过 */
  | { type: "parts"; parts: Record<string, PartFact>; edited?: true }
  /** 授权插件没有成功（用户拒绝不算） */
  | { type: "plugin/authorize-failed"; message: string }
  | ({ type: "models" } & ModelsReport)
  /** 能派哪些角色、哪些角色文件有问题；窗口接上时发，改了文件要换新的助手进程才变 */
  | ({ type: "roles" } & RolesReport)
  | { type: "drawing"; drawing: BoardDrawing }
  | { type: "sheet"; sheet: WrittenSheet }
  /** 助手做出了这个页面画得了的文件 */
  | { type: "page/show"; uri: string; result: PageResult }
  | { type: "page/opened"; uri: string; html?: string; error?: string }
  | { type: "page/answer"; uri: string; id: string; result?: unknown; error?: string }
  /** 导出交付包进行到哪了 */
  | { type: "export"; status: ExportStatus }
  /** `at` 只在 `running.replay` 里有：这条当时发出的时间（毫秒时间戳），步骤耗时照它算 */
  | { type: "turn/event"; turnId: string; event: TurnEvent; at?: number }
  | { type: "turn/signal"; turnId: string; signal: TurnSignal }
  | {
      type: "turn/end";
      turnId: string;
      outcome: TurnOutcome;
      message?: string;
      /** 错误的原话：界面收在「技术细节」里 */
      detail?: string;
      /** 失败多半要去设置里改（密钥、额度、模型名）：界面给一个「打开设置」 */
      action?: "open-settings";
    };
