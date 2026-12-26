import { effortSupport } from "./effort.js";
import type {
  AssistantBlock,
  AssistantMessage,
  BuiltinProvider,
  ChatCompletionsCompat,
  ModelTurnInput,
  NeutralMessage,
  ProviderName,
  TokenUsage,
  ToolCallBlock,
  ToolResultBlock,
  ToolSpec,
  UserBlock,
} from "./types.js";

/**
 * Tools in a fixed order with schema keys sorted: the prefix every request starts with must not depend
 * on plugin start order or on how a server happened to serialize its schema. Arrays keep their order.
 */
export function canonicalTools(tools: readonly ToolSpec[]): ToolSpec[] {
  return [...tools]
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
    .map((tool) => ({ ...tool, input_schema: sortKeysDeep(tool.input_schema) as Record<string, unknown> }));
}

function sortKeysDeep(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sortKeysDeep);
  if (value === null || typeof value !== "object") return value;
  const rec = value as Record<string, unknown>;
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(rec).sort()) out[key] = sortKeysDeep(rec[key]);
  return out;
}

export const GEMINI_SKIP_THOUGHT_SIG = "skip_thought_signature_validator";

export function encodeProviderRequest(
  provider: BuiltinProvider,
  input: ModelTurnInput,
): Record<string, unknown> {
  switch (provider) {
    case "anthropic":
      return encodeAnthropicRequest(input);
    case "openai":
      return encodeOpenAiRequest(input);
    case "gemini":
      return encodeGeminiRequest(input);
  }
}

export function decodeProviderResponse(
  provider: BuiltinProvider,
  raw: Record<string, unknown>,
): AssistantMessage {
  switch (provider) {
    case "anthropic":
      return decodeAnthropicResponse(raw, provider);
    case "openai":
      return decodeOpenAiResponse(raw, provider);
    case "gemini":
      return decodeGeminiResponse(raw, provider);
  }
}

/** Anthropic-wire providers whose endpoint takes no cache mark on tool definitions. */
const TOOLS_UNMARKED_PROVIDERS = new Set(["qwen-anthropic"]);

export function encodeAnthropicRequest(input: ModelTurnInput): Record<string, unknown> {
  const targetProvider = input.target.provider;
  const messages: Record<string, unknown>[] = [];
  for (const msg of input.history) {
    if (msg.role === "user") {
      messages.push(encodeAnthropicUser(msg.blocks));
    } else {
      const encoded = encodeAnthropicAssistant(msg, targetProvider);
      if (encoded) {
        messages.push(encoded);
      }
    }
  }
  const promptCache = input.target.promptCache !== false;
  // Only Anthropic's own API is known to take `ttl`; its compatible endpoints (DeepSeek, Qwen, ...) might reject it.
  const ttl = targetProvider === "anthropic" ? (input.target.promptCacheTtl ?? "mixed") : "5m";
  const staticMark = ttl === "5m" ? { type: "ephemeral" } : { type: "ephemeral", ttl: "1h" };
  const tailMark = ttl === "1h" ? { type: "ephemeral", ttl: "1h" } : { type: "ephemeral" };
  // DashScope's Anthropic endpoint documents marks on system and message content only; the system mark
  // already covers the tools, which render before it.
  const markTools = promptCache && !TOOLS_UNMARKED_PROVIDERS.has(targetProvider);
  const req: Record<string, unknown> = {
    model: input.target.model,
    max_tokens: input.target.maxTokens ?? 8192,
    system:
      promptCache && input.system.length > 0
        ? [{ type: "text", text: input.system, cache_control: staticMark }]
        : input.system,
    ...((input.target.adaptiveThinking ??
      effortSupport(targetProvider, input.target.model, "anthropic-messages")?.adaptiveThinking) === false
      ? {}
      : { thinking: { type: "adaptive" } }),
    ...(input.target.effort ? { output_config: { effort: input.target.effort } } : {}),
    messages,
  };
  if (input.tools.length > 0) {
    const tools = canonicalTools(input.tools);
    req.tools = tools.map((t, idx) => ({
      name: t.name,
      description: t.description,
      input_schema: t.input_schema,
      ...(markTools && idx === tools.length - 1 ? { cache_control: staticMark } : {}),
    }));
  }
  if (promptCache && messages.length > 0) {
    // Pin the final cacheable content block of the last user turn (skip empty text blocks, which Anthropic rejects).
    outer: for (let i = messages.length - 1; i >= 0; i--) {
      const msg = messages[i];
      if (msg?.role === "user" && Array.isArray(msg.content) && msg.content.length > 0) {
        for (let j = msg.content.length - 1; j >= 0; j--) {
          const block = msg.content[j];
          if (!block || typeof block !== "object") continue;
          const rec = block as Record<string, unknown>;
          if (rec.type === "text" && (typeof rec.text !== "string" || rec.text.length === 0)) {
            continue;
          }
          rec.cache_control = tailMark;
          break outer;
        }
      }
    }
  }
  return req;
}

