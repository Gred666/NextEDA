// 用户设置：用哪家的模型、密钥怎么存（#250）。渲染进程只能读到「哪家已保存了密钥」，读不到密钥本身：
// 密钥由主进程用 safeStorage 加密落盘，启动 Worker 时才解出来放进 Worker 的进程环境。

export const PROVIDER_IDS = ["anthropic", "openai", "gemini", "deepseek", "qwen", "custom"] as const;
export type ProviderId = (typeof PROVIDER_IDS)[number];

export const EFFORTS = ["low", "medium", "high"] as const;
export type Effort = (typeof EFFORTS)[number];

/** 界面上的名字；Worker 的运行时按这些 id 找内置预设（custom 是我们自己登记的） */
export const PROVIDER_LABELS: Record<ProviderId, string> = {
  anthropic: "Anthropic（Claude）",
  openai: "OpenAI",
  gemini: "Google Gemini",
  deepseek: "DeepSeek",
  qwen: "通义千问 Qwen",
  custom: "自定义兼容端点",
};

/** 模型小窗和设置页里的短名字 */
export const PROVIDER_SHORT: Record<ProviderId, string> = {
  anthropic: "Claude",
  openai: "OpenAI",
  gemini: "Gemini",
  deepseek: "DeepSeek",
  qwen: "通义千问",
  custom: "其他兼容接口",
};

export const EFFORT_LABELS: Record<Effort, string> = { low: "低", medium: "中", high: "高" };

/** 小窗里直接能点的模型；别的在搜索框里输型号。各家的完整列表等运行时从厂商接口取 */
export const BUILTIN_MODELS: Record<ProviderId, string[]> = {
  anthropic: ["claude-opus-5-6", "claude-sonnet-5-6", "claude-haiku-5-5"],
  openai: [],
  gemini: [],
  deepseek: ["deepseek-flash", "deepseek-v4-pro"],
  qwen: ["qwen4-max"],
  custom: [],
};

/** 这家能用了没有：设置里存了密钥，或用户点过「使用」电脑里的那个；兼容接口还得有地址 */
export const isConnected = (view: SettingsView, id: ProviderId) =>
  (view.keys[id] || view.envInUse[id]) && (id !== "custom" || view.settings.custom !== undefined);

/**
 * 电脑环境变量里现成的密钥要用户点过「使用」才算：很多人的电脑上早就设了别的工具用的密钥。
 * `NEXTEDA_USE_ENV_KEYS=1` 是开发和端到端测试的路（同 `NEXTEDA_MODEL`），全部直接用。
 */
export const envKeyAllowed = (
  settings: Settings,
  env: Readonly<Record<string, string | undefined>>,
  id: ProviderId,
) => env.NEXTEDA_USE_ENV_KEYS === "1" || (settings.useEnvKeys?.includes(id) ?? false);

/** 运行时的内置预设从这些环境变量读密钥（`$ANTHROPIC_API_KEY` 等）；custom 是我们自己登记的 */
export const KEY_ENV: Record<ProviderId, string> = {
  anthropic: "ANTHROPIC_API_KEY",
  openai: "OPENAI_API_KEY",
  gemini: "GEMINI_API_KEY",
  deepseek: "DEEPSEEK_API_KEY",
  qwen: "DASHSCOPE_API_KEY",
  custom: "NEXTEDA_CUSTOM_API_KEY",
};

/**
 * 各家默认的模型名（2026-12-22 按官方文档核对）：deepseek-flash 支持看图（deepseek-v4-pro 不支持，审图渲染图会发给模型），
 * qwen4-max 是百炼「选择模型」页给复杂推理与编程的推荐。没写的厂商由用户自己填。
 */
const MODEL_NAMES: Record<string, string> = {
  "deepseek-flash": "DeepSeek Flash",
  "deepseek-v4-pro": "DeepSeek V4 Pro",
  "qwen4-max": "Qwen4 Max",
};

/** 给人看的模型名；认不出的原样给 ID */
export function modelLabel(id: string): string {
  const claude = /^claude-(fable|opus|sonnet|haiku)-(\d+)-(\d+)$/.exec(id);
  if (claude) {
    const [, family = "", major, minor] = claude;
    return `Claude ${family[0]?.toUpperCase()}${family.slice(1)} ${major}.${minor}`;
  }
  return MODEL_NAMES[id] ?? id;
}

export const DEFAULT_MODELS: Partial<Record<ProviderId, string>> = {
  anthropic: "claude-sonnet-5-6",
  deepseek: "deepseek-flash",
  qwen: "qwen4-max",
};

