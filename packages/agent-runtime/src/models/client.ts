import Anthropic from "@anthropic-ai/sdk";
import { type Content, type GenerateContentConfig, GoogleGenAI } from "@google/genai";
import OpenAI from "openai";
import { Stream } from "openai/streaming";
import { imageSha256, withholdImages } from "../images.js";
import { messagesOutputLimit } from "./catalog.js";
import {
  decodeAnthropicResponse,
  decodeChatCompletionsResponse,
  decodeGeminiResponse,
  decodeOpenAiResponse,
  encodeAnthropicRequest,
  encodeChatCompletionsRequest,
  encodeGeminiRequest,
  encodeOpenAiRequest,
} from "./codec.js";
import { effortSupport, resolveEffort } from "./effort.js";
import { completeOllamaChat, OLLAMA_DEFAULT_KEEP_ALIVE, OLLAMA_DEFAULT_NUM_CTX } from "./ollama.js";
import { contextOverflow } from "./overflow.js";
import { BUILTIN_PROVIDER_PRESETS, LOCAL_GATEWAY_PLACEHOLDER_KEY, ProviderRegistry } from "./registry.js";
import {
  DEFAULT_WAIT_LIMITS,
  isLocalEndpoint,
  NO_FETCH_TIMEOUT,
  type WaitLimits,
  withinWaitLimit,
} from "./stall.js";
import type {
  AssistantMessage,
  ChatCompletionsCompat,
  ModelTurnInput,
  ProviderConfig,
  StreamDelta,
  TurnTarget,
  WireApi,
} from "./types.js";

export interface ModelTransport {
  complete(input: ModelTurnInput): Promise<AssistantMessage>;
}

/**
 * Direct official SDK transport dispatching across 4 standard wire protocols with
 * native streaming (`onDelta`) and `AbortSignal` cancellation:
 *   - anthropic-messages      (@anthropic-ai/sdk)
 *   - openai-responses        (openai responses.create)
 *   - openai-chat-completions (openai chat.completions.create + reasoning_content compat)
 *   - gemini-generate-content (@google/genai with optional custom baseUrl)
 */
const MAX_CACHED_CLIENTS = 32;

/** The SDK's own bound for a request without streaming: 10 minutes at 128K tokens an hour. */
const MAX_UNSTREAMED_TOKENS = 21_333;

/** Limits and retries are ours (`stall.ts`, `retry.ts`). The SDKs take no "never" for `timeout`: a day. */
const NO_SDK_WAITING = { timeout: 86_400_000, maxRetries: 0, fetchOptions: NO_FETCH_TIMEOUT };

/** 会核对思考块前缀的模型（platform.claude.com「Prefix checks on thinking blocks」，2026-12-23 核对） */
const PREFIX_CHECKED_MODELS = /^claude-(?:(?:fable|mythos)-5-[12]|(?:opus|sonnet)-5-[56]|haiku-5-5)\b/;
/** 随单次请求带给 SDK 的东西 */
type RequestOpts = { signal?: AbortSignal; headers?: Record<string, string> };
const BINDING_BETA = "thinking-binding-controls-2026-08-01";
const withBeta = (existing: string | undefined, beta: string) => (existing ? `${existing},${beta}` : beta);

export class OfficialSdkTransport implements ModelTransport {
  private readonly registry: ProviderRegistry;
  private readonly env: Record<string, string | undefined>;
  private readonly anthropicClients = new Map<string, Anthropic>();
  private readonly openaiClients = new Map<string, OpenAI>();
  private readonly geminiClients = new Map<string, GoogleGenAI>();
  /** (provider, model) pairs whose gateway refused optional fields this session: they are left out (#238). */
  /** Models a strict gateway refused optional fields for: `fields` without them, `stream` also not streamed. */
  private readonly optionalFieldsRefused = new Map<string, "fields" | "stream">();
  /** (provider, model, level) already reported as sent differently. */
  private readonly effortsAdjusted = new Set<string>();

  private readonly waitLimits: WaitLimits;

  constructor(
    options: {
      registry?: ProviderRegistry;
      env?: Record<string, string | undefined>;
      waitLimits?: Partial<WaitLimits>;
    } = {},
  ) {
    this.waitLimits = { ...DEFAULT_WAIT_LIMITS, ...options.waitLimits };
    this.registry = options.registry ?? new ProviderRegistry();
    this.env = options.env ?? process.env;
  }

