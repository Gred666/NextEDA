import type { EffortSupport } from "./effort.js";
import type { ProviderConfig } from "./types.js";

export const LOCAL_GATEWAY_PLACEHOLDER_KEY = "nexteda-local-gateway";
/**
 * `num_ctx` sent on Ollama's native route when nothing states a window (#238): big enough for the system
 * prompt and tools, small enough for most GPUs. Here and not in `ollama.ts`, because the testcases load this
 * file straight from source, where a value import of another module would not resolve.
 */
export const OLLAMA_DEFAULT_NUM_CTX = 32_768;

/**
 * The window assumed for a model nothing else knows on an endpoint we don't ship or a gateway (#238): a
 * custom relay or local server, a shipped vendor pointed at another address, an unlisted gateway model.
 * Too small only folds early; too large lets the server cut the prompt or refuse it.
 */
export const UNKNOWN_MODEL_WINDOW = 32_768;

/**
 * A static table of model windows, asked after a stated and a read window and before the provider's
 * `defaultContextWindow` (#238). `catalog.ts` installs the models.dev snapshot as the default; this module
 * imports nothing, because the test-case runner loads it straight from source.
 */
export type ModelCatalog = (
  providerId: string,
  model: string,
  provider: ProviderConfig | undefined,
) => number | undefined;

let defaultModelCatalog: ModelCatalog | undefined;

/** Set the catalog every registry asks unless it was given its own (`ProviderRegistry.useCatalog`). */
export function setDefaultModelCatalog(catalog: ModelCatalog | undefined): void {
  defaultModelCatalog = catalog;
}
/**
 * The smallest window a listing or a refusal is believed for (the desktop settings take the same floor):
 * the system prompt and tool schemas alone are larger, so a smaller figure is a placeholder or a misread,
 * and acting on it would fold every turn to nothing.
 */
const MIN_PLAUSIBLE_WINDOW = 1_024;
/**
 * Longest prompts from the vendors' model pages (developers.openai.com/api/docs/models, read 2026-12-24),
 * for the vendor whose listing gives none. A stated or listed window comes before these.
 */
const PUBLISHED_WINDOWS: Readonly<Record<string, Readonly<Record<string, number>>>> = {
  openai: {
    "gpt-6.3-astra": 922_000,
    "gpt-6.2-sol": 922_000,
    "gpt-6.1-terra": 922_000,
    "gpt-6-luna": 922_000,
  },
};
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
      thinkingOffBody: { thinking: { type: "disabled" } },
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
      // the levels each takes are in effort.ts.
      reasoningEffortModels: ["qwen3.8-", "qwen4-"],
      thinkingOffBody: { enable_thinking: false },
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
    gateway: true,
    name: "Magpie Local Gateway",
    wireApi: "openai-chat-completions",
    baseUrl: "http://127.0.0.1:3425/v1",
    allowEmptyKey: true,
    compat: { reasoningField: "reasoning_content", replayReasoning: true, sessionHeader: "X-Magpie-Session" },
  },
  {
    // The same gateway's Anthropic Messages endpoint (`/v1/messages`, per its reference read 2026-12-23):
    // the request passes straight through to an Anthropic vendor, cache marks included.
    id: "magpie-anthropic",
    gateway: true,
    name: "Magpie Local Gateway (Anthropic Messages)",
    wireApi: "anthropic-messages",
    baseUrl: "http://127.0.0.1:3425",
    allowEmptyKey: true,
    compat: { sessionHeader: "X-Magpie-Session" },
  },
  {
    // OrcaRouter's cloud API (base URL as in its integrations, read 2026-12-23). `orcarouter/auto` picks an
    // upstream provider per request; the lead warns about it (route_warning).
    id: "orcarouter",
    gateway: true,
    name: "OrcaRouter Cloud",
    wireApi: "openai-chat-completions",
    baseUrl: "https://api.orcarouter.ai/v1",
    apiKeys: ["$ORCAROUTER_API_KEY"],
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    // Self-hosted OrcaRouter Lite; its docs give no default port, so 3000 is a guess to override with baseUrl.
    id: "orcarouter-local",
    gateway: true,
    name: "OrcaRouter Lite (local)",
    wireApi: "openai-chat-completions",
    baseUrl: "http://127.0.0.1:3000/v1",
    allowEmptyKey: true,
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
  {
    id: "openrouter",
    gateway: true,
    name: "OpenRouter",
    wireApi: "openai-chat-completions",
    baseUrl: "https://openrouter.ai/api/v1",
    apiKeys: ["$OPENROUTER_API_KEY"],
    // Sticky routing and cache marks as OpenRouter's prompt-caching guide gives them (read 2026-12-23):
    // `session_id` at the top level; Anthropic models take `cache_control` at the root, Gemini and Qwen
    // in a content block; OpenAI and DeepSeek cache by themselves.
    compat: {
      reasoningField: "reasoning",
      replayReasoning: true,
      sessionField: "session_id",
      cacheControlModels: {
        root: ["anthropic/", "~anthropic/"],
        lastMessage: ["google/", "~google/", "qwen/"],
      },
    },
  },
  {
    id: "ollama",
    gateway: true,
    name: "Ollama (Local)",
    // Native /api/chat (#238): it carries num_ctx, which the OpenAI-compatible endpoint can't. The base URL
    // keeps `/v1` so model listing (`/v1/models`) works; the native calls go to its root.
    wireApi: "ollama-chat",
    baseUrl: "http://127.0.0.1:11434/v1",
    allowEmptyKey: true,
    defaultContextWindow: OLLAMA_DEFAULT_NUM_CTX,
    compat: { reasoningField: "reasoning_content", replayReasoning: true },
  },
];

