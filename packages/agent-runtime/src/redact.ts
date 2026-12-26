// Keys and passwords must not reach the model or the session file. Text on its way into the history (tool
// results, what the user types, a loaded session) has them replaced by a placeholder. The value is never put
// back into tool arguments: cards, receipts and the audit log record arguments.

import { createHash } from "node:crypto";
import type { NeutralMessage, TextBlock } from "./models/types.js";

/** The values of the variables that hold keys by their name. Short ones are words more often than keys. */
export function secretValues(env: Readonly<Record<string, string | undefined>>): string[] {
  return Object.entries(env).flatMap(([name, value]) =>
    /KEY|TOKEN|SECRET|PASSWORD/i.test(name) && value && value.length >= 8 ? [value] : [],
  );
}

/** The same value always gets the same placeholder, so the model can match places and the cache holds. */
const placeholder = (value: string) =>
  `[hidden-secret:${createHash("sha256").update(value).digest("hex").slice(0, 8)}]`;
const PLACEHOLDER_RE = /\[hidden-secret:[0-9a-f]{8}\]/;

// Not inside a longer word or base64 run; JSON-escaped text puts `\n` right before a key.
const START = String.raw`(?:(?<![A-Za-z0-9+/_-])|(?<=\\[nrt]))`;

/** Formats that are a credential and nothing else. The last one is Zhipu's: it has no prefix. */
const KNOWN_FORMAT_RE = new RegExp(
  `${START}(?:${[
    String.raw`sk-(?=[A-Za-z_-]*\d)[\w-]{20,}`,
    String.raw`github_pat_\w{20,}`,
    "gh[pousr]_[A-Za-z0-9]{16,}",
    String.raw`glpat-[\w-]{16,}`,
    "npm_[A-Za-z0-9]{30,}",
    "xox[baprs]-[A-Za-z0-9-]{10,}",
    String.raw`AIza[\w-]{30,}`,
    "AKIA[0-9A-Z]{16}(?![A-Za-z0-9])",
    String.raw`eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}`,
    String.raw`[0-9a-f]{32}\.[A-Za-z0-9]{16}(?![A-Za-z0-9])`,
  ].join("|")})`,
  "g",
);

/** A PEM private key, cut off or whole; `\n` may be escaped. Group 1 is the body. */
const PEM_RE =
  /-----BEGIN [A-Z ]{0,30}PRIVATE KEY-----((?:[A-Za-z0-9+/=\s,:]+|\\[rn]|-(?!----))*)(?:-----END [A-Z ]{0,30}PRIVATE KEY-----)?/g;

