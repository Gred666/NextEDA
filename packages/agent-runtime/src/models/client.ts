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
 * Direct official SDK transport dispatching across 4 standard wire protocols:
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
        const response = await client.messages.create(
          payload as unknown as Parameters<typeof client.messages.create>[0],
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
        const response = await client.responses.create(
          payload as unknown as Parameters<typeof client.responses.create>[0],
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
        const response = await client.chat.completions.create(
          payload as unknown as Parameters<typeof client.chat.completions.create>[0],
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
