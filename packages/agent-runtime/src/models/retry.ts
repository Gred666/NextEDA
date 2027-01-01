import { setTimeout as sleep } from "node:timers/promises";
import type { AssistantMessage, StreamDelta } from "./types.js";

// The one place a failed model request is sent again: the SDKs' own retries are off, as they say nothing while
// they wait. Sources for each number: docs/Agent运行时.md「等模型的上限和重试」.

export interface RetryPolicy {
  /** Tries of one request, the first included. */
  maxTries: number;
  /** No further try of a request this long after its first one: a gateway may take minutes to fail each time. */
  giveUpAfterMs: number;
  /** Retries of a whole turn, its subagents included. */
  maxRetriesPerTurn: number;
  /** The first pause; each further one is twice as long. */
  baseDelayMs: number;
}

export const DEFAULT_RETRY_POLICY: RetryPolicy = {
  maxTries: 6,
  giveUpAfterMs: 300_000,
  maxRetriesPerTurn: 10,
  baseDelayMs: 1000,
};

/** A server that asks for a longer pause than this is not waited for. */
const MAX_ASKED_MS = 60_000;

export type RetryReason = "rate_limit" | "overloaded" | "server_error" | "connection";

export interface RetryWait {
  reason: RetryReason;
  seconds: number;
  /** Which try comes after the pause: 2 for the first retry. */
  attempt: number;
}

/** A turn's retries, counted over every request that shares this object. */
export type TurnRetries = RetryPolicy & { used: number };

export async function withRetries(
  send: (onDelta?: (delta: StreamDelta) => void) => Promise<AssistantMessage>,
  options: {
    retries: TurnRetries;
    onWait: (wait: RetryWait) => void;
    onDelta?: (delta: StreamDelta) => void;
    signal?: AbortSignal;
  },
): Promise<AssistantMessage> {
  const { retries, signal, onDelta } = options;
  const startedAt = performance.now();
  for (let attempt = 1; ; attempt++) {
    // What the person has read cannot be taken back: a second reply would follow half of the first.
    let shown = false;
    const show = (delta: StreamDelta) => {
      shown = true;
      onDelta?.(delta);
    };
    try {
      return await send(onDelta && show);
    } catch (err) {
      const asked = shown || signal?.aborted ? undefined : retryDelayMs(err);
      if (asked === undefined || asked > MAX_ASKED_MS) throw err;
      // Jitter, so requests that failed together do not come back together.
      const delay = Math.max(asked, retries.baseDelayMs * 2 ** (attempt - 1) * (0.5 + Math.random() / 2));
      if (
        attempt >= retries.maxTries ||
        retries.used >= retries.maxRetriesPerTurn ||
        performance.now() - startedAt + delay > retries.giveUpAfterMs
      ) {
        throw err;
      }
      retries.used++;
      options.onWait({ reason: reasonOf(err), seconds: Math.ceil(delay / 1000), attempt: attempt + 1 });
      await sleep(delay, undefined, { signal });
    }
  }
}

interface ProviderError {
  status?: unknown;
  statusCode?: unknown;
  code?: unknown;
  type?: unknown;
  message?: unknown;
  headers?: unknown;
}

/**
 * How long the server asks to be left alone before the same request is sent again, 0 when it does not say;
 * `undefined` when sending it again would not help.
 */
export function retryDelayMs(err: unknown): number | undefined {
  const told = headerOf(err, "x-should-retry");
  if (told === "false" || (told !== "true" && !isRetryableProviderError(err))) return undefined;
  // Another model may answer these (`ModelRouter`); the same one has had its time, or is not running.
  const codes = codesOf(err);
  if (codes.includes("MODEL_STALLED") || codes.includes("ECONNREFUSED") || isTooBigToLoad(err))
    return undefined;
  // Gemini writes a per-minute limit in the words of a used-up quota; the pause it names tells them apart.
  return askedDelayMs(err) ?? (isOutOfCredit(err) || PER_DAY.test(textOf(err)) ? undefined : 0);
}

/** In a limit's name or words, as in `free-models-per-day` and Gemini's `GenerateRequestsPerDay…`. */
const PER_DAY = /per.?day/i;

function askedDelayMs(err: unknown): number | undefined {
  const ms = Number.parseFloat(headerOf(err, "retry-after-ms") ?? "");
  if (ms >= 0) return ms;
  const after = headerOf(err, "retry-after");
  if (after !== undefined) {
    const wait = Number.isFinite(Number(after)) ? Number(after) * 1000 : Date.parse(after) - Date.now();
    if (Number.isFinite(wait)) return Math.max(0, wait);
  }
  // Gemini's SDK keeps no headers; its message is the response, with a google.rpc.RetryInfo in it. Quoted once
  // more when the answer was not marked as JSON. For a used-up day too it names a pause, of a second or so.
  const message = String((err as ProviderError | null)?.message);
  const info = PER_DAY.test(message) ? null : /retryDelay\W+([\d.]+)s/.exec(message);
  return info ? Number(info[1]) * 1000 : undefined;
}

