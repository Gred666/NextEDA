import type { UserBlock } from "./models/types.js";
import { MAX_READ_LIMIT_CHARS, outlineOf, READ_TOOL_OUTPUT_TOOL_NAME } from "./tool-output.js";

// A pasted netlist of half a megabyte does not fit a 128K window at all, and in a larger one it goes out again
// with every request. What one read would bring back anyway stays in the conversation.
const MAX_INLINE_CHARS = MAX_READ_LIMIT_CHARS;
/** The note about a saved one takes 2,000 characters, 4,000 for JSON: up to this long, the text itself stays. */
const MIN_SAVED_CHARS = 4_000;

/** Starts a block the user pasted instead of typing. The rest of its first line says how long it is and where. */
const PASTED = "[pasted_text]";
const FIRST_LINE = /^\[pasted_text\] (\d+) characters, (\d+) lines(?:, saved as ([\w-]+\/[\w.-]+))?\. .*\n/;
const HEAD = "\nHead:\n";
const TAIL = "\n…\nTail:\n";

/** What people see of a pasted text. */
export interface Paste {
  chars: number;
  lines: number;
  /** All of it, or how it begins when it is kept in a file. */
  start: string;
}

/**
 * The blocks of a user message for what was pasted into it. `save` keeps a text and gives the id to read it
 * back by. Without it, or when it fails, a long text stays in the conversation: the user's words are never cut.
 */
export function pasteBlocks(pastes: readonly string[], save?: (text: string) => string): UserBlock[] {
  let inline = 0;
  return pastes.map((text) => {
    const lines = text.replace(/\n$/, "").split("\n").length;
    const size = `${PASTED} ${text.length} characters, ${lines} lines`;
    const long = text.length > MIN_SAVED_CHARS && inline + text.length > MAX_INLINE_CHARS;
    const id = long ? saved(text, save) : undefined;
    if (id === undefined) {
      inline += text.length;
      return { type: "text", text: `${size}. The user pasted this:\n${text}` };
    }
    const how = `The user pasted it. It is too long for the conversation, so this is only how it looks: search or read it with ${READ_TOOL_OUTPUT_TOOL_NAME} {"id": "${id}"}.`;
    return { type: "text", text: `${size}, saved as ${id}. ${how}\n${outlineOf(text)}` };
  });
}

function saved(text: string, save: ((text: string) => string) | undefined): string | undefined {
  try {
    return save?.(text);
  } catch {
    return undefined;
  }
}

/** The paste in a block `pasteBlocks` made, with its id when it was saved. Undefined for any other block. */
export function pasteIn(block: { type: string; text?: string }): (Paste & { id?: string }) | undefined {
  if (block.type !== "text" || !block.text?.startsWith(PASTED)) return undefined;
  const line = FIRST_LINE.exec(block.text);
  if (!line) return undefined;
  const [first, chars, lines, id] = line;
  const size = { chars: Number(chars), lines: Number(lines) };
  if (!id) return { ...size, start: block.text.slice(first.length) };
  const from = block.text.indexOf(HEAD, first.length - 1) + HEAD.length;
  return { ...size, start: block.text.slice(from, block.text.lastIndexOf(TAIL)), id };
}
