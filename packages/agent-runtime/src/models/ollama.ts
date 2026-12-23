import { randomUUID } from "node:crypto";
import { canonicalTools } from "./codec.js";
import { ollamaRoot } from "./discovery.js";
import type {
  AssistantBlock,
  AssistantMessage,
  ModelTurnInput,
  NeutralMessage,
  TokenUsage,
  UserBlock,
} from "./types.js";

/**
 * Ollama's native chat API (`POST /api/chat`, #238), per its API reference and tool-calling page (read
 * 2026-12-23). Its OpenAI-compatible endpoint can't set the context length, and without one the server
 * picks 4K, 32K or 256K by VRAM and cuts what doesn't fit without an error. Here every request carries
 * `options.num_ctx` (the same window the agent folds the conversation to) and `keep_alive`, so the
 * model and its prompt cache stay loaded between turns.
 *
 * Differences from Chat Completions: tool calls have no ids (a result names its tool in `tool_name`),
 * arguments are objects, images are base64 strings on the message, thinking comes back in `thinking`,
 * and a streamed reply is NDJSON, one object per line, the last with `done: true` and the counts.
 */

/** Window sent when nothing states one: big enough for the system prompt and tools, small enough for most GPUs. */
export const OLLAMA_DEFAULT_NUM_CTX = 32_768;
/** How long the model stays loaded after a request; Ollama's own default is five minutes. */
export const OLLAMA_DEFAULT_KEEP_ALIVE = "30m";

export interface OllamaOptions {
  /** `options.num_ctx`; callers pass the window the agent folds to. */
  numCtx: number;
  keepAlive: string | number;
}

export function ollamaChatUrl(baseUrl: string): string {
  return `${ollamaRoot(baseUrl)}/api/chat`;
}

export function encodeOllamaChatRequest(
  input: ModelTurnInput,
  options: OllamaOptions,
  replayThinking = true,
): Record<string, unknown> {
  const messages: Record<string, unknown>[] = [{ role: "system", content: input.system }];
  for (const msg of input.history) encodeMessage(msg, input.target.provider, replayThinking, messages);
  const request: Record<string, unknown> = {
    model: input.target.model,
    messages,
    options: {
      num_ctx: options.numCtx,
      ...(input.target.maxTokens !== undefined ? { num_predict: input.target.maxTokens } : {}),
    },
    keep_alive: options.keepAlive,
  };
  if (input.tools.length > 0) {
    request.tools = canonicalTools(input.tools).map((t) => ({
      type: "function",
      function: { name: t.name, description: t.description, parameters: t.input_schema },
    }));
  }
  return request;
}

function encodeMessage(
  msg: NeutralMessage,
  target: string,
  replayThinking: boolean,
  out: Record<string, unknown>[],
): void {
  if (msg.role === "user") {
    encodeUser(msg.blocks, out);
    return;
  }
  const text: string[] = [];
  const thinking: string[] = [];
  const toolCalls: Record<string, unknown>[] = [];
  for (const block of msg.blocks) {
    if (block.type === "text") text.push(block.text);
    else if (block.type === "tool_call") {
      toolCalls.push({ type: "function", function: { name: block.name, arguments: block.arguments } });
    } else if (
      replayThinking &&
      msg.origin === target &&
      block.payload.kind === "reasoning_content" &&
      typeof block.payload.text === "string"
    ) {
      thinking.push(block.payload.text);
    }
  }
  if (text.length === 0 && toolCalls.length === 0 && thinking.length === 0) return;
  out.push({
    role: "assistant",
    content: text.join("\n"),
    ...(thinking.length > 0 ? { thinking: thinking.join("\n") } : {}),
    ...(toolCalls.length > 0 ? { tool_calls: toolCalls } : {}),
  });
}

function encodeUser(blocks: UserBlock[], out: Record<string, unknown>[]): void {
  const text: string[] = [];
  const images: string[] = [];
  for (const block of blocks) {
    if (block.type === "tool_result") {
      const resultImages = block.blocks.filter((b) => b.type === "image").map((b) => b.data);
      out.push({
        role: "tool",
        tool_name: block.name,
        content: block.blocks
          .filter((b) => b.type === "text")
          .map((b) => b.text)
          .join("\n"),
        ...(resultImages.length > 0 ? { images: resultImages } : {}),
      });
    } else if (block.type === "text") text.push(block.text);
    else images.push(block.data);
  }
  if (text.length > 0 || images.length > 0) {
    out.push({ role: "user", content: text.join("\n"), ...(images.length > 0 ? { images } : {}) });
  }
}