// In JSON text a backslash is taken only together with the quote it escapes, or the JSON stops parsing.
const AUTHORIZATION_RE =
  /(authorization(?:\\?["'])?\s*[:=]\s*(?:\\?["'])?(?:bearer|token|basic)\s+)([\w.~+/=-]{16,})/gi;
const AUTHORIZATION_KEY_RE = /authorization$/i;
const AUTHORIZATION_VALUE_RE = /^([ \t]*(?:bearer|token|basic)\s+)([\w.~+/=-]{16,})/i;

/**
 * `name = value` where the name says it is a secret, in `.env`, JSON, YAML or code. Not the `nextPageToken` kind:
 * the model has to hand that one back to the tool.
 */
const NAMED_RE =
  /((?:api[_-]?key|access[_-]?key|private[_-]?key|secret|(?<!(?:page|next|sync|continuation)[_-]?)token|passw(?:or)?d)(?:[_-]?(?:key|value|base))?s?(?:\\?["'])?[ \t]*[:=：][ \t]*(?:\\?["'])?)([^\s"'`\\,;&<>()[\]{}|]{16,})/gi;
const NAMED_KEY_RE =
  /(?:api[_-]?key|access[_-]?key|private[_-]?key|secret|(?<!(?:page|next|sync|continuation)[_-]?)token|passw(?:or)?d)(?:[_-]?(?:key|value|base))?s?$/i;
const NAMED_VALUE_RE = /^[ \t]*([^\s"'`\\,;&<>()[\]{}|]{16,})/;

/** Code and examples after such a name: `a.b.c`, `AN_ENV_NAME`, `$VAR`, a path or link, `your-key`. */
const NOT_A_VALUE_RE =
  /^(?:[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)+$|[A-Z][A-Z0-9_]*$|\$|\.{0,2}\/|[a-z][a-z0-9+.-]*:\/\/|your|xxx)/;

const looksSecret = (value: string) =>
  /\d/.test(value) && /[A-Za-z]/.test(value) && !NOT_A_VALUE_RE.test(value);

export interface Redactor {
  text(text: string): string;
  /** Redact tool arguments structurally, without round-tripping through JSON.parse. */
  args(record: Record<string, unknown>): Record<string, unknown>;
  /** Every part of a message that is sent as text. Images are left alone. */
  message<T extends NeutralMessage>(message: T): T;
}

/** `known` are values hidden wherever they appear, whatever they look like. */
export function createRedactor(known: Iterable<string | undefined>): Redactor {
  const exactMap = new Map<string, string>();
  for (const v of known) {
    if (v === undefined || v.length < 8) continue;
    const tag = placeholder(v);
    // Tool results are often JSON, where a quote or backslash in the value is escaped;
    // both forms of one key map to the same placeholder and are scanned once.
    exactMap.set(v, tag);
    exactMap.set(JSON.stringify(v).slice(1, -1), tag);
  }
  const exact = [...exactMap.entries()].sort(([a], [b]) => b.length - a.length);
  const text = (input: string): string => {
    let out = exact.reduce((done, [value, tag]) => done.split(value).join(tag), input);
    out = out.replace(PEM_RE, (all, body: string) => (body.trim().length < 16 ? all : placeholder(all)));
    out = out.replace(KNOWN_FORMAT_RE, placeholder);
    for (const re of [AUTHORIZATION_RE, NAMED_RE]) {
      out = out.replace(re, (all, name: string, value: string) =>
        looksSecret(value) ? name + placeholder(value) : all,
      );
    }
    return out;
  };
  const textBlock = <T extends { type: string }>(block: T): T =>
    block.type === "text" ? { ...block, text: text((block as unknown as TextBlock).text) } : block;
  const redactValue = (value: unknown, fieldName?: string): unknown => {
    if (typeof value === "string") {
      let out = text(value);
      if (fieldName !== undefined) {
        if (AUTHORIZATION_KEY_RE.test(fieldName)) {
          out = out.replace(AUTHORIZATION_VALUE_RE, (all, prefix: string, secret: string) =>
            looksSecret(secret) ? prefix + placeholder(secret) : all,
          );
        } else if (NAMED_KEY_RE.test(fieldName)) {
          out = out.replace(NAMED_VALUE_RE, (all, secret: string) =>
            looksSecret(secret) ? all.slice(0, all.length - secret.length) + placeholder(secret) : all,
          );
        }
      }
      return out;
    }
    if (Array.isArray(value)) {
      let changed = false;
      const next = value.map((item) => {
        const clean = redactValue(item);
        if (clean !== item) changed = true;
        return clean;
      });
      return changed ? next : value;
    }
    if (value !== null && typeof value === "object") {
      return redactRecord(value as Record<string, unknown>);
    }
    return value;
  };
  const redactRecord = (record: Record<string, unknown>): Record<string, unknown> => {
    let changed = false;
    const out: Record<string, unknown> = {};
    for (const [key, item] of Object.entries(record)) {
      const cleanKey = text(key);
      const cleanItem = redactValue(item, key);
      if (cleanKey !== key || cleanItem !== item) changed = true;
      out[cleanKey] = cleanItem;
    }
    return changed ? out : record;
  };
  return {
    text,
    args: redactRecord,
    message<T extends NeutralMessage>(message: T): T {
      const all: Array<NeutralMessage["blocks"][number]> = message.blocks;
      const blocks = all.flatMap<NeutralMessage["blocks"][number]>((block) => {
        if (block.type === "tool_result") return [{ ...block, blocks: block.blocks.map(textBlock) }];
        if (block.type === "tool_call") {
          const cleanArgs = redactRecord(block.arguments);
          const broken = block.broken !== undefined ? text(block.broken) : undefined;
          if (cleanArgs === block.arguments && broken === block.broken) return [block];
          return [
            {
              ...block,
              ...(cleanArgs === block.arguments ? {} : { arguments: cleanArgs }),
              ...(broken !== undefined ? { broken } : {}),
            },
          ];
        }
        if (block.type === "thinking") {
          const { kind, thinking, summary, text: said } = block.payload;
          // Plain reasoning text is sent back as it is kept, and some endpoints insist on getting it.
          if (kind === "reasoning_content" && typeof said === "string") {
            return [{ ...block, payload: { ...block.payload, text: text(said) } }];
          }
          // The other vendors sign thinking blocks, so one that holds a key is left out rather than edited.
          const written = JSON.stringify([thinking, summary, said]);
          return text(written) === written ? [block] : [];
        }
        return [textBlock(block)];
      });
      return { ...message, blocks } as T;
    },
  };
}

/** Why a tool call may not run, when its arguments hold a placeholder instead of the value it stands for. */
export function hiddenValueRefusal(args: Record<string, unknown>): string | undefined {
  const found = PLACEHOLDER_RE.exec(JSON.stringify(args));
  if (!found) return undefined;
  return `Not run: the arguments contain ${found[0]}, which stands for a key or password hidden from you. It is not the value, and writing it into a file would destroy the real key. Use a command that reads the key from its file itself, or leave that line as it is.`;
}