  /** Swap images for a note when the target model takes none, and say how many were swapped. */
  private withImagesTheModelTakes(input: ModelTurnInput): ModelTurnInput {
    const { provider, model } = input.target;
    if (this.registry.acceptsImages(provider, model)) return input;
    const { history, count } = withholdImages(
      input.history,
      (block) =>
        `[image not sent: model ${model} takes no image input (${block.media_type}, sha256 ${imageSha256(block).slice(0, 12)})]`,
    );
    if (count === 0) return input;
    input.onImagesWithheld?.({ provider, model, count });
    return { ...input, history };
  }

  private getOrCreateClient<T>(cache: Map<string, T>, key: string, factory: () => T): T {
    const existing = cache.get(key);
    if (existing) {
      return existing;
    }
    if (cache.size >= MAX_CACHED_CLIENTS) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) {
        cache.delete(oldest);
      }
    }
    const created = factory();
    cache.set(key, created);
    return created;
  }

  /**
   * One call without streaming, for a gateway that refuses `stream_options` (whose streams carry no usage):
   * the reply goes to `onDelta` whole, after it arrives.
   */
  private async sendChatUnstreamed(
    client: OpenAI,
    payload: Record<string, unknown>,
    input: ModelTurnInput,
    compat: ChatCompletionsCompat,
    reqOpts: RequestOpts,
  ): Promise<AssistantMessage> {
    const { onDelta, ...rest } = input;
    const reply = await this.sendChat(client, payload, rest, compat, reqOpts, false);
    for (const block of reply.blocks) {
      if (block.type === "text" && block.text) onDelta?.({ type: "text_delta", text: block.text });
    }
    return reply;
  }

  /** One chat-completions call, streamed when the caller takes deltas; `streamUsage` asks for usage in the stream. */
  private async sendChat(
    client: OpenAI,
    payload: Record<string, unknown>,
    input: ModelTurnInput,
    compat: ChatCompletionsCompat,
    reqOpts: RequestOpts,
    streamUsage: boolean,
  ): Promise<AssistantMessage> {
    if (input.onDelta) {
      const response = await client.chat.completions
        .create(
          {
            ...payload,
            stream: true,
            ...(streamUsage ? { stream_options: { include_usage: true } } : {}),
          } as unknown as Parameters<typeof client.chat.completions.create>[0],
          reqOpts,
        )
        .asResponse();
      const { stream, sawDone } = watchForDone(response);
      const reasoningField = compat.reasoningField ?? "reasoning_content";
      let content = "";
      let reasoning = "";
      const toolCallsByIdx = new Map<
        number,
        { id: string; type: "function"; function: { name: string; arguments: string } }
      >();
      let usage: Record<string, unknown> | undefined;
      let finishReason: unknown;

      try {
        for await (const chunk of stream as unknown as AsyncIterable<Record<string, unknown>>) {
          if (chunk.usage && typeof chunk.usage === "object") {
            usage = chunk.usage as Record<string, unknown>;
          }
          const choices = Array.isArray(chunk.choices) ? chunk.choices : [];
          const choice = choices[0] as Record<string, unknown> | undefined;
          if (typeof choice?.finish_reason === "string" && choice.finish_reason.length > 0) {
            finishReason = choice.finish_reason;
          }
          const delta = choice?.delta as Record<string, unknown> | undefined;
          if (!delta) continue;
          // A call's arguments are content too, though nothing is shown for them.
          if (Array.isArray(delta.tool_calls)) input.onProgress?.();
          const rawReasoning = delta[reasoningField] ?? delta.reasoning_content ?? delta.reasoning;
          if (typeof rawReasoning === "string" && rawReasoning.length > 0) {
            reasoning += rawReasoning;
            input.onDelta({ type: "thinking_delta", text: rawReasoning });
          }
          if (typeof delta.content === "string" && delta.content.length > 0) {
            content += delta.content;
            input.onDelta({ type: "text_delta", text: delta.content });
          }
          if (Array.isArray(delta.tool_calls)) {
            for (const rawTc of delta.tool_calls) {
              if (!rawTc || typeof rawTc !== "object") continue;
              const tc = rawTc as Record<string, unknown>;
              const idx =
                typeof tc.index === "number"
                  ? tc.index
                  : typeof tc.id === "string" && tc.id.length > 0
                    ? toolCallsByIdx.size
                    : Math.max(0, toolCallsByIdx.size - 1);
              const existing = toolCallsByIdx.get(idx) ?? {
                id: "",
                type: "function" as const,
                function: { name: "", arguments: "" },
              };
              if (typeof tc.id === "string" && tc.id.length > 0) existing.id = tc.id;
              const fn = tc.function as Record<string, unknown> | undefined;
              if (fn) {
                if (typeof fn.name === "string") existing.function.name += fn.name;
                if (typeof fn.arguments === "string") existing.function.arguments += fn.arguments;
              }
              toolCallsByIdx.set(idx, existing);
            }
          }
        }
      } catch (err) {
        throwIfSignalAborted(input.signal);
        throw err;
      }
      // OpenAI SDK Stream silently returns on transport abort; never return truncated output.
      throwIfSignalAborted(input.signal);

      // Some gateways never send a finish reason; `[DONE]` is then what says the reply is all there.
      if (finishReason === undefined && !sawDone()) {
        throw new Error("Chat Completions stream ended without a finish_reason or [DONE].");
      }

      const message: Record<string, unknown> = {
        role: "assistant",
        content: content.length > 0 ? content : null,
      };
      if (reasoning.length > 0) {
        message[reasoningField] = reasoning;
      }
      if (toolCallsByIdx.size > 0) {
        message.tool_calls = [...toolCallsByIdx.entries()].sort(([a], [b]) => a - b).map(([, tc]) => tc);
      }
      const synthesized: Record<string, unknown> = {
        choices: [{ message, finish_reason: finishReason }],
        ...(usage ? { usage } : {}),
      };
      return decodeChatCompletionsResponse(synthesized, input.target.provider, compat);
    }
    const response = await client.chat.completions.create(
      payload as unknown as Parameters<typeof client.chat.completions.create>[0],
      reqOpts,
    );
    return decodeChatCompletionsResponse(
      response as unknown as Record<string, unknown>,
      input.target.provider,
      compat,
    );
  }

  /** The request with the effort the model takes; says once when that is not the one asked for. */
  private withEffortTheModelTakes(
    input: ModelTurnInput,
    wireApi: WireApi,
    compat: ChatCompletionsCompat,
  ): ModelTurnInput {
    const { provider, model, effort: requested, effortInherited: inherited } = input.target;
    const support = effortSupport(
      provider,
      model,
      wireApi,
      compat,
      this.registry.listedEffort(provider, model),
    );
    const { send, changed } = resolveEffort(support, requested, { provider, model, inherited });
    if (support?.adaptiveThinking === false) {
      input = { ...input, target: { ...input.target, adaptiveThinking: false } };
    }
    if (!changed || requested === undefined) return input;
    const key = `${provider}\0${model}\0${requested}`;
    if (!this.effortsAdjusted.has(key)) {
      this.effortsAdjusted.add(key);
      input.onEffortAdjusted?.({ provider, model, requested, ...(send ? { sent: send } : {}) });
    }
    return { ...input, target: { ...input.target, effort: send } };
  }

  /** One request; a `ModelStalledError` when the model stays without content too long. */
  async complete(input: ModelTurnInput): Promise<AssistantMessage> {
    throwIfSignalAborted(input.signal);
    const baseUrl = input.target.baseUrl ?? this.registry.get(input.target.provider)?.baseUrl;
    const limitMs = isLocalEndpoint(baseUrl) ? this.waitLimits.localMs : this.waitLimits.hostedMs;
    return withinWaitLimit(limitMs, input.signal, (signal, onProgress) => {
      const { onDelta } = input;
      const show = (delta: StreamDelta) => {
        onProgress();
        onDelta?.(delta);
      };
      return this.request({ ...input, signal, onProgress, ...(onDelta ? { onDelta: show } : {}) });
    });
  }

  private async request(rawInput: ModelTurnInput): Promise<AssistantMessage> {
    let input = this.withImagesTheModelTakes(rawInput);

    const preset = this.registry.get(input.target.provider);
    const wireApi: WireApi =
      input.target.wireApi ?? preset?.wireApi ?? inferDefaultWireApi(input.target.provider);
    const baseUrl = input.target.baseUrl ?? preset?.baseUrl;
    const compat = { ...preset?.compat, ...input.target.compat };
    input = this.withEffortTheModelTakes(input, wireApi, compat);
    const headers: Record<string, string> = {
      ...preset?.headers,
      ...input.target.headers,
      ...(compat.sessionHeader && input.target.promptCacheKey
        ? { [compat.sessionHeader]: input.target.promptCacheKey }
        : {}),
    };
    const keys = preset
      ? this.registry.resolveApiKeys(preset, input.target.apiKey, this.env)
      : input.target.apiKey
        ? [input.target.apiKey]
        : [];
    const apiKey = keys[0];

    if (!apiKey) {
      // `orcarouter` was the local OrcaRouter Lite before it became the cloud API (#238).
      const moved =
        input.target.provider === "orcarouter"
          ? ' OrcaRouter Lite on this machine is now the "orcarouter-local" preset.'
          : "";
      throw new Error(`Missing API key for provider "${input.target.provider}".${moved}`);
    }

    const headerKeys = Object.keys(headers).sort();
    const sortedHeaders = headerKeys.map((k) => `${k}:${headers[k]}`).join("\n");
    const clientKey = `${wireApi}\0${baseUrl ?? ""}\0${apiKey}\0${sortedHeaders}`;
    const reqOpts: RequestOpts = input.signal ? { signal: input.signal } : {};

    switch (wireApi) {
      case "anthropic-messages": {
        // The Messages API requires a limit, and thinking counts toward it. Without streaming the default
        // stays within what the SDK allows; a caller's larger number is streamed below instead.
        const preferred = messagesOutputLimit(this.registry, input.target.provider, input.target.model);
        const maxTokens =
          input.target.maxTokens ?? (input.onDelta ? preferred : Math.min(preferred, MAX_UNSTREAMED_TOKENS));
        input = { ...input, target: { ...input.target, maxTokens } };
        const client = this.getOrCreateClient(
          this.anthropicClients,
          clientKey,
          () =>
            new Anthropic({
              ...NO_SDK_WAITING,
              streamIdleTimeout: null,
              apiKey,
              baseURL: baseUrl,
              defaultHeaders: headerKeys.length > 0 ? headers : undefined,
            }),
        );
        const payload = encodeAnthropicRequest(input);
        // 我们的历史不是只追加的：折叠会换掉旧轮次，授权插件会换掉工具表。这几个模型默认把因此对不上的
        // 思考块判成 400；让接口丢掉它们。只对官方地址发：网关可能只转正文不转 beta 头
        if (baseUrl === undefined && PREFIX_CHECKED_MODELS.test(input.target.model)) {
          payload.thinking = {
            ...(payload.thinking as Record<string, unknown> | undefined),
            type: "adaptive",
            block_binding: { prefix_mismatch_behavior: "drop_block" },
          };
          reqOpts.headers = { "anthropic-beta": withBeta(headers["anthropic-beta"], BINDING_BETA) };
        }
        // The SDK refuses a request without streaming that could run past 10 minutes.
        if (input.onDelta || maxTokens > MAX_UNSTREAMED_TOKENS) {
          let finalMsg: Record<string, unknown>;
          try {
            const stream = await client.messages.create(
              { ...payload, stream: true } as unknown as Anthropic.MessageCreateParamsStreaming,
              reqOpts,
            );
            finalMsg = await readAnthropicStream(stream, input);
          } catch (err) {
            throwIfSignalAborted(input.signal);
            throw err;
          }
          throwIfSignalAborted(input.signal);
          return decodeAnthropicResponse(finalMsg, input.target.provider);
        }
        const response = await client.messages.create(
          payload as unknown as Parameters<typeof client.messages.create>[0],
          reqOpts,
        );
        return decodeAnthropicResponse(response as unknown as Record<string, unknown>, input.target.provider);
      }
      case "openai-responses": {
        const client = this.getOrCreateClient(
          this.openaiClients,
          clientKey,
          () =>
            new OpenAI({
              ...NO_SDK_WAITING,
              apiKey,
              baseURL: baseUrl,
              defaultHeaders: headerKeys.length > 0 ? headers : undefined,
            }),
        );
        const payload = encodeOpenAiRequest(input);
        if (input.onDelta) {
          const stream = await client.responses.create(
            { ...payload, stream: true } as unknown as Parameters<typeof client.responses.create>[0],
            reqOpts,
          );
          let completed: Record<string, unknown> | undefined;
          let incomplete: Record<string, unknown> | undefined;
          try {
            for await (const event of stream as unknown as AsyncIterable<Record<string, unknown>>) {
              // Not `created` or `in_progress`: those only say the request was taken.
              if (/\.delta$|^response\.output_item\./.test(String(event.type))) input.onProgress?.();
              if (event.type === "response.output_text.delta" && typeof event.delta === "string") {
                if (event.delta.length > 0) {
                  input.onDelta({ type: "text_delta", text: event.delta });
                }
              } else if (
                (event.type === "response.reasoning_summary_text.delta" ||
                  event.type === "response.reasoning_text.delta") &&
                typeof event.delta === "string"
              ) {
                if (event.delta.length > 0) {
                  input.onDelta({ type: "thinking_delta", text: event.delta });
                }
              } else if (
                event.type === "response.completed" &&
                event.response &&
                typeof event.response === "object"
              ) {
                completed = event.response as Record<string, unknown>;
              } else if (
                event.type === "response.incomplete" &&
                event.response &&
                typeof event.response === "object"
              ) {
                incomplete = event.response as Record<string, unknown>;
              } else if (event.type === "response.failed") {
                const resp =
                  event.response && typeof event.response === "object"
                    ? (event.response as Record<string, unknown>)
                    : undefined;
                const errObj =
                  resp?.error && typeof resp.error === "object"
                    ? (resp.error as Record<string, unknown>)
                    : undefined;
                const code = typeof errObj?.code === "string" ? errObj.code : undefined;
                const message =
                  typeof errObj?.message === "string" && errObj.message.length > 0
                    ? errObj.message
                    : "OpenAI Responses stream failed.";
                throw Object.assign(new Error(code ? `${code}: ${message}` : message), {
                  ...(code ? { code } : {}),
                  ...(code === "rate_limit_exceeded"
                    ? { status: 429 }
                    : code === "server_error"
                      ? { status: 500 }
                      : {}),
                });
              }
            }
          } catch (err) {
            throwIfSignalAborted(input.signal);
            throw err;
          }
          // OpenAI SDK Stream silently returns on transport abort; always re-throw AbortError.
          throwIfSignalAborted(input.signal);
          const finalResponse = completed ?? incomplete;
          if (!finalResponse) {
            throw new Error("OpenAI Responses stream ended without a response.completed event.");
          }
          return decodeOpenAiResponse(finalResponse, input.target.provider);
        }
        const response = await client.responses.create(
          payload as unknown as Parameters<typeof client.responses.create>[0],
          reqOpts,
        );
        return decodeOpenAiResponse(response as unknown as Record<string, unknown>, input.target.provider);
      }
      case "openai-chat-completions": {
        const client = this.getOrCreateClient(
          this.openaiClients,
          clientKey,
          () =>
            new OpenAI({
              ...NO_SDK_WAITING,
              apiKey,
              baseURL: baseUrl,
              defaultHeaders: headerKeys.length > 0 ? headers : undefined,
            }),
        );
        const degradable = isGatewayTarget(preset, input.target, baseUrl);
        const key = `${input.target.provider}\0${input.target.model}`;
        let payload = encodeChatCompletionsRequest(input, compat);
        const known = degradable ? this.optionalFieldsRefused.get(key) : undefined;
        if (known) {
          payload = withoutOptionalChatFields(payload, compat).payload;
          return known === "stream"
            ? this.sendChatUnstreamed(client, payload, input, compat, reqOpts)
            : this.sendChat(client, payload, input, compat, reqOpts, true);
        }
        try {
          return await this.sendChat(client, payload, input, compat, reqOpts, true);
        } catch (err) {
          // A strict gateway refusing an optional field (#238): send once more without the optional
          // fields, and remember it for this model. A refusal for length is the agent's to handle.
          if (!degradable || !refusedRequest(err)) throw err;
          throwIfSignalAborted(input.signal);
          const stripped = withoutOptionalChatFields(payload, compat);
          // Not the optional fields after all: report the first refusal, unless a retry says what is wrong now.
          const report = (retryErr: unknown) => (refusedRequest(retryErr) ? err : retryErr);
          const remember = (level: "fields" | "stream", fields: string[], reply: AssistantMessage) => {
            this.optionalFieldsRefused.set(key, level);
            input.onOptionalFieldsDropped?.({
              provider: input.target.provider,
              model: input.target.model,
              fields,
            });
            return reply;
          };
          if (stripped.dropped.length > 0) {
            try {
              // Keep asking for usage in the stream: without it the turn's tokens would go uncounted.
              const reply = await this.sendChat(client, stripped.payload, input, compat, reqOpts, true);
              return remember("fields", stripped.dropped, reply);
            } catch (retryErr) {
              if (!input.onDelta || !refusedRequest(retryErr)) throw report(retryErr);
              throwIfSignalAborted(input.signal);
            }
          } else if (!input.onDelta) {
            throw err;
          }
          // The gateway refuses `stream_options` too. A stream without it reports no usage, so the session's
          // token budget and cost would stop counting: ask without streaming, which always reports usage, and
          // hand the reply to `onDelta` in one piece.
          try {
            const reply = await this.sendChatUnstreamed(client, stripped.payload, input, compat, reqOpts);
            return remember("stream", [...stripped.dropped, "stream_options"], reply);
          } catch (retryErr) {
            throw report(retryErr);
          }
        }
      }
      case "ollama-chat": {
        if (!baseUrl) throw new Error(`Provider "${input.target.provider}" has no base URL for Ollama.`);
        // The window the agent folds to is the window Ollama gets, so nothing is cut off unseen.
        const { provider, model } = input.target;
        const numCtx = Math.min(
          this.registry.contextWindow(provider, model) ?? OLLAMA_DEFAULT_NUM_CTX,
          this.registry.contextLimit(provider, model) ?? Number.POSITIVE_INFINITY,
        );
        return completeOllamaChat(
          input,
          baseUrl,
          apiKey === LOCAL_GATEWAY_PLACEHOLDER_KEY
            ? headers
            : { authorization: `Bearer ${apiKey}`, ...headers },
          { numCtx, keepAlive: compat.ollamaKeepAlive ?? OLLAMA_DEFAULT_KEEP_ALIVE },
          compat.replayReasoning ?? true,
        );
      }
      case "gemini-generate-content": {
        const httpOptions =
          baseUrl || headerKeys.length > 0
            ? {
                ...(baseUrl ? { baseUrl } : {}),
                ...(headerKeys.length > 0 ? { headers } : {}),
              }
            : undefined;
        const ai = this.getOrCreateClient(
          this.geminiClients,
          clientKey,
          () => new GoogleGenAI({ apiKey, httpOptions }),
        );
        const payload = encodeGeminiRequest(input);
        const config: Record<string, unknown> = {
          systemInstruction: payload.systemInstruction,
          thinkingConfig: (payload.generationConfig as { thinkingConfig?: unknown })?.thinkingConfig,
        };
        if (payload.tools !== undefined) {
          config.tools = payload.tools;
        }
        if (input.target.maxTokens !== undefined) {
          config.maxOutputTokens = input.target.maxTokens;
        }
        if (input.signal) {
          config.abortSignal = input.signal;
        }
        if (input.onDelta) {
          const stream = await ai.models.generateContentStream({
            model: input.target.model,
            contents: payload.contents as Content[],
            config: config as GenerateContentConfig,
          });
          const mergedParts: Record<string, unknown>[] = [];
          let usageMetadata: Record<string, unknown> | undefined;
          let finishReason: unknown;
          try {
            for await (const chunk of stream as unknown as AsyncIterable<Record<string, unknown>>) {
              if (chunk.usageMetadata && typeof chunk.usageMetadata === "object") {
                usageMetadata = chunk.usageMetadata as Record<string, unknown>;
              }
              const candidates = Array.isArray(chunk.candidates) ? chunk.candidates : [];
              const first = candidates[0] as Record<string, unknown> | undefined;
              if (
                typeof first?.finishReason === "string" &&
                first.finishReason.length > 0 &&
                first.finishReason !== "FINISH_REASON_UNSPECIFIED"
              ) {
                finishReason = first.finishReason;
              }
              const content = first?.content as Record<string, unknown> | undefined;
              const parts = Array.isArray(content?.parts) ? content.parts : [];
              if (parts.length > 0) input.onProgress?.();
              for (const rawPart of parts) {
                if (!rawPart || typeof rawPart !== "object") continue;
                const part = rawPart as Record<string, unknown>;
                if (typeof part.text === "string") {
                  if (part.thought === true) {
                    if (part.text.length > 0) {
                      input.onDelta({ type: "thinking_delta", text: part.text });
                    }
                    const prev = mergedParts[mergedParts.length - 1];
                    if (prev && prev.thought === true && typeof prev.text === "string") {
                      prev.text = `${prev.text}${part.text}`;
                    } else {
                      mergedParts.push({ ...part });
                    }
                    continue;
                  }
                  if (part.text.length > 0) {
                    input.onDelta({ type: "text_delta", text: part.text });
                  }
                  const prev = mergedParts[mergedParts.length - 1];
                  if (
                    prev &&
                    prev.thought !== true &&
                    typeof prev.text === "string" &&
                    part.thoughtSignature === undefined &&
                    prev.thoughtSignature === undefined
                  ) {
                    prev.text = `${prev.text}${part.text}`;
                  } else {
                    mergedParts.push({ ...part });
                  }
                } else if (part.functionCall) {
                  mergedParts.push({ ...part });
                }
              }
            }
          } catch (err) {
            throwIfSignalAborted(input.signal);
            throw err;
          }
          throwIfSignalAborted(input.signal);
          if (finishReason === undefined) throw new Error("Gemini stream ended without a finishReason.");
          return decodeGeminiResponse(
            {
              candidates: [{ content: { role: "model", parts: mergedParts }, finishReason }],
              ...(usageMetadata ? { usageMetadata } : {}),
            },
            input.target.provider,
          );
        }
        const response = await ai.models.generateContent({
          model: input.target.model,
          contents: payload.contents as Content[],
          config: config as GenerateContentConfig,
        });
        return decodeGeminiResponse(response as unknown as Record<string, unknown>, input.target.provider);
      }
    }
  }
}