function encodeAnthropicUser(blocks: UserBlock[]): Record<string, unknown> {
  // Anthropic requires all tool_result blocks in a user message to precede text/image blocks (A2).
  const results = blocks.filter((b): b is ToolResultBlock => b.type === "tool_result");
  const others = blocks.filter((b) => b.type !== "tool_result");
  const content: Record<string, unknown>[] = [];
  for (const res of results) {
    const entry: Record<string, unknown> = {
      type: "tool_result",
      tool_use_id: res.call_id,
      content: encodeAnthropicToolResultContent(res),
    };
    if (res.is_error) {
      entry.is_error = true;
    }
    content.push(entry);
  }
  for (const block of others) {
    if (block.type === "text") {
      content.push({ type: "text", text: block.text });
    } else if (block.type === "image") {
      content.push({
        type: "image",
        source: {
          type: "base64",
          media_type: block.media_type,
          data: block.data,
        },
      });
    }
  }
  return { role: "user", content };
}

function encodeAnthropicToolResultContent(res: ToolResultBlock): unknown {
  if (res.blocks.length === 1 && res.blocks[0]?.type === "text") {
    return res.blocks[0].text;
  }
  return res.blocks.map((b) =>
    b.type === "text"
      ? { type: "text", text: b.text }
      : {
          type: "image",
          source: { type: "base64", media_type: b.media_type, data: b.data },
        },
  );
}

function encodeAnthropicAssistant(
  msg: AssistantMessage,
  targetProvider: ProviderName,
): Record<string, unknown> | null {
  const sameVendor = msg.origin === targetProvider;
  const content: Record<string, unknown>[] = [];
  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      if (!sameVendor) continue;
      const p = block.payload;
      if (p.kind === "redacted_thinking") {
        content.push({ type: "redacted_thinking", data: p.data });
      } else if (p.kind === "thinking") {
        content.push({ type: "thinking", thinking: p.thinking, signature: p.signature });
      }
    } else if (block.type === "text") {
      content.push({ type: "text", text: block.text });
    } else if (block.type === "tool_call") {
      content.push({
        type: "tool_use",
        id: block.id,
        name: block.name,
        input: block.arguments,
      });
    }
  }
  if (content.length === 0) {
    return null;
  }
  return { role: "assistant", content };
}

export function decodeAnthropicResponse(
  raw: Record<string, unknown>,
  origin: ProviderName = "anthropic",
): AssistantMessage {
  const rawBlocks = Array.isArray(raw.content) ? raw.content : [];
  const blocks: AssistantBlock[] = [];
  for (const item of rawBlocks) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    if (rec.type === "thinking") {
      blocks.push({
        type: "thinking",
        payload: {
          kind: "thinking",
          thinking: rec.thinking ?? "",
          signature: rec.signature ?? "",
        },
      });
    } else if (rec.type === "redacted_thinking") {
      blocks.push({
        type: "thinking",
        payload: {
          kind: "redacted_thinking",
          data: rec.data ?? "",
        },
      });
    } else if (rec.type === "text") {
      blocks.push({ type: "text", text: String(rec.text ?? "") });
    } else if (rec.type === "tool_use") {
      blocks.push({
        type: "tool_call",
        id: String(rec.id ?? ""),
        name: String(rec.name ?? ""),
        ...toolArguments(rec.input),
      });
    }
  }
  const usage = extractAnthropicUsage(raw.usage);
  const cutOff = raw.stop_reason === "max_tokens" || raw.stop_reason === "model_context_window_exceeded";
  return markCutOff(
    usage ? { role: "assistant", origin, blocks, usage } : { role: "assistant", origin, blocks },
    cutOff,
  );
}

