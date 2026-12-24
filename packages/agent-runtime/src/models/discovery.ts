/**
 * Reading model facts from a provider's own endpoints (#238): the context window above all, so the agents
 * fold before an unknown model overflows. Everything here is best effort: an endpoint that is missing,
 * slow or shaped differently yields nothing, never an error.
 *
 * Sources, checked against the vendors' documentation on 2026-12-23:
 * - OpenRouter `GET /api/v1/models`: `context_length`, `top_provider.context_length`,
 *   `top_provider.max_completion_tokens`, `pricing`, `supported_parameters`.
 * - vLLM and SGLang `GET /v1/models`: `max_model_len`, the longest context the server was started with.
 * - Ollama `GET /api/ps`: `context_length` of a loaded model, the length `ollama ps` shows as allocated.
 *   `POST /api/show` gives `num_ctx` in `parameters` when a Modelfile sets it. Its
 *   `model_info["<arch>.context_length"]` is the trained maximum, not what the server runs with (its default
 *   is 4K, 32K or 256K by VRAM), so it is never used: it would overstate the window.
 */

import type { ProviderRegistry } from "./registry.js";
import type { ProviderConfig } from "./types.js";

export interface DiscoveredModel {
  id: string;
  /** Context window in tokens, the smallest the listing states. */
  contextWindow?: number;
  maxOutputTokens?: number;
  /** Prices exactly as the endpoint gives them (OpenRouter: USD per token, as strings). */
  pricing?: Record<string, string>;
  supportedParameters?: string[];
}

export type WindowSource = "listing" | "ollama-ps" | "ollama-num-ctx";

type Fetch = typeof fetch;

const positiveInt = (raw: unknown): number | undefined =>
  typeof raw === "number" && Number.isFinite(raw) && raw >= 1 ? Math.floor(raw) : undefined;

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null;

/** One `/models` listing entry, whatever server wrote it. Entries without an id are dropped. */
export function parseModelListing(payload: unknown): DiscoveredModel[] {
  const data = isRecord(payload) && Array.isArray(payload.data) ? payload.data : [];
  const out: DiscoveredModel[] = [];
  for (const item of data) {
    if (!isRecord(item) || typeof item.id !== "string" || item.id === "") continue;
    const top = isRecord(item.top_provider) ? item.top_provider : {};
    const windows = [
      positiveInt(item.context_length),
      positiveInt(top.context_length),
      positiveInt(item.max_model_len),
    ].filter((n): n is number => n !== undefined);
    const model: DiscoveredModel = { id: item.id };
    if (windows.length > 0) model.contextWindow = Math.min(...windows);
    const maxOut = positiveInt(top.max_completion_tokens);
    if (maxOut !== undefined) model.maxOutputTokens = maxOut;
    if (isRecord(item.pricing)) {
      const pricing = Object.fromEntries(
        Object.entries(item.pricing).filter((e): e is [string, string] => typeof e[1] === "string"),
      );
      if (Object.keys(pricing).length > 0) model.pricing = pricing;
    }
    if (Array.isArray(item.supported_parameters)) {
      const params = item.supported_parameters.filter((p): p is string => typeof p === "string");
      if (params.length > 0) model.supportedParameters = params;
    }
    out.push(model);
  }
  return out;
}

/** Ollama's native API sits beside its OpenAI-compatible one: `http://host:11434/v1` → `http://host:11434`. */
export function ollamaRoot(baseUrl: string): string {
  return baseUrl.replace(/\/+$/, "").replace(/\/v1$/, "");
}

/** `num_ctx` from Ollama's `parameters` text (`num_ctx 8192` on a line of its own). */
export function numCtxOf(parameters: unknown): number | undefined {
  if (typeof parameters !== "string") return undefined;
  const m = /^\s*num_ctx\s+(\d+)\s*$/m.exec(parameters);
  return m ? positiveInt(Number(m[1])) : undefined;
}

/** Ollama names a model `qwen3` or `qwen3:latest`; either spelling means the same model. */
const sameOllamaModel = (a: string, b: string) =>
  a === b || a.replace(/:latest$/, "") === b.replace(/:latest$/, "");

/**
 * The window an Ollama server runs a model with: the loaded model's `context_length` from `/api/ps`, else
 * the `num_ctx` its Modelfile sets. Undefined when the model is not loaded and sets none: the server's
 * default depends on VRAM, which the API does not report.
 *
 * `skipLoaded` leaves `/api/ps` out: a provider on the native route (`ollama-chat`) sends `num_ctx` itself,
 * so the loaded length is only what an earlier request (or the VRAM default) asked for, not a limit.
 */
