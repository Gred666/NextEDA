// 用户设置：用哪家的模型、密钥怎么存（#250）。渲染进程只能读到「哪家已保存了密钥」，读不到密钥本身：
// 密钥由主进程用 safeStorage 加密落盘，启动 Worker 时才解出来放进 Worker 的进程环境。

export const PROVIDER_IDS = ["anthropic", "openai", "gemini", "custom"] as const;
export type ProviderId = (typeof PROVIDER_IDS)[number];

export const EFFORTS = ["low", "medium", "high"] as const;
export type Effort = (typeof EFFORTS)[number];

/** 界面上的名字；Worker 的运行时按这些 id 找内置预设（custom 是我们自己登记的） */
export const PROVIDER_LABELS: Record<ProviderId, string> = {
  anthropic: "Anthropic（Claude）",
  openai: "OpenAI",
  gemini: "Google Gemini",
  custom: "自定义兼容端点",
};

/** 运行时的内置预设从这些环境变量读密钥（`$ANTHROPIC_API_KEY` 等）；custom 是我们自己登记的 */
export const KEY_ENV: Record<ProviderId, string> = {
  anthropic: "ANTHROPIC_API_KEY",
  openai: "OPENAI_API_KEY",
  gemini: "GEMINI_API_KEY",
  custom: "NEXTEDA_CUSTOM_API_KEY",
};

export interface ModelChoice {
  provider: ProviderId;
  model: string;
  effort: Effort;
}

export type CustomWireApi = "openai-chat-completions" | "anthropic-messages";

export interface Settings {
  /** 主程用的模型 */
  lead: ModelChoice;
  /** 独立复核用的模型；不设就和主程一样 */
  reviewer?: ModelChoice;
  /** 自定义兼容端点（企业中转、本机网关）：协议和网址 */
  custom?: { wireApi: CustomWireApi; baseUrl: string };
}

export const DEFAULT_SETTINGS: Settings = {
  lead: { provider: "anthropic", model: "claude-sonnet-5-5", effort: "medium" },
};

/** 设置页读到的：设置本身加每家是否已保存密钥；没有密钥内容 */
export interface SettingsView {
  settings: Settings;
  keys: Record<ProviderId, boolean>;
  /** 这台机器的环境变量里有没有这家的密钥（开发或企业部署的另一条路）；设置页保存的优先 */
  envKeys: Record<ProviderId, boolean>;
  /** 这台机器能不能加密保存密钥；不能时设置页不收密钥，说明原因 */
  encryption: { available: true } | { available: false; reason: string };
}

/** 保存：`keys` 里字符串是新密钥，`null` 是清除，没写的保持原样 */
export interface SettingsUpdate {
  settings: Settings;
  keys: Partial<Record<ProviderId, string | null>>;
}

export type SaveResult = { ok: true; view: SettingsView } | { ok: false; reason: string };

export const SETTINGS_GET_CHANNEL = "settings:get";
export const SETTINGS_SAVE_CHANNEL = "settings:save";

export const MAX_MODEL_CHARS = 200;
export const MAX_KEY_CHARS = 4096;

/** 配置里 `provider/model#effort` 的写法（agent-runtime 的 parseModelSpec 认的格式） */
export const modelSpec = (c: ModelChoice) => `${c.provider}/${c.model}#${c.effort}`;