export function encodeOpenAiRequest(input: ModelTurnInput): Record<string, unknown> {
  const targetProvider = input.target.provider;
  const items: Record<string, unknown>[] = [];
  for (const msg of input.history) {
    if (msg.role === "user") {
      encodeOpenAiUser(msg.blocks, items);
    } else {
      encodeOpenAiAssistant(msg, targetProvider, items);
    }
  }
  const req: Record<string, unknown> = {
    model: input.target.model,
    store: false,
    instructions: input.system,
    reasoning: { ...(input.target.effort ? { effort: input.target.effort } : {}), summary: "auto" },
    include: ["reasoning.encrypted_content"],
    input: items,
  };
  if (input.target.maxTokens !== undefined) req.max_output_tokens = input.target.maxTokens;
  if (input.tools.length > 0) {
    req.parallel_tool_calls = true;
    req.tools = canonicalTools(input.tools).map((t) => ({
      type: "function",
      name: t.name,
      description: t.description,
      parameters: t.input_schema,
    }));
  }
  if (targetProvider === "openai") {
    if (input.target.promptCacheKey) req.prompt_cache_key = input.target.promptCacheKey;
    Object.assign(req, input.target.openaiCacheParams);
  }
  return req;
}

function encodeOpenAiUser(blocks: UserBlock[], out: Record<string, unknown>[]): void {
  // Emit function_call_output items first so they stay contiguous after function_call items (O2).
  const results = blocks.filter((b): b is ToolResultBlock => b.type === "tool_result");
  const others = blocks.filter((b) => b.type !== "tool_result");
  const trailingUserParts: Record<string, unknown>[] = [];

  for (const res of results) {
    const text = res.blocks
      .filter((b) => b.type === "text")
      .map((b) => b.text)
      .join("\n");
    out.push({
      type: "function_call_output",
      call_id: res.call_id,
      output: text,
    });
    for (const img of res.blocks) {
      if (img.type === "image") {
        trailingUserParts.push({
          type: "input_image",
          image_url: `data:${img.media_type};base64,${img.data}`,
          detail: "auto",
        });
      }
    }
  }

  for (const block of others) {
    if (block.type === "text") {
      trailingUserParts.push({ type: "input_text", text: block.text });
    } else if (block.type === "image") {
      trailingUserParts.push({
        type: "input_image",
        image_url: `data:${block.media_type};base64,${block.data}`,
        detail: "auto",
      });
    }
  }

  if (trailingUserParts.length > 0) {
    out.push({
      type: "message",
      role: "user",
      content: trailingUserParts,
    });
  }
}

function encodeOpenAiAssistant(
  msg: AssistantMessage,
  targetProvider: ProviderName,
  out: Record<string, unknown>[],
): void {
  const sameVendor = msg.origin === targetProvider;
  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      if (!sameVendor || block.payload.kind !== "reasoning") continue;
      const p = block.payload;
      const item: Record<string, unknown> = {
        type: "reasoning",
        id: p.id,
        summary: p.summary ?? [],
      };
      if (p.encrypted_content !== undefined) {
        item.encrypted_content = p.encrypted_content;
      }
      out.push(item);
    } else if (block.type === "text") {
      out.push({
        type: "message",
        role: "assistant",
        content: [{ type: "output_text", text: block.text, annotations: [] }],
      });
    } else if (block.type === "tool_call") {
      const item: Record<string, unknown> = {
        type: "function_call",
        call_id: block.id,
        name: block.name,
        arguments: JSON.stringify(block.arguments),
      };
      if (sameVendor && typeof block.native?.item_id === "string") {
        item.id = block.native.item_id;
      }
      out.push(item);
    }
  }
}

