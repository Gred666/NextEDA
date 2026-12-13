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
export class OfficialSdkTransport implements ModelTransport {
  private readonly registry: ProviderRegistry;
  private readonly env: Record<string, string | undefined>;

  constructor(options: { registry?: ProviderRegistry; env?: Record<string, string | undefined> } = {}) {
    this.registry = options.registry ?? new ProviderRegistry();
    this.env = options.env ?? process.env;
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

    switch (wireApi) {
      case "anthropic-messages": {
        const client = new Anthropic({
          apiKey,
          baseURL: baseUrl,
          defaultHeaders: Object.keys(headers).length > 0 ? headers : undefined,
        });
        const payload = encodeAnthropicRequest(input);
        const response = await client.messages.create(
          payload as unknown as Parameters<typeof client.messages.create>[0],
        );
        return decodeAnthropicResponse(response as unknown as Record<string, unknown>, input.target.provider);
      }
      case "openai-responses": {
        const client = new OpenAI({
          apiKey,
          baseURL: baseUrl,
          defaultHeaders: Object.keys(headers).length > 0 ? headers : undefined,
        });
        const payload = encodeOpenAiRequest(input);
        const response = await client.responses.create(
          payload as unknown as Parameters<typeof client.responses.create>[0],
        );
        return decodeOpenAiResponse(response as unknown as Record<string, unknown>, input.target.provider);
      }
      case "openai-chat-completions": {
        const client = new OpenAI({
          apiKey,
          baseURL: baseUrl,
          defaultHeaders: Object.keys(headers).length > 0 ? headers : undefined,
        });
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
          baseUrl || Object.keys(headers).length > 0
            ? {
                ...(baseUrl ? { baseUrl } : {}),
                ...(Object.keys(headers).length > 0 ? { headers } : {}),
              }
            : undefined;
        const ai = new GoogleGenAI({ apiKey, httpOptions });
        const payload = encodeGeminiRequest(input);
        const response = await ai.models.generateContent({
          model: input.target.model,
          contents: payload.contents as Content[],
          config: {
            systemInstruction: payload.systemInstruction,
            tools: payload.tools,
            thinkingConfig: (payload.generationConfig as { thinkingConfig?: unknown })?.thinkingConfig,
          } as GenerateContentConfig,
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
