import type {
  AssistantBlock,
  AssistantMessage,
  NeutralMessage,
  StreamDelta,
  TextBlock,
} from "./models/types.js";

/** How often a reply cut off by the output limit is asked for the rest. */
export const MAX_CONTINUATIONS = 2;

// A user message, not an assistant prefill: Claude 4.6 and later refuse a prefill on every request.
const CONTINUE_NOTE =
  "[NextEDA] Your reply was cut off by the output limit. Continue from exactly where it stopped: output only the rest, starting with the next character. No preamble, no apology, nothing repeated.";
const BRIEF_NOTE =
  "[NextEDA] Your last attempt used the whole output limit on thinking and never answered. Think briefly and answer now, concisely.";

// What the person reads when the reply stays unfinished, in the product's language.
export const STILL_CUT_NOTE = "（回复太长，到这里被截断了，还没写完。说「继续」可以接着写。）";
export const NO_ANSWER_REPLY =
  "这次回复的长度全用在思考上了，还没写出答案。可以把问题拆小一些，或者把思考强度调低，再试一次。";
export const INTERRUPTED_NOTE = "（回复中断了，这条还没写完。）";

export interface ContinueOptions {
  /** What the cut reply answered. */
  history: readonly NeutralMessage[];
  send: (history: NeutralMessage[], onDelta?: (delta: StreamDelta) => void) => Promise<AssistantMessage>;
  onDelta?: (delta: StreamDelta) => void;
  /** Called with each further reply, for its usage. */
  onPiece: (piece: AssistantMessage) => void;
  /** How many more requests the turn's step budget allows. */
  room: number;
  signal?: AbortSignal;
}

export interface ContinuedReply {
  /** One reply: the pieces joined. `cutOff` stays set when it is still unfinished. */
  reply: AssistantMessage;
  requests: number;
  /** A further request failed: keep `reply`, then throw this. */
  error?: unknown;
}

/**
 * Ask for the rest of a reply the output limit cut off, and join the pieces. A reply that calls a tool is
 * left to the tool loop. Nothing is written here: the caller keeps the one joined message.
 */
export async function continueCutReply(
  first: AssistantMessage,
  options: ContinueOptions,
): Promise<ContinuedReply> {
  let reply = withoutCutThinking(first);
  let requests = 0;
  if (!first.cutOff || hasCall(first)) return { reply, requests };
  const limit = Math.min(MAX_CONTINUATIONS, options.room);
  const say = (text: string) => options.onDelta?.({ type: "text_delta", text });

  while (reply.cutOff && !hasCall(reply) && requests < limit) {
    // Blank text cannot be sent back: Claude refuses it.
    const soFar = textOf(reply).trim() ? textOf(reply) : "";
    // One retry for a reply that was all thinking; another would most likely think as long.
    if (!soFar && requests > 0) break;
    const tail = soFar.slice(-400);
    // The start of a continuation is held until it can no longer be a repeat of the end of what was shown.
    let held = "";
    let passing = !soFar;
    const release = () => {
      if (passing) return;
      passing = true;
      const rest = held.slice(repeated(tail, held));
      if (rest) say(rest);
    };
    // What has arrived of this piece, to keep if its request dies half way.
    let got = "";
    const onDelta = options.onDelta
      ? (delta: StreamDelta) => {
          if (delta.type === "text_delta") got += delta.text;
          if (delta.type !== "text_delta" || passing) return options.onDelta?.(delta);
          held += delta.text;
          if (!tail.includes(held)) release();
        }
      : undefined;
    requests++;
    let piece: AssistantMessage;
    try {
      options.signal?.throwIfAborted();
      piece = await options.send(
        soFar ? askForRest(options.history, reply) : askBriefly(options.history),
        onDelta,
      );
    } catch (error) {
      release();
      say(`${soFar || got ? "\n\n" : ""}${INTERRUPTED_NOTE}`);
      const added = got.slice(repeated(tail, got));
      const kept = !soFar
        ? { ...reply, blocks: added ? [{ type: "text" as const, text: added }] : [] }
        : added
          ? join(reply, { ...reply, blocks: [] }, added)
          : reply;
      return { reply: withNote(kept, INTERRUPTED_NOTE), requests, error };
    }
    release();
    options.onPiece(piece);
    if (!soFar) {
      reply = withoutCutThinking(piece);
      continue;
    }
    const added = textOf(piece).slice(repeated(tail, textOf(piece)));
    reply = join(reply, piece, added);
    // Nothing more and nothing to run does not make the half sentence whole.
    if (!added && !hasCall(piece)) reply.cutOff = true;
  }

  if (hasCall(reply)) return { reply, requests };
  if (!textOf(reply).trim() && (reply.cutOff || requests > 0)) {
    say(NO_ANSWER_REPLY);
    return { reply: { ...withNote(reply, NO_ANSWER_REPLY), cutOff: true }, requests };
  }
  if (reply.cutOff) {
    say(`\n\n${STILL_CUT_NOTE}`);
    reply = withNote(reply, STILL_CUT_NOTE);
  }
  return { reply, requests };
}