export function decodeOpenAiResponse(
  raw: Record<string, unknown>,
  origin: ProviderName = "openai",
): AssistantMessage {
  const output = Array.isArray(raw.output) ? raw.output : [];
  const blocks: AssistantBlock[] = [];
  for (const item of output) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    if (rec.type === "reasoning") {
      const payload: Record<string, unknown> = {
        kind: "reasoning",
        id: rec.id ?? "",
        summary: Array.isArray(rec.summary) ? rec.summary : [],
      };
      if (rec.encrypted_content !== undefined) {
        payload.encrypted_content = rec.encrypted_content;
      }
      blocks.push({ type: "thinking", payload });
    } else if (rec.type === "message") {
      const parts = Array.isArray(rec.content) ? rec.content : [];
      for (const p of parts) {
        if (p && typeof p === "object" && (p as Record<string, unknown>).type === "output_text") {
          blocks.push({ type: "text", text: String((p as Record<string, unknown>).text ?? "") });
        }
      }
    } else if (rec.type === "function_call") {
      const callBlock: ToolCallBlock = {
        type: "tool_call",
        id: String(rec.call_id ?? ""),
        name: String(rec.name ?? ""),
        ...toolArguments(rec.arguments),
      };
      if (typeof rec.id === "string" && rec.id.length > 0) {
        callBlock.native = { item_id: rec.id };
      }
      blocks.push(callBlock);
    }
  }
  const usage = extractOpenAiResponsesUsage(raw.usage);
  return markCutOff(
    usage ? { role: "assistant", origin, blocks, usage } : { role: "assistant", origin, blocks },
    asRecord(raw.incomplete_details).reason === "max_output_tokens",
  );
}

/**
 * OpenAI Chat Completions wire protocol encoder for DeepSeek, Qwen (DashScope), Kimi (Moonshot),
 * MiniMax, Magpie, OrcaRouter, OpenRouter, Ollama, and arbitrary OpenAI-compatible gateways.
 */
export function encodeChatCompletionsRequest(
  input: ModelTurnInput,
  compat: ChatCompletionsCompat = {},
): Record<string, unknown> {
  const targetProvider = input.target.provider;
  const reasoningField = compat.reasoningField ?? "reasoning_content";
  const replayReasoning = compat.replayReasoning ?? true;
  const messages: Record<string, unknown>[] = [];

  if (input.system.length > 0) {
    messages.push({ role: "system", content: input.system });
  }

  for (const msg of input.history) {
    if (msg.role === "user") {
      encodeChatCompletionsUser(msg.blocks, messages);
    } else {
      encodeChatCompletionsAssistant(msg, targetProvider, reasoningField, replayReasoning, messages);
    }
  }

  const maxTokensKey = compat.maxTokensField ?? "max_tokens";
  const request: Record<string, unknown> = {
    model: input.target.model,
    messages,
  };
  if (input.target.maxTokens !== undefined) {
    request[maxTokensKey] = input.target.maxTokens;
  }
  if (input.tools.length > 0) {
    request.tools = canonicalTools(input.tools).map((t) => ({
      type: "function",
      function: {
        name: t.name,
        description: t.description,
        parameters: t.input_schema,
      },
    }));
  }
  const takesEffort = compat.reasoningEffortModels?.some((prefix) => input.target.model.startsWith(prefix));
  // A vendor with its own switch turns thinking off by it, not by a `reasoning_effort` of `none`.
  const thinkingOff = takesEffort && input.target.effort === "none" ? compat.thinkingOffBody : undefined;
  if (takesEffort && input.target.effort && !thinkingOff) {
    request.reasoning_effort = input.target.effort;
  }
  if (
    input.target.promptCache !== false &&
    compat.autoPromptCacheModels?.some((prefix) => input.target.model.startsWith(prefix))
  ) {
    request.prompt_cache_options = {
      mode: "implicit",
      ...(input.target.promptCacheTtl === "1h" ? { ttl: "1h" } : {}),
    };
  }
  if (compat.sessionField && input.target.promptCacheKey) {
    request[compat.sessionField] = input.target.promptCacheKey.slice(0, 256);
  }
  if (input.target.promptCache !== false && compat.cacheControlModels) {
    const model = input.target.model;
    const mark = { type: "ephemeral", ...(input.target.promptCacheTtl === "1h" ? { ttl: "1h" } : {}) };
    if (compat.cacheControlModels.root?.some((prefix) => model.startsWith(prefix))) {
      request.cache_control = mark;
    } else if (compat.cacheControlModels.lastMessage?.some((prefix) => model.startsWith(prefix))) {
      markLastMessage(messages, { type: "ephemeral" });
    }
  }
  if (compat.extraBody) {
    Object.assign(request, compat.extraBody);
  }
  // Last: it overrides what `extraBody` sets for every request (DashScope's `enable_thinking: true`).
  Object.assign(request, thinkingOff);
  return request;
}

