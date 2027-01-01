export type BuiltinProvider = "anthropic" | "openai" | "gemini";
export type ProviderName = string;
/** Every level some vendor names; which of them a model takes is in `effort.ts`. */
export type ReasoningEffort = "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

export type WireApi =
  | "anthropic-messages"
  | "openai-responses"
  | "openai-chat-completions"
  | "gemini-generate-content"
  /** Ollama's native `POST /api/chat`, which takes `options.num_ctx` and `keep_alive` (#238). */
  | "ollama-chat";

/**
 * Token counts normalized across vendors so totals and costs add up the same way for every provider.
 */
export interface TokenUsage {
  /** Every prompt token processed, including `cacheReadTokens` and `cacheCreationTokens`. */
  inputTokens: number;
  /** Every generated token, including `reasoningTokens`. */
  outputTokens: number;
  /** Part of `inputTokens` served from the prompt cache. */
  cacheReadTokens?: number;
  /** Part of `inputTokens` written to the prompt cache (Anthropic, DashScope). */
  cacheCreationTokens?: number;
  /** Part of `outputTokens` spent on reasoning or thinking. */
  reasoningTokens?: number;
  /**
   * In a sum only: the `inputTokens` of the requests that reported `cacheReadTokens`, so a hit rate is not
   * diluted by requests whose vendor says nothing about the cache (see `cacheHitRate`).
   */
  cacheReportedInputTokens?: number;
}

export type StreamDelta = { type: "text_delta"; text: string } | { type: "thinking_delta"; text: string };

export interface ChatCompletionsCompat {
  /** Response/request field carrying reasoning text (e.g. "reasoning_content" for DeepSeek/Qwen/Kimi/MiniMax). */
  reasoningField?: "reasoning_content" | "reasoning";
  /** Echo same-provider reasoning text back on multi-turn tool-call loops. Defaults to true. */
  replayReasoning?: boolean;
  /**
   * Model-name prefixes that take the standard top-level `reasoning_effort` field. Other models get
   * no effort field: endpoints only document it for the families listed here.
   */
  reasoningEffortModels?: string[];
  /** Optional provider-specific body fields (e.g. `{ enable_thinking: true }` for DashScope Qwen). */
  extraBody?: Record<string, unknown>;
  /** Body fields that turn thinking off, sent in place of `reasoning_effort` for effort `none`. */
  thinkingOffBody?: Record<string, unknown>;
  /** Token limit key expected by the endpoint. Defaults to "max_tokens". */
  maxTokensField?: "max_tokens" | "max_completion_tokens";
  /**
   * Model-name prefixes that take DashScope's automatic cache breakpoint (`prompt_cache_options`, mode
   * `implicit`): the endpoint sets one breakpoint at the end of the input, which also covers tool rounds.
   * Sent unless the target's `promptCache` is `false`; a `promptCacheTtl` of `1h` adds `ttl: "1h"`.
   */
  autoPromptCacheModels?: string[];
  /**
   * Top-level request field that carries the session's stable key (the target's `promptCacheKey`), so a
   * gateway keeps a conversation on one upstream provider and its prompt cache (#238). OpenRouter:
   * `session_id`, at most 256 characters; without it, it hashes the first messages, which folding changes.
   */
  sessionField?: "session_id";
  /**
   * Request header that carries the same key (#238). Magpie: `X-Magpie-Session`, which its reference names as
   * the session header it groups requests by; it keeps a conversation on one account by itself as well.
   */
  sessionHeader?: string;
  /**
   * Model-name prefixes that take an explicit `cache_control` mark through this gateway (#238), unless the
   * target's `promptCache` is `false`: `root` puts `{ type: "ephemeral" }` at the top of the request
   * (OpenRouter's automatic mode for Anthropic models; `promptCacheTtl` `1h` adds `ttl: "1h"`); `lastMessage`
   * marks the last block of the last user, tool or system message (Gemini and Qwen, which take a mark in a
   * content block).
   */
  cacheControlModels?: { root?: string[]; lastMessage?: string[] };
  /**
   * `ollama-chat` only: how long Ollama keeps the model loaded after a request (`keep_alive`, e.g. `"30m"`,
   * `-1` for always, `0` to unload). Defaults to 30 minutes, so the model and its cache outlast a pause.
   */
  ollamaKeepAlive?: string | number;
}

export interface ProviderConfig {
  id: string;
  name: string;
  wireApi: WireApi;
  baseUrl?: string;
  /**
   * Model-name prefixes that take image input. When set, images in a request to any other model of
   * this provider are replaced with a text note saying so (and reported through `onImagesWithheld`);
   * when unset, every model is assumed to take images.
   */
  imageInputModels?: string[];
  /** One or more literal keys or "$ENV_VAR" references rotated on rate-limit retries. */
  apiKeys?: string[];
  /** Local gateways (Magpie / OrcaRouter Lite / Ollama) may work without a real cloud key. */
  allowEmptyKey?: boolean;
  headers?: Record<string, string>;
  /**
   * A gateway or proxy in front of other vendors' models (OpenRouter, Magpie, OrcaRouter, Ollama…). On a
   * chat-completions request it refuses with HTTP 400, optional fields are dropped and the request is
   * sent once more (#238). A provider the registry does not ship counts as one.
   */
  gateway?: boolean;
  models?: string[];
  /**
   * Context window in tokens by model id, as the vendor or the user states it. The agents fold their
   * history by it (60% of the window, at most 80K); a model without an entry keeps the default marks.
   */
  contextWindows?: Record<string, number>;
  /**
   * How much of a model's context the user wants used before the history is folded, in tokens by model id.
   * Also stands for the window of a model nothing else is known about.
   */
  contextLimits?: Record<string, number>;
  /**
   * Window in tokens for this provider's models that have no `contextWindows` entry. For endpoints whose
   * models are unknown (a custom relay, a local server), a conservative guess beats the 80K default marks,
   * which a 32K model overflows before it folds (#238).
   */
  defaultContextWindow?: number;
  compat?: ChatCompletionsCompat;
}

