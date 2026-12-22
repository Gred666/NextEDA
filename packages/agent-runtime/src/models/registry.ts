import {
  type DiscoveredModel,
  getJson,
  ollamaContextWindow,
  parseModelListing,
  type WindowSource,
} from "./discovery.js";
import type { ProviderConfig } from "./types.js";

const LOCAL_GATEWAY_PLACEHOLDER_KEY = "nexteda-local-gateway";
/** DeepSeek models that take images; `deepseek-v4-pro` and the rest are text only. */
const DEEPSEEK_IMAGE_MODELS = ["deepseek-flash", "deepseek-v4-flash"];

/**
 * Built-in provider presets decoupled from wire protocols (inspired by Pi & OpenCode).
 * Users can override any preset or register arbitrary custom relays/gateways at runtime.
 */
export const BUILTIN_PROVIDER_PRESETS: readonly ProviderConfig[] = [
  {
    id: "anthropic",
    name: "Anthropic (Claude)",
    wireApi: "anthropic-messages",
    apiKeys: ["$ANTHROPIC_API_KEY"],
  },
  {
    id: "openai",
    name: "OpenAI (Responses API)",
    wireApi: "openai-responses",
    apiKeys: ["$OPENAI_API_KEY"],
  },
  {
    id: "gemini",
    name: "Google Gemini",
    wireApi: "gemini-generate-content",
    apiKeys: ["$GEMINI_API_KEY"],
  },
  {
    id: "deepseek",
    name: "DeepSeek",
    wireApi: "openai-chat-completions",
    // https://api-docs.deepseek.com/ (base URL) and /guides/thinking_mode: thinking is on by default,
    // `reasoning_effort` accepts low/high/max and the server maps medium to high.
    baseUrl: "https://api.deepseek.com",
    apiKeys: ["$DEEPSEEK_API_KEY"],
    // https://api-docs.deepseek.com/guides/vision (checked 2026-12-22): only Flash takes images.
    imageInputModels: DEEPSEEK_IMAGE_MODELS,
    compat: {
      reasoningField: "reasoning_content",
      replayReasoning: true,
      reasoningEffortModels: ["deepseek-"],
    },
  },
  {
    id: "deepseek-anthropic",
    name: "DeepSeek (Anthropic Compatible)",
    wireApi: "anthropic-messages",
    baseUrl: "https://api.deepseek.com/anthropic",
    apiKeys: ["$DEEPSEEK_API_KEY"],
    imageInputModels: DEEPSEEK_IMAGE_MODELS,
  },
  {
    id: "qwen",
    name: "Qwen / 阿里云百炼 DashScope",
    wireApi: "openai-chat-completions",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    apiKeys: ["$DASHSCOPE_API_KEY"],
    compat: {
      reasoningField: "reasoning_content",
      replayReasoning: true,
      // Documented for Qwen3.8 and Qwen4 only (help.aliyun.com/zh/model-studio/qwen-api-via-openai-chat-completions);
      // medium is medium on 3.8 and high on 4-max, high is xhigh on 3.8.
      reasoningEffortModels: ["qwen3.8-", "qwen4-"],
      // Automatic cache breakpoint, documented for these two Qwen models only (same page as above,
      // and help.aliyun.com/zh/model-studio/explicit-cache-qwen4, checked 2026-12-22). Other Qwen
      // models keep the implicit cache: a marked request turns it off, and whether their tool results can
      // carry a marker is unsettled (the parameter page says no, the context-cache page says yes).
      autoPromptCacheModels: ["qwen4-max", "qwen4-35b-a3b"],
      extraBody: { enable_thinking: true },
    },
  },
  {
    id: "qwen-anthropic",
    name: "Qwen / DashScope (Anthropic Compatible)",
    wireApi: "anthropic-messages",
    baseUrl: "https://dashscope.aliyuncs.com/apps/anthropic",
    apiKeys: ["$DASHSCOPE_API_KEY"],
  },
  {
    id: "kimi",
    name: "Kimi / Moonshot AI",
    wireApi: "openai-chat-completions",
    baseUrl: "https://api.moonshot.cn/v1",
    apiKeys: ["$MOONSHOT_API_KEY"],
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    id: "kimi-anthropic",
    name: "Kimi Coding (Anthropic Compatible)",
    wireApi: "anthropic-messages",
    baseUrl: "https://api.kimi.com/coding",
    apiKeys: ["$KIMI_API_KEY"],
  },
  {
    id: "minimax",
    name: "MiniMax",
    wireApi: "openai-chat-completions",
    baseUrl: "https://api.minimax.chat/v1",
    apiKeys: ["$MINIMAX_API_KEY"],
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    id: "minimax-anthropic",
    name: "MiniMax (Anthropic Compatible)",
    wireApi: "anthropic-messages",
    baseUrl: "https://api.minimaxi.com/anthropic",
    apiKeys: ["$MINIMAX_API_KEY"],
  },
  {
    id: "magpie",
    name: "Magpie Local Gateway",
    wireApi: "openai-chat-completions",
    baseUrl: "http://127.0.0.1:3425/v1",
    allowEmptyKey: true,
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    id: "orcarouter",
    name: "OrcaRouter Local / Cloud",
    wireApi: "openai-chat-completions",
    baseUrl: "http://127.0.0.1:3000/v1",
    allowEmptyKey: true,
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    wireApi: "openai-chat-completions",
    baseUrl: "https://openrouter.ai/api/v1",
    apiKeys: ["$OPENROUTER_API_KEY"],
    compat: { reasoningField: "reasoning", replayReasoning: true },
  },
  {
    id: "ollama",
    name: "Ollama (Local)",
    wireApi: "openai-chat-completions",
    baseUrl: "http://127.0.0.1:11434/v1",
    allowEmptyKey: true,
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
];

export class ProviderRegistry {
  private readonly providers = new Map<string, ProviderConfig>();
  /** Windows read from the provider's own endpoints (`detectContextWindows`), by `provider\u0000model`. */
  private readonly detected = new Map<string, number>();
  /** Upper bounds the server proved by refusing a request as too long (`capContextWindow`). */
  private readonly caps = new Map<string, number>();

  constructor(customProviders: ProviderConfig[] = []) {
    for (const preset of BUILTIN_PROVIDER_PRESETS) {
      this.providers.set(preset.id, cloneProvider(preset));
    }
    for (const custom of customProviders) {
      this.register(custom);
    }
  }

  register(config: ProviderConfig): void {
    if (!config.id.trim()) {
      throw new Error("Provider id cannot be empty.");
    }
    this.providers.set(config.id, cloneProvider(config));
  }

  get(id: string): ProviderConfig | undefined {
    const found = this.providers.get(id);
    return found ? cloneProvider(found) : undefined;
  }

  /** False only when the provider lists the models that take images and this one is not among them. */
  acceptsImages(provider: string, model: string): boolean {
    const prefixes = this.providers.get(provider)?.imageInputModels;
    return prefixes === undefined || prefixes.some((prefix) => model.startsWith(prefix));
  }

  list(): ProviderConfig[] {
    return Array.from(this.providers.values(), cloneProvider);
  }

  /**
   * Expand configured keys ("$ENV_VAR" or literal strings). Returns all available non-empty keys
   * for round-robin rotation, or a placeholder key when `allowEmptyKey` is true for local gateways.
   */
  resolveApiKeys(
    provider: ProviderConfig,
    explicitKey?: string,
    env: Record<string, string | undefined> = process.env,
  ): string[] {
    if (explicitKey?.trim()) {
      return [expandKeyRef(explicitKey, env)].filter((k) => k.length > 0);
    }
    const resolved = (provider.apiKeys ?? [])
      .map((entry) => expandKeyRef(entry, env))
      .filter((k) => k.length > 0);
    if (resolved.length > 0) {
      return resolved;
    }
    if (provider.allowEmptyKey) {
      return [LOCAL_GATEWAY_PLACEHOLDER_KEY];
    }
    return [];
  }

  /**
   * The context window of a model in tokens: its `contextWindows` entry (what the user or vendor states),
   * else the window read from the provider's endpoints, else the provider's `defaultContextWindow`, else
   * undefined when none is known. A window the server proved smaller by refusing a request caps all of them.
   */
  contextWindow(providerId: string, model: string): number | undefined {
    const provider = this.providers.get(providerId);
    const key = windowKey(providerId, model);
    const stated =
      tokenCount(provider?.contextWindows?.[model]) ??
      this.detected.get(key) ??
      tokenCount(provider?.defaultContextWindow);
    const cap = this.caps.get(key);
    return cap === undefined ? stated : Math.min(stated ?? cap, cap);
  }

  /**
   * Lower a model's window after the server refused a request as too long. Caps only go down: a later,
   * larger cap is ignored. Returns the window in effect afterwards.
   */
  capContextWindow(providerId: string, model: string, tokens: number): number | undefined {
    const cap = tokenCount(tokens);
    const key = windowKey(providerId, model);
    const old = this.caps.get(key);
    if (cap !== undefined && (old === undefined || cap < old)) this.caps.set(key, cap);
    return this.contextWindow(providerId, model);
  }

  /**
   * Read the windows of `models` from the provider's own endpoints: its `/models` listing (OpenRouter,
   * vLLM, SGLang), then, for models still unknown, Ollama's `/api/ps` and `/api/show`. What it finds is
   * remembered for `contextWindow`, below a stated `contextWindows` entry. Best effort: unreachable or
   * unfamiliar endpoints leave a model out of the result. See `discovery.ts` for the fields and why
   * Ollama's trained maximum is never used.
   */
  async detectContextWindows(
    providerId: string,
    models: string[],
    options: {
      apiKey?: string;
      env?: Record<string, string | undefined>;
      fetchImpl?: typeof fetch;
      timeoutMs?: number;
    } = {},
  ): Promise<Record<string, { tokens: number; source: WindowSource }>> {
    const provider = this.providers.get(providerId);
    const found: Record<string, { tokens: number; source: WindowSource }> = {};
    if (!provider?.baseUrl || models.length === 0) return found;
    const fetchFn = options.fetchImpl ?? fetch;
    const signal = AbortSignal.timeout(options.timeoutMs ?? 5_000);
    const listing = parseModelListing(
      await getJson(fetchFn, `${provider.baseUrl.replace(/\/+$/, "")}/models`, {
        method: "GET",
        headers: this.discoveryHeaders(provider, options),
        signal,
      }),
    );
    for (const model of new Set(models)) {
      const listed = listing.find((m) => m.id === model)?.contextWindow;
      const hit =
        listed !== undefined
          ? { tokens: listed, source: "listing" as const }
          : mayBeOllama(provider)
            ? await ollamaContextWindow(provider.baseUrl, model, fetchFn, signal)
            : undefined;
      if (!hit) continue;
      this.detected.set(windowKey(providerId, model), hit.tokens);
      found[model] = hit;
    }
    return found;
  }

  /**
   * Query an OpenAI-compatible gateway's `GET {baseUrl}/models` endpoint to dynamically list models.
   */
  async discoverModels(
    providerId: string,
    options: {
      apiKey?: string;
      env?: Record<string, string | undefined>;
      fetchImpl?: typeof fetch;
    } = {},
  ): Promise<string[]> {
    const specs = await this.discoverModelSpecs(providerId, options);
    return Array.from(new Set(specs.map((m) => m.id))).sort();
  }

  /**
   * Like `discoverModels`, keeping what the listing says about each model: its context window, output
   * limit, prices and supported parameters, where the server gives them (#238).
   */
  async discoverModelSpecs(
    providerId: string,
    options: {
      apiKey?: string;
      env?: Record<string, string | undefined>;
      fetchImpl?: typeof fetch;
    } = {},
  ): Promise<DiscoveredModel[]> {
    const provider = this.providers.get(providerId);
    if (!provider) {
      throw new Error(`Unknown provider "${providerId}".`);
    }
    if (!provider.baseUrl) {
      throw new Error(`Provider "${providerId}" has no baseUrl configured for /models discovery.`);
    }
    const url = `${provider.baseUrl.replace(/\/+$/, "")}/models`;
    const fetchFn = options.fetchImpl ?? fetch;
    const response = await fetchFn(url, { method: "GET", headers: this.discoveryHeaders(provider, options) });
    if (!response.ok) {
      throw new Error(
        `Model discovery failed for "${providerId}" (${response.status} ${response.statusText}).`,
      );
    }
    return parseModelListing(await response.json());
  }

  private discoveryHeaders(
    provider: ProviderConfig,
    options: { apiKey?: string; env?: Record<string, string | undefined> },
  ): Record<string, string> {
    const keys = this.resolveApiKeys(provider, options.apiKey, options.env);
    const headers: Record<string, string> = { Accept: "application/json", ...provider.headers };
    if (keys[0] && keys[0] !== LOCAL_GATEWAY_PLACEHOLDER_KEY) {
      headers.Authorization = `Bearer ${keys[0]}`;
    }
    return headers;
  }
}

/**
 * Only ask Ollama's native API where Ollama may be listening: the `ollama` preset, its default port, or this
 * machine. A remote relay never gets requests to paths it did not offer.
 */
function mayBeOllama(provider: ProviderConfig): boolean {
  if (provider.id === "ollama") return true;
  try {
    const url = new URL(provider.baseUrl ?? "");
    return url.port === "11434" || ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  } catch {
    return false;
  }
}

const windowKey = (providerId: string, model: string) => `${providerId}\u0000${model}`;

function tokenCount(raw: unknown): number | undefined {
  return typeof raw === "number" && Number.isFinite(raw) && raw >= 1 ? Math.floor(raw) : undefined;
}

function expandKeyRef(raw: string, env: Record<string, string | undefined>): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith("$") && trimmed.length > 1) {
    const name = trimmed.slice(1).replace(/^\{|\}$/g, "");
    return env[name]?.trim() ?? "";
  }
  return trimmed;
}

function cloneProvider(config: ProviderConfig): ProviderConfig {
  return {
    ...config,
    apiKeys: config.apiKeys ? [...config.apiKeys] : undefined,
    headers: config.headers ? { ...config.headers } : undefined,
    models: config.models ? [...config.models] : undefined,
    contextWindows: config.contextWindows ? { ...config.contextWindows } : undefined,
    imageInputModels: config.imageInputModels ? [...config.imageInputModels] : undefined,
    compat: config.compat
      ? {
          ...config.compat,
          extraBody: config.compat.extraBody ? { ...config.compat.extraBody } : undefined,
        }
      : undefined,
  };
}