/** Put a cache mark on the last block of the last user, tool or system message (a string becomes one text block). */
function markLastMessage(messages: Record<string, unknown>[], mark: Record<string, unknown>): void {
  for (let i = messages.length - 1; i >= 0; i--) {
    const msg = messages[i] as Record<string, unknown>;
    if (msg.role === "assistant") continue;
    if (typeof msg.content === "string") {
      messages[i] = { ...msg, content: [{ type: "text", text: msg.content, cache_control: mark }] };
      return;
    }
    if (Array.isArray(msg.content) && msg.content.length > 0) {
      const parts = [...(msg.content as Record<string, unknown>[])];
      const lastText = parts.map((p) => p.type).lastIndexOf("text");
      if (lastText < 0) continue;
      parts[lastText] = { ...parts[lastText], cache_control: mark };
      messages[i] = { ...msg, content: parts };
      return;
    }
  }
}

function encodeChatCompletionsUser(blocks: UserBlock[], out: Record<string, unknown>[]): void {
  const results = blocks.filter((b): b is ToolResultBlock => b.type === "tool_result");
  const others = blocks.filter((b) => b.type !== "tool_result");
  const trailingParts: Record<string, unknown>[] = [];

  for (const res of results) {
    const text = res.blocks
      .filter((b) => b.type === "text")
      .map((b) => b.text)
      .join("\n");
    out.push({
      role: "tool",
      tool_call_id: res.call_id,
      content: text,
    });
    for (const child of res.blocks) {
      if (child.type === "image") {
        trailingParts.push({
          type: "image_url",
          image_url: { url: `data:${child.media_type};base64,${child.data}` },
        });
      }
    }
  }

  for (const block of others) {
    if (block.type === "text") {
      trailingParts.push({ type: "text", text: block.text });
    } else if (block.type === "image") {
      trailingParts.push({
        type: "image_url",
        image_url: { url: `data:${block.media_type};base64,${block.data}` },
      });
    }
  }

  if (trailingParts.length === 1 && trailingParts[0]?.type === "text") {
    out.push({ role: "user", content: trailingParts[0].text });
  } else if (trailingParts.length > 0) {
    out.push({ role: "user", content: trailingParts });
  }
}

function encodeChatCompletionsAssistant(
  msg: AssistantMessage,
  targetProvider: ProviderName,
  reasoningField: "reasoning_content" | "reasoning",
  replayReasoning: boolean,
  out: Record<string, unknown>[],
): void {
  const sameVendor = msg.origin === targetProvider;
  const textParts: string[] = [];
  const toolCalls: Record<string, unknown>[] = [];
  let reasoningText: string | undefined;

  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      if (!sameVendor || !replayReasoning) continue;
      if (block.payload.kind === "reasoning_content" && typeof block.payload.text === "string") {
        reasoningText =
          reasoningText !== undefined ? `${reasoningText}\n${block.payload.text}` : block.payload.text;
      }
    } else if (block.type === "text") {
      textParts.push(block.text);
    } else if (block.type === "tool_call") {
      toolCalls.push({
        id: block.id,
        type: "function",
        function: {
          name: block.name,
          arguments: JSON.stringify(block.arguments),
        },
      });
    }
  }

  if (textParts.length === 0 && toolCalls.length === 0 && reasoningText === undefined) {
    return;
  }

  const entry: Record<string, unknown> = {
    role: "assistant",
    content: textParts.length > 0 ? textParts.join("\n") : null,
  };
  if (reasoningText !== undefined) {
    entry[reasoningField] = reasoningText;
  }
  if (toolCalls.length > 0) {
    entry.tool_calls = toolCalls;
  }
  out.push(entry);
}