/**
 * The events of one Messages stream put back into a message. Not the SDK's `messages.stream()`: it repairs
 * cut-off tool input and throws away the whole reply over malformed input, and the raw text is what tells
 * a whole call from a broken one.
 */
async function readAnthropicStream(
  events: AsyncIterable<Anthropic.RawMessageStreamEvent>,
  { onDelta, onProgress }: ModelTurnInput,
): Promise<Record<string, unknown>> {
  const content: Record<string, unknown>[] = [];
  let usage: Record<string, unknown> = {};
  let stopReason: unknown;
  let ended = false;
  for await (const event of events) {
    // While Claude thinks, thinking deltas without text say so.
    if (event.type.startsWith("content_block")) onProgress?.();
    // A gateway that leaves these out has not told us how the reply ended.
    if (event.type === "message_start") {
      if (!event.message) throw new Error("Anthropic stream did not finish: message_start has no message.");
      usage = { ...event.message.usage };
    } else if (event.type === "content_block_start") {
      content[event.index] = { ...event.content_block };
    } else if (event.type === "content_block_delta") {
      const block = content[event.index];
      if (!block) continue;
      const delta = event.delta;
      // Compatible endpoints may open a block without its empty text.
      if (delta.type === "text_delta") {
        block.text = `${block.text ?? ""}${delta.text}`;
        if (delta.text) onDelta?.({ type: "text_delta", text: delta.text });
      } else if (delta.type === "thinking_delta") {
        block.thinking = `${block.thinking ?? ""}${delta.thinking}`;
        if (delta.thinking) onDelta?.({ type: "thinking_delta", text: delta.thinking });
      } else if (delta.type === "signature_delta") {
        block.signature = delta.signature;
      } else if (delta.type === "input_json_delta") {
        // `input` starts as `{}`; its text replaces it, for the decoder to parse.
        block.input = `${typeof block.input === "string" ? block.input : ""}${delta.partial_json}`;
      }
    } else if (event.type === "message_delta") {
      if (typeof event.delta?.stop_reason === "string" && event.delta.stop_reason.length > 0) {
        stopReason = event.delta.stop_reason;
      }
      // Only the counts this event names: the others stand as the first event gave them.
      for (const [name, value] of Object.entries(event.usage ?? {})) if (value != null) usage[name] = value;
    } else if (event.type === "message_stop") {
      ended = true;
    }
  }
  // The SDK's stream returns quietly when the connection ends early.
  if (!ended) throw new Error("Anthropic stream ended without a message_stop event.");
  if (!stopReason) throw new Error("Anthropic stream ended without a stop_reason.");
  return { content, stop_reason: stopReason, usage };
}

