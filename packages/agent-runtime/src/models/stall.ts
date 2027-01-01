import { BlockList, isIP } from "node:net";

// How long a request may go without content before it is closed. Sources for each number:
// docs/Agent运行时.md「等模型的上限和重试」.

export interface WaitLimits {
  hostedMs: number;
  /** A model on this computer or the local network: loading it and reading a long prompt take minutes. */
  localMs: number;
}

export const DEFAULT_WAIT_LIMITS: WaitLimits = { hostedMs: 600_000, localMs: 3_600_000 };

export class ModelStalledError extends Error {
  readonly code = "MODEL_STALLED";

  constructor(readonly waitedMs: number) {
    super(`The model sent no content for ${Math.round(waitedMs / 1000)} s; the request was closed.`);
    this.name = "ModelStalledError";
  }
}

/** Runs `send`, aborting its signal once `progress` was not called for `limitMs`. */
export async function withinWaitLimit<T>(
  limitMs: number,
  outer: AbortSignal | undefined,
  send: (signal: AbortSignal, progress: () => void) => Promise<T>,
): Promise<T> {
  const own = new AbortController();
  const timer = setTimeout(() => own.abort(new ModelStalledError(limitMs)), limitMs);
  try {
    return await send(outer ? AbortSignal.any([outer, own.signal]) : own.signal, () => timer.refresh());
  } catch (err) {
    throw own.signal.aborted && !outer?.aborted ? own.signal.reason : err;
  } finally {
    clearTimeout(timer);
  }
}

const LOCAL = new BlockList();
LOCAL.addSubnet("127.0.0.0", 8);
LOCAL.addSubnet("10.0.0.0", 8);
LOCAL.addSubnet("172.16.0.0", 12);
LOCAL.addSubnet("192.168.0.0", 16);
LOCAL.addSubnet("169.254.0.0", 16);
LOCAL.addAddress("::1", "ipv6");
LOCAL.addSubnet("fc00::", 7, "ipv6");
LOCAL.addSubnet("fe80::", 10, "ipv6");

/** Whether the endpoint is on this computer or the local network. */
export function isLocalEndpoint(baseUrl: string | undefined): boolean {
  if (!baseUrl || !URL.canParse(baseUrl)) return false;
  const host = new URL(baseUrl).hostname.replace(/^\[|\]$/g, "");
  const version = isIP(host);
  return version ? LOCAL.check(host, version === 6 ? "ipv6" : "ipv4") : /(^|\.)(localhost|local)$/.test(host);
}

/**
 * For `fetch`, which gives up by itself after 300 s without a byte. The process's own dispatcher does the
 * work, so a proxy set there stays in use; @google/genai does the same. Not `undici`'s `Agent`: one of another
 * major version than the `fetch` built into Node fails every request.
 */
export const NO_FETCH_TIMEOUT: object = {
  dispatcher: {
    dispatch(options: object, handler: unknown): boolean {
      const own = (globalThis as unknown as Record<symbol, { dispatch(o: object, h: unknown): boolean }>)[
        Symbol.for("undici.globalDispatcher.1")
      ];
      // `fetch` would wait for an answer that nobody asked for.
      if (!own) throw new Error("This Node.js does not show the dispatcher of its fetch.");
      return own.dispatch({ ...options, headersTimeout: 0, bodyTimeout: 0 }, handler);
    },
  },
};
