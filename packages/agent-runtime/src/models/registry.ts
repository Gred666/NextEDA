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
   * The context window of a model in tokens: its `contextWindows` entry, else the provider's
   * `defaultContextWindow`, else undefined when none is known.
   */
  contextWindow(providerId: string, model: string): number | undefined {
    const provider = this.providers.get(providerId);
    return tokenCount(provider?.contextWindows?.[model]) ?? tokenCount(provider?.defaultContextWindow);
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
    const provider = this.providers.get(providerId);
    if (!provider) {
      throw new Error(`Unknown provider "${providerId}".`);
    }
    if (!provider.baseUrl) {
      throw new Error(`Provider "${providerId}" has no baseUrl configured for /models discovery.`);
    }
    const keys = this.resolveApiKeys(provider, options.apiKey, options.env);
    const headers: Record<string, string> = {
      Accept: "application/json",
      ...provider.headers,
    };
    if (keys[0] && keys[0] !== LOCAL_GATEWAY_PLACEHOLDER_KEY) {
      headers.Authorization = `Bearer ${keys[0]}`;
    }

    const url = `${provider.baseUrl.replace(/\/+$/, "")}/models`;
    const fetchFn = options.fetchImpl ?? fetch;
    const response = await fetchFn(url, { method: "GET", headers });
    if (!response.ok) {
      throw new Error(
        `Model discovery failed for "${providerId}" (${response.status} ${response.statusText}).`,
      );
    }
    const payload = (await response.json()) as { data?: Array<{ id?: unknown }> };
    const ids = (payload.data ?? [])
      .map((item) => (typeof item.id === "string" ? item.id : ""))
      .filter((id) => id.length > 0);
    return Array.from(new Set(ids)).sort();
  }
}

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