/** The SDK's stream over `response`, noting whether its closing `data: [DONE]` line went by. */
function watchForDone(response: Response): { stream: Stream<unknown>; sawDone: () => boolean } {
  let done = false;
  let tail = "";
  const decoder = new TextDecoder();
  const watched = response.body?.pipeThrough(
    new TransformStream<Uint8Array, Uint8Array>({
      transform(chunk, controller) {
        const text = tail + decoder.decode(chunk, { stream: true });
        // At the start of a line: the same words inside a reply are inside one line of JSON.
        done ||= /(^|\n)data: ?\[DONE\]/.test(text);
        tail = text.slice(-16);
        controller.enqueue(chunk);
      },
    }),
  );
  const stream = Stream.fromSSEResponse(new Response(watched, response), new AbortController());
  return { stream, sawDone: () => done };
}

function inferDefaultWireApi(provider: string): WireApi {
  if (provider === "anthropic") return "anthropic-messages";
  if (provider === "openai") return "openai-responses";
  if (provider === "gemini") return "gemini-generate-content";
  return "openai-chat-completions";
}

function throwIfSignalAborted(signal?: AbortSignal): void {
  if (!signal?.aborted) return;
  const reason = signal.reason;
  if (reason instanceof Error && (reason.name === "AbortError" || reason.name === "APIUserAbortError")) {
    throw reason;
  }
  const err = new Error(
    reason instanceof Error ? reason.message : typeof reason === "string" ? reason : "Operation aborted.",
  );
  err.name = "AbortError";
  throw err;
}