/** Turn one reply (or the merged stream) into a neutral message. Ollama gives tool calls no ids, so each gets a fresh one. */
export function decodeOllamaChatResponse(raw: Record<string, unknown>, origin: string): AssistantMessage {
  const message = asRecord(raw.message);
  const blocks: AssistantBlock[] = [];
  if (typeof message.thinking === "string" && message.thinking.length > 0) {
    blocks.push({ type: "thinking", payload: { kind: "reasoning_content", text: message.thinking } });
  }
  if (typeof message.content === "string" && message.content.length > 0) {
    blocks.push({ type: "text", text: message.content });
  }
  const calls = Array.isArray(message.tool_calls) ? message.tool_calls : [];
  const reply = randomUUID().slice(0, 8);
  calls.forEach((rawCall, i) => {
    const fn = asRecord(asRecord(rawCall).function);
    if (typeof fn.name !== "string" || fn.name.length === 0) return;
    blocks.push({
      type: "tool_call",
      id: `ollama_${reply}_${i}`,
      name: fn.name,
      arguments: argumentsOf(fn.arguments),
    });
  });
  const usage = usageOf(raw);
  return usage ? { role: "assistant", origin, blocks, usage } : { role: "assistant", origin, blocks };
}

/**
 * `prompt_eval_count` is "the number of tokens in the prompt" and `prompt_eval_cached_count` those "read from
 * the cache"; the reference doesn't say outright that the first includes the second, so the input is never
 * reported below the cached count.
 */
function usageOf(raw: Record<string, unknown>): TokenUsage | undefined {
  const prompt = count(raw.prompt_eval_count);
  const out = count(raw.eval_count);
  const cached = count(raw.prompt_eval_cached_count);
  if (prompt === undefined && out === undefined) return undefined;
  return {
    inputTokens: Math.max(prompt ?? 0, cached ?? 0),
    outputTokens: out ?? 0,
    ...(cached !== undefined && cached > 0 ? { cacheReadTokens: cached } : {}),
  };
}

/** Send one request; streams NDJSON when `input.onDelta` is set. Errors carry the HTTP status like SDK errors. */
export async function completeOllamaChat(
  input: ModelTurnInput,
  baseUrl: string,
  headers: Record<string, string>,
  options: OllamaOptions,
  replayThinking: boolean,
  fetchFn: typeof fetch = fetch,
): Promise<AssistantMessage> {
  const stream = input.onDelta !== undefined;
  const body = { ...encodeOllamaChatRequest(input, options, replayThinking), stream };
  const res = await fetchFn(ollamaChatUrl(baseUrl), {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
    ...(input.signal ? { signal: input.signal } : {}),
  });
  if (!res.ok) throw await httpError(res);
  if (!stream || !res.body) {
    return decodeOllamaChatResponse((await res.json()) as Record<string, unknown>, input.target.provider);
  }

  const onDelta = input.onDelta as NonNullable<ModelTurnInput["onDelta"]>;
  let content = "";
  let thinking = "";
  const toolCalls: unknown[] = [];
  let last: Record<string, unknown> = {};
  const take = (line: string) => {
    if (line.trim().length === 0) return;
    const chunk = JSON.parse(line) as Record<string, unknown>;
    if (typeof chunk.error === "string") throw Object.assign(new Error(chunk.error), { status: undefined });
    const msg = asRecord(chunk.message);
    if (typeof msg.thinking === "string" && msg.thinking.length > 0) {
      thinking += msg.thinking;
      onDelta({ type: "thinking_delta", text: msg.thinking });
    }
    if (typeof msg.content === "string" && msg.content.length > 0) {
      content += msg.content;
      onDelta({ type: "text_delta", text: msg.content });
    }
    if (Array.isArray(msg.tool_calls)) toolCalls.push(...msg.tool_calls);
    last = chunk;
  };
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let nl = buffer.indexOf("\n");
    while (nl >= 0) {
      take(buffer.slice(0, nl));
      buffer = buffer.slice(nl + 1);
      nl = buffer.indexOf("\n");
    }
  }
  take(buffer + decoder.decode());
  if (last.done !== true) {
    // A cut-off stream is never returned as a whole reply.
    input.signal?.throwIfAborted();
    throw new Error("Ollama ended the stream before its last chunk");
  }
  return decodeOllamaChatResponse(
    { ...last, message: { role: "assistant", content, thinking, tool_calls: toolCalls } },
    input.target.provider,
  );
}

async function httpError(res: Response): Promise<Error> {
  const text = await res.text().catch(() => "");
  let message = text;
  try {
    const parsed = JSON.parse(text) as { error?: unknown };
    if (typeof parsed.error === "string") message = parsed.error;
  } catch {
    // not JSON: keep the text
  }
  return Object.assign(new Error(`Ollama ${res.status}: ${message || res.statusText}`), {
    status: res.status,
    error: { message },
  });
}

function argumentsOf(value: unknown): Record<string, unknown> {
  if (typeof value === "string") {
    try {
      return asRecord(JSON.parse(value));
    } catch {
      return {};
    }
  }
  return asRecord(value);
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

function count(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}