export interface ToolAnnotations {
  /** What people are shown instead of the name, in the words of whoever made the tool. */
  title?: string;
  readOnlyHint?: boolean;
  destructiveHint?: boolean;
  idempotentHint?: boolean;
  openWorldHint?: boolean;
}

export interface ToolSpec {
  name: string;
  description: string;
  input_schema: Record<string, unknown>;
  annotations?: ToolAnnotations;
}

export interface TextBlock {
  type: "text";
  text: string;
  sig?: string;
}

export interface ImageBlock {
  type: "image";
  media_type: string;
  data: string;
}

export interface ToolResultBlock {
  type: "tool_result";
  call_id: string;
  name: string;
  is_error: boolean;
  blocks: Array<TextBlock | ImageBlock>;
}

export interface ThinkingBlock {
  type: "thinking";
  payload: Record<string, unknown>;
}

export interface ToolCallBlock {
  type: "tool_call";
  id: string;
  name: string;
  arguments: Record<string, unknown>;
  sig?: string;
  native?: Record<string, unknown>;
  /** The call did not arrive whole: it is not run, and this is what the model is told. */
  broken?: string;
}

export type UserBlock = TextBlock | ImageBlock | ToolResultBlock;
export type AssistantBlock = ThinkingBlock | TextBlock | ToolCallBlock;

export interface UserMessage {
  role: "user";
  blocks: UserBlock[];
}

export interface AssistantMessage {
  role: "assistant";
  origin: ProviderName;
  blocks: AssistantBlock[];
  usage?: TokenUsage;
  /** The reply stopped at the output limit, not because the model was done. */
  cutOff?: boolean;
}

export type NeutralMessage = UserMessage | AssistantMessage;

export type PromptCacheTtl = "5m" | "1h" | "mixed";

export interface TurnTarget {
  provider: ProviderName;
  model: string;
  /** Undefined leaves the effort out of the request: the model uses its own default. */
  effort?: ReasoningEffort;
  /** `effort` was taken over from another model, not picked for this one (see `resolveEffort`). */
  effortInherited?: boolean;
  /** `false`: the model's listing says it takes no adaptive thinking (Anthropic). */
  adaptiveThinking?: boolean;
  wireApi?: WireApi;
  apiKey?: string;
  baseUrl?: string;
  headers?: Record<string, string>;
  compat?: ChatCompletionsCompat;
  maxTokens?: number;
  /**
   * Prompt-cache breakpoints: Anthropic marks on tools, system and the history tail, and DashScope's
   * automatic breakpoint for the models in `compat.autoPromptCacheModels`. On unless `false`.
   */
  promptCache?: boolean;
  /**
   * Lifetime of the Anthropic breakpoints (official `anthropic` provider only) and of DashScope's automatic
   * breakpoint (`1h` gives one hour, anything else the endpoint's 5 minutes; one lifetime per request):
   * `5m` all short, `1h` all long, `mixed` (default) long for tools and system, short for the history tail.
   * A 1-hour entry must come before any 5-minute one, which `mixed` and `1h` respect by construction.
   */
  promptCacheTtl?: PromptCacheTtl;
  /** OpenAI `prompt_cache_key`: related requests with the same key are routed to the same cache. */
  promptCacheKey?: string;
  /**
   * Extra top-level OpenAI Responses fields for cache retention, passed through as given
   * (e.g. `{ prompt_cache_retention: "24h" }` or `{ prompt_cache_options: { ttl: "12h" } }`):
   * which one a model takes depends on its version, so the caller decides.
   */
  openaiCacheParams?: Record<string, unknown>;
}

export interface ModelTurnInput {
  target: TurnTarget;
  system: string;
  tools: ToolSpec[];
  history: NeutralMessage[];
  signal?: AbortSignal;
  onDelta?: (delta: StreamDelta) => void;
  /** Set by the transport for its wire readers: content arrived that `onDelta` does not carry. */
  onProgress?: () => void;
  /** Called when the target model takes no image input and `count` images were replaced with a note. */
  onImagesWithheld?: (info: ImagesWithheld) => void;
  /**
   * Called once per (provider, model) when a gateway refused a request over optional fields and the
   * request went through without them (#238); later requests to that model leave them out.
   */
  onOptionalFieldsDropped?: (info: OptionalFieldsDropped) => void;
  /** Called once per (provider, model, level) when the level sent is not the one asked for. */
  onEffortAdjusted?: (info: EffortAdjusted) => void;
}

export interface EffortAdjusted {
  provider: string;
  model: string;
  requested: ReasoningEffort;
  /** Undefined: no effort was sent, so the model used its default. */
  sent?: ReasoningEffort;
}

export interface OptionalFieldsDropped {
  provider: string;
  model: string;
  /** The request fields left out, e.g. `stream_options`, `reasoning_effort`, `enable_thinking`. */
  fields: string[];
}

export interface ImagesWithheld {
  provider: string;
  model: string;
  count: number;
}
