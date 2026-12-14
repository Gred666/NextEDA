import Anthropic from "@anthropic-ai/sdk";
import { type Content, type GenerateContentConfig, GoogleGenAI } from "@google/genai";
import OpenAI from "openai";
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
import { ProviderRegistry } from "./registry.js";
import type { AssistantMessage, ModelTurnInput, WireApi } from "./types.js";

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

export class OfficialSdkTransport implements ModelTransport {
  private readonly registry: ProviderRegistry;
  private readonly env: Record<string, string | undefined>;
  private readonly anthropicClients = new Map<string, Anthropic>();
  private readonly openaiClients = new Map<string, OpenAI>();
  private readonly geminiClients = new Map<string, GoogleGenAI>();

  constructor(options: { registry?: ProviderRegistry; env?: Record<string, string | undefined> } = {}) {
    this.registry = options.registry ?? new ProviderRegistry();
    this.env = options.env ?? process.env;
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

  async complete(input: ModelTurnInput): Promise<AssistantMessage> {
    input.signal?.throwIfAborted();

    const preset = this.registry.get(input.target.provider);
    const wireApi: WireApi =
      input.target.wireApi ?? preset?.wireApi ?? inferDefaultWireApi(input.target.provider);
    const baseUrl = input.target.baseUrl ?? preset?.baseUrl;
    const headers = { ...preset?.headers, ...input.target.headers };
    const compat = { ...preset?.compat, ...input.target.compat };
    const keys = preset
      ? this.registry.resolveApiKeys(preset, input.target.apiKey, this.env)
      : input.target.apiKey
        ? [input.target.apiKey]
        : [];
    const apiKey = keys[0];

    if (!apiKey) {
      throw new Error(`Missing API key for provider "${input.target.provider}".`);
    }

    const headerKeys = Object.keys(headers).sort();
    const sortedHeaders = headerKeys.map((k) => `${k}:${headers[k]}`).join("\n");
    const clientKey = `${wireApi}\0${baseUrl ?? ""}\0${apiKey}\0${sortedHeaders}`;
    const reqOpts = input.signal ? { signal: input.signal } : undefined;

    switch (wireApi) {
      case "anthropic-messages": {
        const client = this.getOrCreateClient(
          this.anthropicClients,
          clientKey,
          () =>
            new Anthropic({
              apiKey,
              baseURL: baseUrl,
              defaultHeaders: headerKeys.length > 0 ? headers : undefined,
            }),
        );
        const payload = encodeAnthropicRequest(input);
        if (input.onDelta) {
          const onDelta = input.onDelta;
          const stream = client.messages.stream(
            payload as unknown as Parameters<typeof client.messages.stream>[0],
            reqOpts,
          );
          stream.on("text", (text) => onDelta({ type: "text_delta", text }));
          stream.on("thinking", (thinking) => onDelta({ type: "thinking_delta", text: thinking }));
          const finalMsg = await stream.finalMessage();
          return decodeAnthropicResponse(
            finalMsg as unknown as Record<string, unknown>,
            input.target.provider,
          );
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
          for await (const event of stream as unknown as AsyncIterable<Record<string, unknown>>) {
            if (event.type === "response.output_text.delta" && typeof event.delta === "string") {
              input.onDelta({ type: "text_delta", text: event.delta });
            } else if (
              event.type === "response.reasoning_summary_text.delta" &&
              typeof event.delta === "string"
            ) {
              input.onDelta({ type: "thinking_delta", text: event.delta });
            } else if (
              event.type === "response.completed" &&
              event.response &&
              typeof event.response === "object"
            ) {
              completed = event.response as Record<string, unknown>;
            }
          }
          if (!completed) {
            throw new Error("OpenAI Responses stream ended without a response.completed event.");
          }
          return decodeOpenAiResponse(completed, input.target.provider);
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
              apiKey,
              baseURL: baseUrl,
              defaultHeaders: headerKeys.length > 0 ? headers : undefined,
            }),
        );
        const payload = encodeChatCompletionsRequest(input, compat);
        if (input.onDelta) {
          const stream = await client.chat.completions.create(
            {
              ...payload,
              stream: true,
              stream_options: { include_usage: true },
            } as unknown as Parameters<typeof client.chat.completions.create>[0],
            reqOpts,
          );
          const reasoningField = compat.reasoningField ?? "reasoning_content";
          let content = "";
          let reasoning = "";
          const toolCallsByIdx = new Map<
            number,
            { id: string; type: "function"; function: { name: string; arguments: string } }
          >();
          let usage: Record<string, unknown> | undefined;

          for await (const chunk of stream as unknown as AsyncIterable<Record<string, unknown>>) {
            if (chunk.usage && typeof chunk.usage === "object") {
              usage = chunk.usage as Record<string, unknown>;
            }
            const choices = Array.isArray(chunk.choices) ? chunk.choices : [];
            const delta = (choices[0] as Record<string, unknown> | undefined)?.delta as
              | Record<string, unknown>
              | undefined;
            if (!delta) continue;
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
                const idx = typeof tc.index === "number" ? tc.index : toolCallsByIdx.size;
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
            choices: [{ message }],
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
          for await (const chunk of stream as unknown as AsyncIterable<Record<string, unknown>>) {
            if (chunk.usageMetadata && typeof chunk.usageMetadata === "object") {
              usageMetadata = chunk.usageMetadata as Record<string, unknown>;
            }
            const candidates = Array.isArray(chunk.candidates) ? chunk.candidates : [];
            const first = candidates[0] as Record<string, unknown> | undefined;
            const content = first?.content as Record<string, unknown> | undefined;
            const parts = Array.isArray(content?.parts) ? content.parts : [];
            for (const rawPart of parts) {
              if (!rawPart || typeof rawPart !== "object") continue;
              const part = rawPart as Record<string, unknown>;
              if (typeof part.text === "string") {
                if (part.thought === true) {
                  input.onDelta({ type: "thinking_delta", text: part.text });
                  continue;
                }
                input.onDelta({ type: "text_delta", text: part.text });
                const prev = mergedParts[mergedParts.length - 1];
                if (
                  prev &&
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
          return decodeGeminiResponse(
            {
              candidates: [{ content: { role: "model", parts: mergedParts } }],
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

function inferDefaultWireApi(provider: string): WireApi {
  if (provider === "anthropic") return "anthropic-messages";
  if (provider === "openai") return "openai-responses";
  if (provider === "gemini") return "gemini-generate-content";
  return "openai-chat-completions";
}
