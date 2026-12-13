import Anthropic from "@anthropic-ai/sdk";
import { type Content, type GenerateContentConfig, GoogleGenAI } from "@google/genai";
import OpenAI from "openai";
import {
  decodeAnthropicResponse,
  decodeGeminiResponse,
  decodeOpenAiResponse,
  encodeAnthropicRequest,
  encodeGeminiRequest,
  encodeOpenAiRequest,
} from "./codec.js";
import type { AssistantMessage, ModelTurnInput } from "./types.js";

export interface ModelTransport {
  complete(input: ModelTurnInput): Promise<AssistantMessage>;
}

/**
 * Direct official SDK transport for Anthropic, OpenAI (Responses API), Google Gemini,
 * and OpenAI-compatible custom endpoints. Uses user-provided API keys only.
 */
export class OfficialSdkTransport implements ModelTransport {
  async complete(input: ModelTurnInput): Promise<AssistantMessage> {
    const { provider, apiKey, baseUrl } = input.target;
    if (!apiKey) {
      throw new Error(`Missing API key for provider "${provider}".`);
    }

    switch (provider) {
      case "anthropic": {
        const client = new Anthropic({ apiKey, baseURL: baseUrl });
        const payload = encodeAnthropicRequest(input);
        const response = await client.messages.create(
          payload as unknown as Parameters<typeof client.messages.create>[0],
        );
        return decodeAnthropicResponse(response as unknown as Record<string, unknown>);
      }
      case "openai":
      case "openai-compatible": {
        const client = new OpenAI({ apiKey, baseURL: baseUrl });
        const payload = encodeOpenAiRequest(input);
        const response = await client.responses.create(
          payload as unknown as Parameters<typeof client.responses.create>[0],
        );
        const decoded = decodeOpenAiResponse(response as unknown as Record<string, unknown>);
        return { ...decoded, origin: provider };
      }
      case "gemini": {
        const ai = new GoogleGenAI({ apiKey });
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
        return decodeGeminiResponse(response as unknown as Record<string, unknown>);
      }
    }
  }
}
