// 渲染进程传来的设置不可信：逐项核对，多带的字段不透传。纯函数。
import {
  type CustomWireApi,
  EFFORTS,
  type Effort,
  MAX_CONTEXT_WINDOW,
  MAX_KEY_CHARS,
  MAX_MODEL_CHARS,
  MIN_CONTEXT_WINDOW,
  type ModelChoice,
  PROVIDER_IDS,
  type ProviderId,
  type Settings,
  type SettingsUpdate,
} from "../shared/settings";

const isProvider = (v: unknown): v is ProviderId => PROVIDER_IDS.includes(v as ProviderId);
const isEffort = (v: unknown): v is Effort => EFFORTS.includes(v as Effort);
const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);
const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null;

function parseChoice(v: unknown, label: string): ModelChoice | string {
  if (!isRecord(v)) return `${label}没有填`;
  const { provider, model, effort, contextWindow } = v;
  if (!isProvider(provider)) return `${label}的厂商不认识`;
  if (typeof model !== "string" || model.trim() === "") return `${label}的模型名是空的`;
  // 模型名里的 / 和 # 会让 provider/model#effort 的写法歧义
  if (model.length > MAX_MODEL_CHARS || /[#\s]/.test(model))
    return `${label}的模型名不能含空格或 #，也不能超过 ${MAX_MODEL_CHARS} 个字`;
  if (!isEffort(effort)) return `${label}的思考强度不对`;
  if (contextWindow === undefined) return { provider, model: model.trim(), effort };
  if (
    typeof contextWindow !== "number" ||
    !Number.isInteger(contextWindow) ||
    contextWindow < MIN_CONTEXT_WINDOW ||
    contextWindow > MAX_CONTEXT_WINDOW
  )
    return `${label}的上下文窗口要是 ${MIN_CONTEXT_WINDOW} 到 ${MAX_CONTEXT_WINDOW} 之间的整数（token）`;
  return { provider, model: model.trim(), effort, contextWindow };
}

function parseCustom(v: unknown): Settings["custom"] | string {
  if (!isRecord(v)) return "自定义端点没有填";
  const wireApi = v.wireApi;
  if (wireApi !== "openai-chat-completions" && wireApi !== "anthropic-messages")
    return "自定义端点的协议不对";
  if (typeof v.baseUrl !== "string" || !URL.canParse(v.baseUrl)) return "自定义端点的网址不对";
  const url = new URL(v.baseUrl);
  if (url.protocol !== "http:" && url.protocol !== "https:")
    return "自定义端点的网址要以 http:// 或 https:// 开头";
  // 密钥放在请求头里：明文 http 只给本机的代理或推理服务用，发到别的主机就是明文传密钥
  if (url.protocol === "http:" && !LOOPBACK_HOSTS.has(url.hostname))
    return "不在本机的自定义端点要用 https://，否则密钥会明文传输";
  return { wireApi: wireApi as CustomWireApi, baseUrl: v.baseUrl.trim() };
}

export function parseSettingsUpdate(value: unknown): SettingsUpdate | { error: string } {
  if (!isRecord(value) || !isRecord(value.settings) || !isRecord(value.keys))
    return { error: "设置的格式不对" };
  const lead = parseChoice(value.settings.lead, "主程模型");
  if (typeof lead === "string") return { error: lead };
  const settings: Settings = { lead };
  if (value.settings.reviewer !== undefined) {
    const reviewer = parseChoice(value.settings.reviewer, "复核模型");
    if (typeof reviewer === "string") return { error: reviewer };
    settings.reviewer = reviewer;
  }
  const usesCustom = lead.provider === "custom" || settings.reviewer?.provider === "custom";
  if (value.settings.custom !== undefined || usesCustom) {
    const custom = parseCustom(value.settings.custom);
    if (typeof custom === "string") return { error: custom };
    if (custom) settings.custom = custom;
  }
  const theme = value.settings.theme;
  if (theme !== undefined) {
    if (theme !== "system" && theme !== "light" && theme !== "dark") return { error: "主题不认识" };
    settings.theme = theme;
  }
  const useEnvKeys = value.settings.useEnvKeys;
  if (useEnvKeys !== undefined) {
    if (!Array.isArray(useEnvKeys) || !useEnvKeys.every(isProvider)) return { error: "密钥的厂商不认识" };
    settings.useEnvKeys = [...new Set(useEnvKeys)];
  }
  const keys: SettingsUpdate["keys"] = {};
  for (const [id, key] of Object.entries(value.keys)) {
    if (!isProvider(id)) return { error: "密钥的厂商不认识" };
    if (key === null) keys[id] = null;
    else if (typeof key === "string" && key.trim() !== "" && key.length <= MAX_KEY_CHARS)
      keys[id] = key.trim();
    else return { error: `${id} 的密钥是空的或太长` };
  }
  return { settings, keys };
}