export function decodeChatCompletionsResponse(
  raw: Record<string, unknown>,
  origin: ProviderName,
  compat: ChatCompletionsCompat = {},
): AssistantMessage {
  const choices = Array.isArray(raw.choices) ? raw.choices : [];
  const first = choices[0] as Record<string, unknown> | undefined;
  const message = (first?.message ?? {}) as Record<string, unknown>;
  const blocks: AssistantBlock[] = [];

  const reasoningField = compat.reasoningField ?? "reasoning_content";
  const rawReasoning = message[reasoningField] ?? message.reasoning_content ?? message.reasoning;
  if (typeof rawReasoning === "string" && rawReasoning.length > 0) {
    blocks.push({
      type: "thinking",
      payload: { kind: "reasoning_content", text: rawReasoning },
    });
  }

  if (typeof message.content === "string" && message.content.length > 0) {
    blocks.push({ type: "text", text: message.content });
  }

  const toolCalls = Array.isArray(message.tool_calls) ? message.tool_calls : [];
  for (const item of toolCalls) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const fn = asRecord(rec.function);
    blocks.push({
      type: "tool_call",
      id: String(rec.id ?? ""),
      name: String(fn.name ?? ""),
      ...toolArguments(fn.arguments),
    });
  }

  // DeepSeek ends a reply it gave up on with these (api-docs.deepseek.com, read 2026-12-26).
  if (first?.finish_reason === "insufficient_system_resource" || first?.finish_reason === "aborted") {
    throw new Error(`The model did not finish its reply (finish_reason: ${first.finish_reason}).`);
  }
  const usage = extractChatCompletionsUsage(raw.usage);
  return markCutOff(
    usage ? { role: "assistant", origin, blocks, usage } : { role: "assistant", origin, blocks },
    first?.finish_reason === "length",
  );
}

export function encodeGeminiRequest(input: ModelTurnInput): Record<string, unknown> {
  const targetProvider = input.target.provider;
  const contents: Record<string, unknown>[] = [];
  for (const msg of input.history) {
    if (msg.role === "user") {
      contents.push(encodeGeminiUser(msg.blocks));
    } else {
      const encoded = encodeGeminiAssistant(msg, targetProvider);
      if (encoded) {
        contents.push(encoded);
      }
    }
  }
  const req: Record<string, unknown> = {
    systemInstruction: { parts: [{ text: input.system }] },
    generationConfig: {
      ...(input.target.effort ? { thinkingConfig: { thinkingLevel: input.target.effort } } : {}),
    },
    contents,
  };
  if (input.tools.length > 0) {
    req.tools = [
      {
        functionDeclarations: canonicalTools(input.tools).map((t) => ({
          name: t.name,
          description: t.description,
          parameters: t.input_schema,
        })),
      },
    ];
  }
  return req;
}

function encodeGeminiUser(blocks: UserBlock[]): Record<string, unknown> {
  const parts: Record<string, unknown>[] = [];
  for (const block of blocks) {
    if (block.type === "text") {
      parts.push({ text: block.text });
    } else if (block.type === "image") {
      parts.push({
        inlineData: { mimeType: block.media_type, data: block.data },
      });
    } else if (block.type === "tool_result") {
      const text = block.blocks
        .filter((b) => b.type === "text")
        .map((b) => b.text)
        .join("\n");
      parts.push({
        functionResponse: {
          id: block.call_id,
          name: block.name,
          response: block.is_error ? { error: text } : { result: text },
        },
      });
      for (const child of block.blocks) {
        if (child.type === "image") {
          parts.push({
            inlineData: { mimeType: child.media_type, data: child.data },
          });
        }
      }
    }
  }
  return { role: "user", parts };
}

function encodeGeminiAssistant(
  msg: AssistantMessage,
  targetProvider: ProviderName,
): Record<string, unknown> | null {
  const sameVendor = msg.origin === targetProvider;
  const parts: Record<string, unknown>[] = [];
  let sawToolCall = false;

  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      // Never replay Anthropic/OpenAI/ChatCompletions thinking blocks into Gemini (C5).
      continue;
    }
    if (block.type === "text") {
      const part: Record<string, unknown> = { text: block.text };
      if (sameVendor && block.sig !== undefined) {
        part.thoughtSignature = block.sig;
      }
      parts.push(part);
    } else if (block.type === "tool_call") {
      const part: Record<string, unknown> = {
        functionCall: {
          id: block.id,
          name: block.name,
          args: block.arguments,
        },
      };
      if (sameVendor) {
        if (block.sig !== undefined) {
          part.thoughtSignature = block.sig;
        }
      } else if (!sawToolCall) {
        // Cross-vendor history: Gemini requires the documented placeholder on the first functionCall (G2).
        part.thoughtSignature = GEMINI_SKIP_THOUGHT_SIG;
      }
      sawToolCall = true;
      parts.push(part);
    }
  }
  if (parts.length === 0) {
    return null;
  }
  return { role: "model", parts };
}

const GEMINI_UNFINISHED = new Set(["MALFORMED_FUNCTION_CALL", "UNEXPECTED_TOOL_CALL", "TOO_MANY_TOOL_CALLS"]);