/** 去哪里拿密钥（官方页面）；百炼的密钥分地域，内置端点是北京的 */
export const KEY_PAGES: Partial<Record<ProviderId, { url: string; label: string }>> = {
  deepseek: { url: "https://platform.deepseek.com/api_keys", label: "到 DeepSeek 开放平台拿密钥" },
  qwen: {
    url: "https://bailian.console.aliyun.com/cn-beijing/model/settings/api-key",
    label: "到阿里云百炼（华北 2 北京）拿密钥",
  },
};

/**
 * 换厂商：模型名还是空的或原厂商的默认值就换成新厂商的默认值（没有就清空），用户手改过的保留。
 * 上下文窗口是上一个模型的，换厂商就不带过去。
 */
export function switchProvider(choice: ModelChoice, provider: ProviderId): ModelChoice {
  const untouched = choice.model.trim() === "" || choice.model === DEFAULT_MODELS[choice.provider];
  const { contextWindow: _old, ...rest } = choice;
  return { ...rest, provider, model: untouched ? (DEFAULT_MODELS[provider] ?? "") : choice.model };
}

export interface ModelChoice {
  provider: ProviderId;
  model: string;
  effort: Effort;
  /**
   * 这个模型的上下文窗口（token），用户按厂商文档填；不填时内置厂商按默认水位折叠，自定义端点按
   * `CUSTOM_DEFAULT_WINDOW` 算（#238）。
   */
  contextWindow?: number;
}

/** 窗口能填的范围（token）：再小装不下系统提示和工具说明，再大没有这样的模型 */
export const MIN_CONTEXT_WINDOW = 1024;
export const MAX_CONTEXT_WINDOW = 10_000_000;
/** 自定义端点的模型不知道窗口时按 32K 算：小了只是折叠得早一点，大了会在折叠前就超窗口（#238） */
export const CUSTOM_DEFAULT_WINDOW = 32_768;

/**
 * 设置页输入框里的窗口：空的是不填；可以写 32768、32k、128K、1m 这样的写法，k 按 1000、m 按一百万算
 * （厂商写「128K」有的指 128,000、有的指 131,072，按小的算不会高估）。不是这些写法或超出范围返回 `"invalid"`。
 */
export function parseContextWindow(text: string): number | undefined | "invalid" {
  // NFKC turns what a Chinese IME types in full-width mode (１２８ｋ、３２，７６８) into ASCII
  const t = text
    .normalize("NFKC")
    .trim()
    .toLowerCase()
    .replace(/[,_\s]/g, "");
  if (t === "") return undefined;
  const m = /^(\d+(?:\.\d+)?)([km]?)$/.exec(t);
  if (!m) return "invalid";
  const n = Math.round(Number(m[1]) * (m[2] === "k" ? 1_000 : m[2] === "m" ? 1_000_000 : 1));
  return Number.isInteger(n) && n >= MIN_CONTEXT_WINDOW && n <= MAX_CONTEXT_WINDOW ? n : "invalid";
}

export type CustomWireApi = "openai-chat-completions" | "anthropic-messages";

export type Theme = "system" | "light" | "dark";

export interface Settings {
  /** 主程用的模型 */
  lead: ModelChoice;
  /** 独立复核用的模型；不设就和主程一样 */
  reviewer?: ModelChoice;
  /** 自定义兼容端点（企业中转、本机网关）：协议和网址 */
  custom?: { wireApi: CustomWireApi; baseUrl: string };
  /** 不写就是跟随系统 */
  theme?: Theme;
  /** 用户同意用电脑环境变量里密钥的厂商 */
  useEnvKeys?: ProviderId[];
}

export const DEFAULT_SETTINGS: Settings = {
  lead: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
};

/** 设置页读到的：设置本身加每家是否已保存密钥；没有密钥内容 */
export interface SettingsView {
  settings: Settings;
  keys: Record<ProviderId, boolean>;
  /** 这台机器的环境变量里有没有这家的密钥（开发或企业部署的另一条路）；设置页保存的优先 */
  envKeys: Record<ProviderId, boolean>;
  /** 环境变量里有、用户也同意用 */
  envInUse: Record<ProviderId, boolean>;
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

/** 主进程发给在跑的 Worker：换模型、强度、窗口或密钥，不重启、不丢对话 */
export const MODEL_CONTROL = "model";

/** 配置里 `provider/model#effort` 的写法（agent-runtime 的 parseModelSpec 认的格式） */
export const modelSpec = (c: ModelChoice) => `${c.provider}/${c.model}#${c.effort}`;
