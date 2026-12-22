/**
 * Telling a "your request is too long" refusal apart from other errors (#238), and reading the limit the
 * server states, so an agent can lower the model's window, fold its history and try once more.
 *
 * Wordings, from the vendors' documentation and the servers' own messages:
 * - OpenAI and most OpenAI-compatible servers (vLLM, DeepSeek, relays): code `context_length_exceeded`,
 *   "This model's maximum context length is 32768 tokens. However, you requested 40000 tokens ...".
 * - Anthropic: "prompt is too long: 210000 tokens > 200000 maximum".
 * - Gemini: "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576)".
 * - DashScope (Qwen), code `InternalError.Algo.InvalidParameter`: "Range of input length should be [1, 30720]"
 *   (its error-code page; the other wording it lists comes with code `context_length_exceeded`).
 * Only client errors count (HTTP 400 or 413, or no status at all with one of these wordings): a 5xx or a
 * rate limit that happens to mention a length is not an overflow.
 */

const PATTERNS: Array<{ test: RegExp; limit?: RegExp }> = [
  { test: /context_length_exceeded/i },
  { test: /maximum context length is\s*\d+/i, limit: /maximum context length is\s*(\d+)/i },
  { test: /prompt is too long/i, limit: /tokens?\s*>\s*(\d+)\s*maximum/i },
  {
    test: /input token count .* exceeds the maximum number of tokens allowed/i,
    limit: /maximum number of tokens allowed\s*\(?(\d+)/i,
  },
  {
    test: /range of input length should be \[\s*\d+\s*,\s*\d+\s*\]/i,
    limit: /range of input length should be \[\s*\d+\s*,\s*(\d+)\s*\]/i,
  },
  { test: /context (?:length|window) (?:exceeded|is exceeded|too long)/i },
  { test: /exceeds? (?:the )?(?:model's )?context (?:length|window)/i },
];

/** Every message string an SDK error may carry: its own message, a nested `error`, a `code`. */
function textsOf(err: unknown): string[] {
  const out: string[] = [];
  const visit = (v: unknown, depth: number) => {
    if (depth > 3 || v === null || v === undefined) return;
    if (typeof v === "string") out.push(v);
    else if (v instanceof Error) {
      out.push(v.message);
      visit((v as { code?: unknown }).code, depth + 1);
      visit((v as { error?: unknown }).error, depth + 1);
    } else if (typeof v === "object") {
      const o = v as Record<string, unknown>;
      for (const k of ["message", "code", "type", "error"]) visit(o[k], depth + 1);
    }
  };
  visit(err, 0);
  return out;
}

function statusOf(err: unknown): number | undefined {
  const status = (err as { status?: unknown } | null)?.status;
  return typeof status === "number" ? status : undefined;
}

/**
 * Whether `err` says the request was longer than the model's window, and the window the server states
 * when it states one. Undefined for any other error.
 */
export function contextOverflow(err: unknown): { limit?: number } | undefined {
  const status = statusOf(err);
  if (status !== undefined && status !== 400 && status !== 413) return undefined;
  const texts = textsOf(err);
  if (!PATTERNS.some(({ test }) => texts.some((t) => test.test(t)))) return undefined;
  // The code may come in one field and the wording with the limit in another: look in every text.
  for (const t of texts) {
    for (const { limit } of PATTERNS) {
      const n = Number(limit?.exec(t)?.[1]);
      if (Number.isInteger(n) && n >= 1) return { limit: n };
    }
  }
  return {};
}