export function decodeGeminiResponse(
  raw: Record<string, unknown>,
  origin: ProviderName = "gemini",
): AssistantMessage {
  const candidates = Array.isArray(raw.candidates) ? raw.candidates : [];
  const first = candidates[0] as Record<string, unknown> | undefined;
  const content = (first?.content ?? {}) as Record<string, unknown>;
  const parts = Array.isArray(content.parts) ? content.parts : [];
  const blocks: AssistantBlock[] = [];
  let syntheticCallIndex = 0;

  for (const item of parts) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const sig = typeof rec.thoughtSignature === "string" ? rec.thoughtSignature : undefined;

    if (rec.functionCall && typeof rec.functionCall === "object") {
      const fc = rec.functionCall as Record<string, unknown>;
      const rawId = typeof fc.id === "string" && fc.id.length > 0 ? fc.id : undefined;
      const block: ToolCallBlock = {
        type: "tool_call",
        id: rawId ?? `gemini_call_${syntheticCallIndex++}`,
        name: String(fc.name ?? ""),
        ...toolArguments(fc.args),
      };
      if (sig !== undefined) {
        block.sig = sig;
      }
      blocks.push(block);
    } else if (typeof rec.text === "string") {
      if (rec.thought === true) {
        blocks.push({
          type: "thinking",
          payload: { kind: "gemini_thought", text: rec.text },
        });
      } else {
        const block: AssistantBlock =
          sig !== undefined ? { type: "text", text: rec.text, sig } : { type: "text", text: rec.text };
        blocks.push(block);
      }
    }
  }
  // The call or the reply is missing from what came back: an empty answer here is not an answer.
  if (GEMINI_UNFINISHED.has(String(first?.finishReason))) {
    throw new Error(`The model did not finish its reply (finishReason: ${String(first?.finishReason)}).`);
  }
  const usage = extractGeminiUsage(raw.usageMetadata);
  return markCutOff(
    usage ? { role: "assistant", origin, blocks, usage } : { role: "assistant", origin, blocks },
    first?.finishReason === "MAX_TOKENS",
  );
}

function asNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function extractAnthropicUsage(raw: unknown): TokenUsage | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const u = raw as Record<string, unknown>;
  const inputTokens = asNumber(u.input_tokens);
  const outputTokens = asNumber(u.output_tokens);
  if (inputTokens === undefined && outputTokens === undefined) return undefined;
  const cacheReadTokens = asNumber(u.cache_read_input_tokens);
  const cacheCreationTokens = asNumber(u.cache_creation_input_tokens);
  return {
    // Anthropic's input_tokens counts only tokens after the last cache breakpoint; the prompt total adds cache reads and writes.
    inputTokens: (inputTokens ?? 0) + (cacheReadTokens ?? 0) + (cacheCreationTokens ?? 0),
    outputTokens: outputTokens ?? 0,
    ...(cacheReadTokens !== undefined ? { cacheReadTokens } : {}),
    ...(cacheCreationTokens !== undefined ? { cacheCreationTokens } : {}),
  };
}

function extractOpenAiResponsesUsage(raw: unknown): TokenUsage | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const u = raw as Record<string, unknown>;
  const inputTokens = asNumber(u.input_tokens);
  const outputTokens = asNumber(u.output_tokens);
  if (inputTokens === undefined && outputTokens === undefined) return undefined;
  const inDetails = asRecord(u.input_tokens_details);
  const outDetails = asRecord(u.output_tokens_details);
  const cacheReadTokens = asNumber(inDetails.cached_tokens);
  const reasoningTokens = asNumber(outDetails.reasoning_tokens);
  return {
    inputTokens: inputTokens ?? 0,
    outputTokens: outputTokens ?? 0,
    ...(cacheReadTokens !== undefined ? { cacheReadTokens } : {}),
    ...(reasoningTokens !== undefined ? { reasoningTokens } : {}),
  };
}

