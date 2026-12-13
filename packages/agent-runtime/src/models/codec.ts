import type {
  AssistantBlock,
  AssistantMessage,
  BuiltinProvider,
  ModelTurnInput,
  NeutralMessage,
  ToolCallBlock,
  ToolResultBlock,
  UserBlock,
} from "./types.js";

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
      return decodeAnthropicResponse(raw);
    case "openai":
      return decodeOpenAiResponse(raw);
    case "gemini":
      return decodeGeminiResponse(raw);
  }
}

export function encodeAnthropicRequest(input: ModelTurnInput): Record<string, unknown> {
  const messages = input.history.map((msg) =>
    msg.role === "user" ? encodeAnthropicUser(msg.blocks) : encodeAnthropicAssistant(msg),
  );
  return {
    model: input.target.model,
    max_tokens: input.target.maxTokens ?? 8192,
    system: input.system,
    thinking: { type: "adaptive" },
    output_config: { effort: input.target.effort },
    tools: input.tools.map((t) => ({
      name: t.name,
      description: t.description,
      input_schema: t.input_schema,
    })),
    messages,
  };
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

function encodeAnthropicAssistant(msg: AssistantMessage): Record<string, unknown> {
  const sameVendor = msg.origin === "anthropic";
  const content: Record<string, unknown>[] = [];
  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      if (!sameVendor) continue;
      const p = block.payload;
      if (p.kind === "redacted_thinking") {
        content.push({ type: "redacted_thinking", data: p.data });
      } else {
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
  return { role: "assistant", content };
}

export function decodeAnthropicResponse(raw: Record<string, unknown>): AssistantMessage {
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
        arguments: asRecord(rec.input),
      });
    }
  }
  return { role: "assistant", origin: "anthropic", blocks };
}

export function encodeOpenAiRequest(input: ModelTurnInput): Record<string, unknown> {
  const items: Record<string, unknown>[] = [];
  for (const msg of input.history) {
    if (msg.role === "user") {
      encodeOpenAiUser(msg.blocks, items);
    } else {
      encodeOpenAiAssistant(msg, items);
    }
  }
  return {
    model: input.target.model,
    store: false,
    instructions: input.system,
    reasoning: { effort: input.target.effort, summary: "auto" },
    include: ["reasoning.encrypted_content"],
    parallel_tool_calls: true,
    tools: input.tools.map((t) => ({
      type: "function",
      name: t.name,
      description: t.description,
      parameters: t.input_schema,
    })),
    input: items,
  };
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

function encodeOpenAiAssistant(msg: AssistantMessage, out: Record<string, unknown>[]): void {
  const sameVendor = msg.origin === "openai";
  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      if (!sameVendor) continue;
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

export function decodeOpenAiResponse(raw: Record<string, unknown>): AssistantMessage {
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
        arguments: parseJsonArgs(rec.arguments),
      };
      if (typeof rec.id === "string" && rec.id.length > 0) {
        callBlock.native = { item_id: rec.id };
      }
      blocks.push(callBlock);
    }
  }
  return { role: "assistant", origin: "openai", blocks };
}

export function encodeGeminiRequest(input: ModelTurnInput): Record<string, unknown> {
  const contents = input.history.map((msg) =>
    msg.role === "user" ? encodeGeminiUser(msg.blocks) : encodeGeminiAssistant(msg),
  );
  return {
    systemInstruction: { parts: [{ text: input.system }] },
    tools: [
      {
        functionDeclarations: input.tools.map((t) => ({
          name: t.name,
          description: t.description,
          parameters: t.input_schema,
        })),
      },
    ],
    generationConfig: {
      thinkingConfig: { thinkingLevel: input.target.effort },
    },
    contents,
  };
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

function encodeGeminiAssistant(msg: AssistantMessage): Record<string, unknown> {
  const sameVendor = msg.origin === "gemini";
  const parts: Record<string, unknown>[] = [];
  let sawToolCall = false;

  for (const block of msg.blocks) {
    if (block.type === "thinking") {
      // Never replay Anthropic/OpenAI thinking blocks into Gemini (C5).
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
  return { role: "model", parts };
}

export function decodeGeminiResponse(raw: Record<string, unknown>): AssistantMessage {
  const candidates = Array.isArray(raw.candidates) ? raw.candidates : [];
  const first = candidates[0] as Record<string, unknown> | undefined;
  const content = (first?.content ?? {}) as Record<string, unknown>;
  const parts = Array.isArray(content.parts) ? content.parts : [];
  const blocks: AssistantBlock[] = [];

  for (const item of parts) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const sig = typeof rec.thoughtSignature === "string" ? rec.thoughtSignature : undefined;

    if (rec.functionCall && typeof rec.functionCall === "object") {
      const fc = rec.functionCall as Record<string, unknown>;
      const block: ToolCallBlock = {
        type: "tool_call",
        id: String(fc.id ?? ""),
        name: String(fc.name ?? ""),
        arguments: asRecord(fc.args),
      };
      if (sig !== undefined) {
        block.sig = sig;
      }
      blocks.push(block);
    } else if (typeof rec.text === "string") {
      const block: AssistantBlock =
        sig !== undefined ? { type: "text", text: rec.text, sig } : { type: "text", text: rec.text };
      blocks.push(block);
    }
  }
  return { role: "assistant", origin: "gemini", blocks };
}

export function stripForeignThinking(
  history: NeutralMessage[],
  targetProvider: BuiltinProvider,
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

function parseJsonArgs(value: unknown): Record<string, unknown> {
  if (typeof value === "string") {
    try {
      return asRecord(JSON.parse(value));
    } catch {
      return {};
    }
  }
  return asRecord(value);
}