function headerOf(err: unknown, name: string): string | undefined {
  const headers = (err as ProviderError | null)?.headers;
  return headers instanceof Headers ? (headers.get(name) ?? undefined) : undefined;
}

/**
 * Whether the account is out of money or quota, by what the vendors write: the status is 402, 429, 403 or 400.
 * Not by the code `insufficient_quota`, which Qwen also gives for tokens per minute, nor by a link to the
 * billing page, which OpenAI and Groq add to a limit per minute.
 */
export function isOutOfCredit(err: unknown): boolean {
  const { status, code, message = err } = (err ?? {}) as ProviderError;
  return (
    status === 402 ||
    /insufficient(?!_quota)[\w ]{0,20}(balance|credit|fund|quota)|balance is insufficient|credit.balance|(?<!\/)\bbilling\b|exceeded your current quota|(spend|usage|budget).?limit|arrearage|overdue|in good standing|free.?(tier|allocated)|余额|欠费|使用上限/i.test(
      `${code} ${message}`,
    )
  );
}

/** Whether Ollama has not the memory to load the model, which it answers with a 500. */
export function isTooBigToLoad(err: unknown): boolean {
  return /requires more system memory|unable to load full model/i.test(textOf(err ?? {}));
}

/** Why a request failed, when another try may help; the person may have to make it. */
export function retryReason(err: unknown): RetryReason | undefined {
  return isRetryableProviderError(err) ? reasonOf(err) : undefined;
}

function reasonOf(err: unknown): RetryReason {
  const status = statusOf(err);
  const text = textOf(err);
  if (status === 429 || /rate.?limit/i.test(text)) return "rate_limit";
  if (status === 529 || status === 503 || /overloaded/i.test(text)) return "overloaded";
  return status !== undefined || /server_error|api_error/.test(text) ? "server_error" : "connection";
}

/** Whether another try, key or model may succeed where this request failed. */
export function isRetryableProviderError(err: unknown): boolean {
  if (!err || typeof err !== "object" || isAbortError(err)) return false;
  const status = statusOf(err);
  if (status !== undefined) return [408, 409, 429].includes(status) || status >= 500;
  return (
    codesOf(err).some((code) => RETRYABLE_CODES.has(String(code).toUpperCase())) ||
    // An error inside a stream has no status. A stream that just ends is a connection that was closed.
    /rate.?limit|timeout|overloaded|server_error|api_error|stream ended|ended the stream/i.test(textOf(err))
  );
}

const RETRYABLE_CODES = new Set([
  "MODEL_STALLED",
  "ETIMEDOUT",
  "ECONNRESET",
  "ECONNABORTED",
  "ECONNREFUSED",
  "EPIPE",
  "ENOTFOUND",
  "EAI_AGAIN",
  "ENETDOWN",
  "ENETUNREACH",
  "EHOSTDOWN",
  "EHOSTUNREACH",
  "UND_ERR_CONNECT_TIMEOUT",
  "UND_ERR_SOCKET",
  // The proxy did not get through to the server.
  "UND_ERR_ABORTED",
]);

/** OpenRouter puts the status of an error inside a stream in `code`. */
function statusOf(err: unknown): number | undefined {
  const { status, statusCode, code } = err as ProviderError;
  return [status, statusCode, code].find((n) => typeof n === "number");
}

const textOf = (err: unknown) => {
  const { type, code, message } = err as ProviderError;
  return `${type} ${code} ${message}`;
};

/** The SDKs and `fetch` keep the socket's error a few causes down, behind "Connection error.". */
function codesOf(err: unknown): unknown[] {
  const codes: unknown[] = [];
  for (let e = err; e && typeof e === "object" && codes.length < 4; e = (e as { cause?: unknown }).cause) {
    codes.push((e as ProviderError).code);
  }
  return codes;
}

export function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const rec = err as { name?: unknown; code?: unknown; cause?: unknown };
  if (rec.name === "AbortError" || rec.name === "APIUserAbortError" || rec.code === "ABORT_ERR") {
    return true;
  }
  if (rec.cause && typeof rec.cause === "object" && rec.cause !== err) {
    const cause = rec.cause as { name?: unknown; code?: unknown };
    return cause.name === "AbortError" || cause.name === "APIUserAbortError" || cause.code === "ABORT_ERR";
  }
  return false;
}