function extractChatCompletionsUsage(raw: unknown): TokenUsage | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const u = raw as Record<string, unknown>;
  const inputTokens = asNumber(u.prompt_tokens) ?? asNumber(u.input_tokens);
  const outputTokens = asNumber(u.completion_tokens) ?? asNumber(u.output_tokens);
  if (inputTokens === undefined && outputTokens === undefined) return undefined;
  const promptDetails = asRecord(u.prompt_tokens_details);
  const compDetails = asRecord(u.completion_tokens_details);
  const cacheReadTokens = asNumber(promptDetails.cached_tokens) ?? asNumber(u.prompt_cache_hit_tokens);
  // DashScope reports the same count as `cache_write_tokens` and `cache_creation_input_tokens`; never add them.
  const cacheCreationTokens =
    asNumber(promptDetails.cache_write_tokens) ?? asNumber(promptDetails.cache_creation_input_tokens);
  const reasoningTokens = asNumber(compDetails.reasoning_tokens);
  return {
    inputTokens: inputTokens ?? 0,
    outputTokens: outputTokens ?? 0,
    ...(cacheReadTokens !== undefined ? { cacheReadTokens } : {}),
    ...(cacheCreationTokens !== undefined ? { cacheCreationTokens } : {}),
    ...(reasoningTokens !== undefined ? { reasoningTokens } : {}),
  };
}

function extractGeminiUsage(raw: unknown): TokenUsage | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const u = raw as Record<string, unknown>;
  const inputTokens = asNumber(u.promptTokenCount);
  const outputTokens = asNumber(u.candidatesTokenCount);
  if (inputTokens === undefined && outputTokens === undefined) return undefined;
  const cacheReadTokens = asNumber(u.cachedContentTokenCount);
  const reasoningTokens = asNumber(u.thoughtsTokenCount);
  const toolUsePromptTokens = asNumber(u.toolUsePromptTokenCount);
  return {
    // Gemini reports tool-use prompt and thought tokens beside, not inside, prompt and candidate counts.
    inputTokens: (inputTokens ?? 0) + (toolUsePromptTokens ?? 0),
    outputTokens: (outputTokens ?? 0) + (reasoningTokens ?? 0),
    ...(cacheReadTokens !== undefined ? { cacheReadTokens } : {}),
    ...(reasoningTokens !== undefined ? { reasoningTokens } : {}),
  };
}

export function stripForeignThinking(
  history: NeutralMessage[],
  targetProvider: ProviderName,
): NeutralMessage[] {
  return history.map((msg) => {
    if (msg.role !== "assistant" || msg.origin === targetProvider) {
      return msg;
    }
    return {
      ...msg,
      blocks: msg.blocks
        .filter((b) => b.type !== "thinking")
        .map((b) => {
          if (b.type === "text") return { type: "text" as const, text: b.text };
          return {
            type: "tool_call" as const,
            id: b.id,
            name: b.name,
            arguments: b.arguments,
          };
        }),
    };
  });
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/**
 * A call's arguments as a wire delivered them: an object, or JSON text of one. Nothing at all means no
 * arguments. Anything else marks the call, since `{}` in its place would run the tool on its defaults.
 */
export function toolArguments(value: unknown): Pick<ToolCallBlock, "arguments" | "broken"> {
  if (value === undefined || value === null || (typeof value === "string" && !value.trim())) {
    return { arguments: {} };
  }
  let parsed: unknown = value;
  let why = "not an object";
  if (typeof value === "string") {
    try {
      parsed = JSON.parse(value);
    } catch (err) {
      why = (err as Error).message;
    }
  }
  if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
    return { arguments: parsed as Record<string, unknown> };
  }
  const received = typeof value === "string" ? value : JSON.stringify(value);
  return {
    arguments: {},
    broken: `The call did not run: its arguments were not valid JSON for an object (${why}). The last characters received were: ${received.slice(-80)}\nSend the call again with the complete arguments.`,
  };
}

/**
 * Mark a reply the output limit cut off, and refuse its last call even when its arguments parse: the calls
 * before it were finished when the next one began, the last may have had more to come. On every wire, since
 * a complete-looking object proves little: Anthropic's SDK closes partial JSON, Ollama and Gemini parse on
 * their side, and a gateway may do either. Sending one whole call again costs less than running half of one.
 */
export function markCutOff(reply: AssistantMessage, cutOff: boolean): AssistantMessage {
  if (!cutOff) return reply;
  const last = reply.blocks.findLast((b): b is ToolCallBlock => b.type === "tool_call");
  if (last) {
    last.broken =
      "The call did not run: your reply hit the output limit, so this call may be incomplete. Send a shorter one, for example write long content in several parts.";
  }
  return { ...reply, cutOff: true };
}