export async function ollamaContextWindow(
  baseUrl: string,
  model: string,
  fetchFn: Fetch,
  signal?: AbortSignal,
  skipLoaded = false,
): Promise<{ tokens: number; source: WindowSource } | undefined> {
  const root = ollamaRoot(baseUrl);
  const ps = skipLoaded ? undefined : await getJson(fetchFn, `${root}/api/ps`, { method: "GET", signal });
  if (isRecord(ps) && Array.isArray(ps.models)) {
    for (const m of ps.models) {
      if (!isRecord(m)) continue;
      const names = [m.name, m.model].filter((n): n is string => typeof n === "string");
      const tokens = positiveInt(m.context_length);
      if (tokens !== undefined && names.some((n) => sameOllamaModel(n, model)))
        return { tokens, source: "ollama-ps" };
    }
  }
  const show = await getJson(fetchFn, `${root}/api/show`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ model }),
    signal,
  });
  const numCtx = isRecord(show) ? numCtxOf(show.parameters) : undefined;
  return numCtx === undefined ? undefined : { tokens: numCtx, source: "ollama-num-ctx" };
}

/** JSON from a URL, or undefined on any failure (network, status, body, abort). */
export async function getJson(fetchFn: Fetch, url: string, init: RequestInit): Promise<unknown> {
  try {
    const res = await fetchFn(url, init);
    if (!res.ok) return undefined;
    return await res.json();
  } catch {
    return undefined;
  }
}

/**
 * Only ask Ollama's native API where Ollama may be listening: the `ollama` preset, its default port, or this
 * machine. A remote relay never gets requests to paths it did not offer.
 */
function mayBeOllama(provider: ProviderConfig): boolean {
  if (provider.id === "ollama") return true;
  try {
    const url = new URL(provider.baseUrl ?? "");
    return url.port === "11434" || ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  } catch {
    return false;
  }
}

type KeyOptions = { apiKey?: string; env?: Record<string, string | undefined> };

/**
 * Like `ProviderRegistry.discoverModels`, keeping what the listing says about each model: its context
 * window, output limit, prices and supported parameters, where the server gives them (#238).
 */
export async function discoverModelSpecs(
  registry: ProviderRegistry,
  providerId: string,
  options: KeyOptions & { fetchImpl?: typeof fetch } = {},
): Promise<DiscoveredModel[]> {
  const provider = registry.get(providerId);
  if (!provider) throw new Error(`Unknown provider "${providerId}".`);
  if (!provider.baseUrl) {
    throw new Error(`Provider "${providerId}" has no baseUrl configured for /models discovery.`);
  }
  const response = await (options.fetchImpl ?? fetch)(`${provider.baseUrl.replace(/\/+$/, "")}/models`, {
    method: "GET",
    headers: registry.discoveryHeaders(provider, options),
  });
  if (!response.ok) {
    throw new Error(
      `Model discovery failed for "${providerId}" (${response.status} ${response.statusText}).`,
    );
  }
  return parseModelListing(await response.json());
}

/**
 * Read the windows of `models` from the provider's own endpoints: its `/models` listing (OpenRouter, vLLM,
 * SGLang), then, for models still unknown, Ollama's `/api/ps` and `/api/show` where Ollama may be listening.
 * What it finds is remembered in the registry, below a stated `contextWindows` entry and above the
 * provider default. Best effort: unreachable or unfamiliar endpoints leave a model out of the result.
 */
export async function detectContextWindows(
  registry: ProviderRegistry,
  providerId: string,
  models: string[],
  options: KeyOptions & { fetchImpl?: typeof fetch; timeoutMs?: number } = {},
): Promise<Record<string, { tokens: number; source: WindowSource }>> {
  const provider = registry.get(providerId);
  const found: Record<string, { tokens: number; source: WindowSource }> = {};
  if (!provider?.baseUrl || models.length === 0) return found;
  const fetchFn = options.fetchImpl ?? fetch;
  const signal = AbortSignal.timeout(options.timeoutMs ?? 5_000);
  const listing = parseModelListing(
    await getJson(fetchFn, `${provider.baseUrl.replace(/\/+$/, "")}/models`, {
      method: "GET",
      headers: registry.discoveryHeaders(provider, options),
      signal,
    }),
  );
  for (const model of new Set(models)) {
    const listed = listing.find((m) => m.id === model)?.contextWindow;
    const hit =
      listed !== undefined
        ? { tokens: listed, source: "listing" as const }
        : mayBeOllama(provider)
          ? await ollamaContextWindow(
              provider.baseUrl,
              model,
              fetchFn,
              signal,
              provider.wireApi === "ollama-chat",
            )
          : undefined;
    if (!hit || !registry.rememberDetectedWindow(providerId, model, hit.tokens)) continue;
    found[model] = hit;
  }
  return found;
}