/**
 * Whether a chat-completions target is a gateway or proxy (#238): a preset marked `gateway`, a provider the
 * registry does not ship, or a shipped vendor pointed at another address. A vendor's own endpoint is not:
 * the optional fields sent there are the ones it documents.
 */
export function isGatewayTarget(
  preset: ProviderConfig | undefined,
  target: TurnTarget,
  baseUrl: string | undefined,
): boolean {
  if (!preset) return true;
  if (preset.gateway) return true;
  const shipped = BUILTIN_PROVIDER_PRESETS.find((p) => p.id === preset.id);
  if (!shipped) return true;
  return (target.baseUrl ?? baseUrl) !== shipped.baseUrl;
}

/** Request fields a chat-completions request carries that the call works without. */
const OPTIONAL_CHAT_FIELDS = [
  "reasoning_effort",
  "prompt_cache_options",
  "prompt_cache_key",
  "session_id",
  "parallel_tool_calls",
  // OpenRouter's automatic cache mark for Anthropic models, at the top level of the request.
  "cache_control",
];

/**
 * The request without its optional fields (#238): the effort, cache and session hints, the provider-specific
 * extra fields of `compat.extraBody`, and `cache_control` marks inside messages. Model, messages, tools and
 * the token limit stay. Returns what was dropped, in a stable order.
 */