const hasCall = (reply: AssistantMessage) => reply.blocks.some((b) => b.type === "tool_call");

/**
 * A reply cut off while thinking again after its text ends in a thinking block without a signature, and
 * Claude refuses every later request that carries one.
 */
function withoutCutThinking(reply: AssistantMessage): AssistantMessage {
  if (!reply.cutOff || reply.blocks.at(-1)?.type !== "thinking") return reply;
  return { ...reply, blocks: reply.blocks.slice(0, -1) };
}

const textOf = (reply: AssistantMessage) =>
  reply.blocks.map((b) => (b.type === "text" ? b.text : "")).join("");

/**
 * How many characters at the start of `next` repeat the end of `before`. Only a repeat with 8 letters or
 * digits counts: closing braces and table rules repeat in text that is perfectly in order.
 */
function repeated(before: string, next: string): number {
  for (let n = Math.min(before.length, next.length); n > 0; n--) {
    if (before.endsWith(next.slice(0, n))) {
      return (next.slice(0, n).match(/[\p{L}\p{N}]/gu)?.length ?? 0) >= 8 ? n : 0;
    }
  }
  return 0;
}

function askForRest(history: readonly NeutralMessage[], reply: AssistantMessage): NeutralMessage[] {
  return [...history, reply, { role: "user", blocks: [{ type: "text", text: CONTINUE_NOTE }] }];
}

/** The thinking that ran out is not sent back: its last block may be unsigned, and nothing hangs on it. */
function askBriefly(history: readonly NeutralMessage[]): NeutralMessage[] {
  const last = history.at(-1);
  const note = { type: "text" as const, text: BRIEF_NOTE };
  return last?.role === "user"
    ? [...history.slice(0, -1), { role: "user", blocks: [...last.blocks, note] }]
    : [...history, { role: "user", blocks: [note] }];
}

/**
 * `piece` appended to `reply` as one message. Its thinking is left out: it was signed after the request to
 * continue, which the history does not keep. For the same reason its calls lose the item id OpenAI ties to
 * that reasoning.
 */
function join(reply: AssistantMessage, piece: AssistantMessage, added: string): AssistantMessage {
  const blocks: AssistantBlock[] = [...reply.blocks];
  if (added) {
    const at = blocks.findLastIndex((b) => b.type === "text");
    const block = blocks[at] as TextBlock | undefined;
    if (block) {
      // Mutating the text invalidates any Gemini thoughtSignature tied to the previous text.
      const { sig: _, ...plain } = block;
      blocks[at] = { ...plain, text: `${block.text}${added}` };
    } else blocks.push({ type: "text", text: added });
  }
  for (const block of piece.blocks) {
    if (block.type !== "tool_call") continue;
    const { native: _, ...call } = block;
    blocks.push(call);
  }
  const { cutOff: _, usage: __, ...rest } = reply;
  return {
    ...rest,
    blocks,
    // The last request's counts: they include everything before it, which is what measures the context.
    ...(piece.usage ? { usage: piece.usage } : {}),
    ...(piece.cutOff ? { cutOff: true } : {}),
  };
}

/** `note` as part of the reply's text, so it is what gets shown, saved and replayed. */
function withNote(reply: AssistantMessage, note: string): AssistantMessage {
  if (!textOf(reply).trim()) return { ...reply, blocks: [{ type: "text", text: note }] };
  const at = reply.blocks.findLastIndex((b) => b.type === "text");
  const blocks = [...reply.blocks];
  const { sig: _, ...plain } = blocks[at] as TextBlock;
  blocks[at] = { ...plain, text: `${plain.text}\n\n${note}` };
  return { ...reply, blocks };
}