export class ProviderRegistry {
  private readonly providers = new Map<string, ProviderConfig>();
  /** Windows read from the provider's own endpoints (`detectContextWindows`), by `provider\u0000model`. */
  private readonly detected = new Map<string, number>();
  /** Thinking levels read from the provider's listing, by the same key. */
  private readonly listedEfforts = new Map<string, EffortSupport>();
  /** Output limits read from the provider's listing, by the same key. */
  private readonly listedOutputs = new Map<string, number>();
  /** Upper bounds the server proved by refusing a request as too long (`capContextWindow`). */
  private readonly caps = new Map<string, number>();
  /** This registry's catalog; undefined asks the default one, null asks none. */
  private catalog: ModelCatalog | null | undefined;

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

  /** Ask this catalog instead of the default one; null asks none (tests, or to rely on stated windows only). */
  useCatalog(catalog: ModelCatalog | null): void {
    this.catalog = catalog;
  }

  /**
   * The context window of a model in tokens (#238), first found of: its `contextWindows` entry (what the
   * user states), the window read from the provider's endpoints, the vendor's published window, the catalog
   * (the models.dev snapshot), the limit the user set for it (they know the model better than a default
   * guess), the provider's `defaultContextWindow`, and `UNKNOWN_MODEL_WINDOW` on an endpoint we don't ship
   * or a gateway. Undefined for a shipped vendor's own endpoint with a model none of these know (the 80K /
   * 30K fold marks apply). A window the server proved smaller by refusing a request caps all of them.
   */
  contextWindow(providerId: string, model: string): number | undefined {
    const provider = this.providers.get(providerId);
    const key = windowKey(providerId, model);
    const stated =
      this.statedKnownWindow(providerId, model) ??
      this.contextLimit(providerId, model) ??
      tokenCount(provider?.defaultContextWindow) ??
      (provider && !isUnknownEndpoint(provider) ? undefined : UNKNOWN_MODEL_WINDOW);
    const cap = this.caps.get(key);
    return cap === undefined ? stated : Math.min(stated ?? cap, cap);
  }

  private statedKnownWindow(providerId: string, model: string): number | undefined {
    const provider = this.providers.get(providerId);
    const catalog = this.catalog === undefined ? defaultModelCatalog : this.catalog;
    return (
      tokenCount(provider?.contextWindows?.[model]) ??
      this.detected.get(windowKey(providerId, model)) ??
      PUBLISHED_WINDOWS[providerId]?.[model] ??
      tokenCount(catalog?.(providerId, model, provider))
    );
  }

  /** The window someone stated, served, published, or proved by refusal: `contextWindow` without fallback guesses. */
  knownWindow(providerId: string, model: string): number | undefined {
    const stated = this.statedKnownWindow(providerId, model);
    const cap = this.caps.get(windowKey(providerId, model));
    return cap === undefined ? stated : Math.min(stated ?? cap, cap);
  }