/** A 400 that is not about length: possibly an optional field the gateway does not take. */
function refusedRequest(err: unknown): boolean {
  return (err as { status?: unknown })?.status === 400 && !contextOverflow(err);
}

export function withoutOptionalChatFields(
  payload: Record<string, unknown>,
  compat: ChatCompletionsCompat = {},
): { payload: Record<string, unknown>; dropped: string[] } {
  const out: Record<string, unknown> = { ...payload };
  const dropped: string[] = [];
  for (const field of [...OPTIONAL_CHAT_FIELDS, ...Object.keys(compat.extraBody ?? {})]) {
    if (
      field in out &&
      !["model", "messages", "tools", "max_tokens", "max_completion_tokens"].includes(field)
    ) {
      delete out[field];
      if (!dropped.includes(field)) dropped.push(field);
    }
  }
  if (Array.isArray(out.messages)) {
    let marks = false;
    const strip = (value: unknown): unknown => {
      if (Array.isArray(value)) return value.map(strip);
      if (!value || typeof value !== "object") return value;
      const rec: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value)) {
        if (k === "cache_control") marks = true;
        else rec[k] = strip(v);
      }
      return rec;
    };
    out.messages = strip(out.messages);
    if (marks && !dropped.includes("cache_control")) dropped.push("cache_control");
  }
  return { payload: out, dropped };
}
