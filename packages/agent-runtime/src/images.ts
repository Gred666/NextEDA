import { createHash } from "node:crypto";
import type { ImageBlock, NeutralMessage, TextBlock } from "./models/types.js";

/** Largest image (decoded bytes) a tool result may attach; Anthropic's per-image limit. */
export const MAX_TOOL_IMAGE_BYTES = 5 * 1024 * 1024;

const EXTENSIONS: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/jpg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
};

export function imageSha256(block: ImageBlock): string {
  return createHash("sha256").update(Buffer.from(block.data, "base64")).digest("hex");
}

/** Where a session keeps an image's bytes, relative to the project root (POSIX separators). */
export function imageRelativePath(mediaType: string, sha256: string): string {
  return `.nexteda/images/${sha256}.${EXTENSIONS[mediaType.toLowerCase()] ?? "bin"}`;
}

export function decodedImageBytes(block: ImageBlock): number {
  return Buffer.from(block.data, "base64").length;
}

/** The message with every image (top level and inside tool results) passed through `map`. */
export function mapImages(
  message: NeutralMessage,
  map: (block: ImageBlock) => ImageBlock | TextBlock,
): NeutralMessage {
  if (message.role !== "user") return message;
  const hasImage = message.blocks.some(
    (b) => b.type === "image" || (b.type === "tool_result" && b.blocks.some((c) => c.type === "image")),
  );
  if (!hasImage) return message;
  return {
    role: "user",
    blocks: message.blocks.map((b) => {
      if (b.type === "image") return map(b);
      if (b.type === "tool_result") {
        return { ...b, blocks: b.blocks.map((c) => (c.type === "image" ? map(c) : c)) };
      }
      return b;
    }),
  };
}

/**
 * Replace every image in the history with a text note, for a model that takes no image input.
 * Returns the same history object when there was nothing to replace, so the request is unchanged.
 */
export function withholdImages(
  history: NeutralMessage[],
  note: (block: ImageBlock) => string,
): { history: NeutralMessage[]; count: number } {
  let count = 0;
  const next = history.map((msg) =>
    mapImages(msg, (block): TextBlock => {
      count++;
      return { type: "text", text: note(block) };
    }),
  );
  return count === 0 ? { history, count } : { history: next, count };
}

/**
 * Replace the images the model has already answered (an assistant message follows them) with a note
 * naming the file the session keeps them in. Only a fold calls this, so the prefix below the high
 * mark never changes; images in the newest user turn are still to be seen and stay.
 */
export function replaceInspectedImages(history: NeutralMessage[]): NeutralMessage[] {
  let lastAssistant = -1;
  for (let i = history.length - 1; i >= 0; i--) {
    if (history[i]?.role === "assistant") {
      lastAssistant = i;
      break;
    }
  }
  if (lastAssistant < 0) return history;
  const seen = history.slice(0, lastAssistant);
  const { history: replaced, count } = withholdImages(
    seen,
    (block) => `[inspected image: ${imageRelativePath(block.media_type, imageSha256(block))}]`,
  );
  return count === 0 ? history : [...replaced, ...history.slice(lastAssistant)];
}