  /** How much context the user wants used for this model, if they said (`contextLimits`). */
  contextLimit(providerId: string, model: string): number | undefined {
    return tokenCount(this.providers.get(providerId)?.contextLimits?.[model]);
  }

  /**
   * Lower a model's window after the server refused a request as too long. Caps only go down: a later,
   * larger cap is ignored, and so is one under MIN_PLAUSIBLE_WINDOW. Returns the window in effect afterwards.
   */
  capContextWindow(providerId: string, model: string, tokens: number): number | undefined {
    const raw = tokenCount(tokens);
    const cap = raw !== undefined && raw >= MIN_PLAUSIBLE_WINDOW ? raw : undefined;
    const key = windowKey(providerId, model);
    const old = this.caps.get(key);
    if (cap !== undefined && (old === undefined || cap < old)) this.caps.set(key, cap);
    return this.contextWindow(providerId, model);
  }

  /**
   * Remember a window read from the provider's own endpoints (`detectContextWindows` in `discovery.ts`).
   * It ranks below a stated `contextWindows` entry and above `defaultContextWindow`. A window under
   * MIN_PLAUSIBLE_WINDOW is not believed; returns whether it was kept.
   */
  rememberDetectedWindow(providerId: string, model: string, tokens: number): boolean {
    const n = tokenCount(tokens);
    if (n === undefined || n < MIN_PLAUSIBLE_WINDOW) return false;
    this.detected.set(windowKey(providerId, model), n);
    return true;
  }

  rememberListedOutput(providerId: string, model: string, tokens: number): void {
    const n = tokenCount(tokens);
    if (n !== undefined) this.listedOutputs.set(windowKey(providerId, model), n);
  }

  listedOutput(providerId: string, model: string): number | undefined {
    return this.listedOutputs.get(windowKey(providerId, model));
  }

  rememberListedEffort(providerId: string, model: string, support: EffortSupport): void {
    this.listedEfforts.set(windowKey(providerId, model), support);
  }

  listedEffort(providerId: string, model: string): EffortSupport | undefined {
    return this.listedEfforts.get(windowKey(providerId, model));
  }

  /**
   * Query an OpenAI-compatible gateway's `GET {baseUrl}/models` endpoint to dynamically list models.
   * `discoverModelSpecs` in `discovery.ts` keeps what the listing says about each model as well.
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
    const url = `${provider.baseUrl.replace(/\/+$/, "")}/models`;
    const fetchFn = options.fetchImpl ?? fetch;
    const response = await fetchFn(url, { method: "GET", headers: this.discoveryHeaders(provider, options) });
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

  /** Request headers for a provider's discovery endpoints: its own headers and its first key as bearer. */
  discoveryHeaders(
    provider: ProviderConfig,
    options: { apiKey?: string; env?: Record<string, string | undefined> } = {},
  ): Record<string, string> {
    const keys = this.resolveApiKeys(provider, options.apiKey, options.env);
    const headers: Record<string, string> = { Accept: "application/json", ...provider.headers };
    if (keys[0] && keys[0] !== LOCAL_GATEWAY_PLACEHOLDER_KEY) {
      headers.Authorization = `Bearer ${keys[0]}`;
    }
    return headers;
  }
}

const windowKey = (providerId: string, model: string) => `${providerId}\u0000${model}`;

/**
 * Whether nothing we ship vouches for a provider's models: a provider we don't ship, a shipped one pointed
 * at another address, or a gateway preset (whose models are whatever it relays).
 */
export function isUnknownEndpoint(provider: ProviderConfig): boolean {
  const shipped = BUILTIN_PROVIDER_PRESETS.find((p) => p.id === provider.id);
  return !shipped || provider.gateway === true || provider.baseUrl !== shipped.baseUrl;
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
    contextLimits: config.contextLimits ? { ...config.contextLimits } : undefined,
    imageInputModels: config.imageInputModels ? [...config.imageInputModels] : undefined,
    compat: config.compat
      ? {
          ...config.compat,
          extraBody: config.compat.extraBody ? { ...config.compat.extraBody } : undefined,
        }
      : undefined,
  };
}
