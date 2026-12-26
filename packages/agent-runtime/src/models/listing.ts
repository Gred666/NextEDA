/**
 * The models a provider offers, read from its own listing, for the user to pick from: with each one's
 * context window and thinking levels where the vendor says them, and without the ones that can't hold a
 * conversation. A listing that can't be read says why, and typing a model name always still works.
 *
 * Endpoints, checked against the vendors' documentation on 2026-12-24, none tried with a real key:
 * - Anthropic `GET /v1/models`: `max_input_tokens`, `max_tokens`, `capabilities`; `after_id` pages.
 *   https://platform.claude.com/docs/en/api/models/list
 * - OpenAI `GET /v1/models`: ids only. https://developers.openai.com/api/reference/resources/models/methods/list
 * - Gemini `GET /v1beta/models`: `inputTokenLimit`, `supportedGenerationMethods`, `thinking`; `pageToken`
 *   pages. https://aistudio.google.com/api-reference/models
 * - DeepSeek `GET /models`: `context_window`, `effort`, `input_modalities`, `output_modalities`.
 *   https://api-docs.deepseek.com/api/list-models
 * - DashScope `GET /api/v1/models`: `model_info`, `inference_metadata`; `page_no` pages.
 *   https://help.aliyun.com/zh/model-studio/list-models
 */

import { parseModelListing } from "./discovery.js";
import { type EffortSupport, effortSupport, REASONING_EFFORTS } from "./effort.js";
import { LOCAL_GATEWAY_PLACEHOLDER_KEY, type ProviderRegistry } from "./registry.js";
import type { ProviderConfig, ReasoningEffort, WireApi } from "./types.js";

export interface ListedModel {
  id: string;
  /** The vendor's display name. */
  name?: string;
  /** The context window in tokens: the longest prompt, or prompt and answer together where the vendor says so (DeepSeek). */
  contextWindow?: number;
  maxOutputTokens?: number;
  imageInput?: boolean;
  /** What the listing says about thinking levels; see `effortSupport` for what applies. */
  effort?: EffortSupport;
}

export interface ModelListing {
  models: ListedModel[];
  /** Listed models left out because they can't hold a conversation (embedding, speech, images…). */
  filtered: number;
  /** Why the listing could not be read, or could not be read to the end. */
  error?: string;
}

export interface ListModelsOptions {
  apiKey?: string;
  env?: Record<string, string | undefined>;
  /** Use this address in place of the provider's (a proxy the requests go to). */
  baseUrl?: string;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
}

const MAX_PAGES = 20;

/**
 * Words in a model id that mark a model which can't run the agent. Only for listings that don't say what a
 * model does; matched between separators, so `deliver` is not `live`.
 */
const NOT_FOR_CHAT =
  /(^|[-_./])(embed\w*|tts|asr|ocr|transcribe|whisper|audio|realtime|live|image|imagen|video|veo|sora|lyria|wan|cosyvoice|paraformer|sambert|rerank\w*|moderation|translate|aqa|nano-banana|babbage|davinci|dall-e)($|[-_./\d])/i;

type Json = Record<string, unknown>;
const record = (v: unknown): Json =>
  typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Json) : {};
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const text = (v: unknown): string | undefined => (typeof v === "string" && v !== "" ? v : undefined);
const count = (v: unknown): number | undefined =>
  typeof v === "number" && Number.isFinite(v) && v >= 1 ? Math.floor(v) : undefined;
const effortLevel = (v: unknown): v is ReasoningEffort => REASONING_EFFORTS.includes(v as ReasoningEffort);

/** One entry as read: `chat` is false when the listing (or, failing that, the name) rules it out. */
type Entry = ListedModel & { chat: boolean };

const entry = (id: string, chat: boolean, facts: Omit<ListedModel, "id">): Entry => ({
  id,
  chat,
  ...(Object.fromEntries(Object.entries(facts).filter(([, v]) => v !== undefined)) as Omit<
    ListedModel,
    "id"
  >),
});

function anthropicEntry(raw: unknown): Entry | undefined {
  const m = record(raw);
  const id = text(m.id);
  if (!id) return undefined;
  const caps = record(m.capabilities);
  const effort = record(caps.effort);
  const supported = (v: unknown) => record(v).supported;
  const adaptive = supported(record(record(caps.thinking).types).adaptive);
  return entry(id, true, {
    name: text(m.display_name),
    contextWindow: count(m.max_input_tokens),
    maxOutputTokens: count(m.max_tokens),
    imageInput: typeof supported(caps.image_input) === "boolean" ? !!supported(caps.image_input) : undefined,
    effort:
      typeof effort.supported === "boolean"
        ? {
            levels: effort.supported
              ? REASONING_EFFORTS.filter((level) => supported(effort[level]) === true)
              : [],
            ...(adaptive === false ? { adaptiveThinking: false } : {}),
            source: "Anthropic Models API",
          }
        : undefined,
  });
}

function geminiEntry(raw: unknown): Entry | undefined {
  const m = record(raw);
  const id = text(m.name)?.replace(/^models\//, "");
  if (!id) return undefined;
  return entry(id, list(m.supportedGenerationMethods).includes("generateContent") && !NOT_FOR_CHAT.test(id), {
    name: text(m.displayName),
    contextWindow: count(m.inputTokenLimit),
    maxOutputTokens: count(m.outputTokenLimit),
    effort: m.thinking === false ? { levels: [], source: "Gemini models.list" } : undefined,
  });
}

function dashScopeEntry(raw: unknown): Entry | undefined {
  const m = record(raw);
  const id = text(m.model);
  if (!id) return undefined;
  const info = record(m.model_info);
  const modality = record(m.inference_metadata);
  const output = list(modality.response_modality);
  const input = list(modality.request_modality);
  // The agent asks Qwen to think, and a thinking request may take less than the plain one.
  const window = [count(info.max_input_tokens), count(info.reasoning_max_input_tokens)].filter(
    (n): n is number => n !== undefined,
  );
  return entry(
    id,
    output.length ? output.includes("Text") && !NOT_FOR_CHAT.test(id) : !NOT_FOR_CHAT.test(id),
    {
      name: text(m.name),
      contextWindow: window.length ? Math.min(...window) : count(info.context_window),
      maxOutputTokens: count(info.max_output_tokens),
      imageInput: input.length ? input.includes("Image") : undefined,
    },
  );
}

/** An OpenAI-shaped `/models` entry, with whatever more the server adds (DeepSeek, OpenRouter, vLLM). */
function compatibleEntry(raw: unknown): Entry | undefined {
  const m = record(raw);
  const spec = parseModelListing({ data: [raw] })[0];
  if (!spec) return undefined;
  const architecture = record(m.architecture);
  const output = list(m.output_modalities ?? architecture.output_modalities);
  const input = list(m.input_modalities ?? architecture.input_modalities);
  const effort = record(m.effort);
  const levels = list(effort.supported_levels).filter(effortLevel);
  const preset = text(effort.default_level);
  return entry(spec.id, output.length ? output.includes("text") : !NOT_FOR_CHAT.test(spec.id), {
    name: text(m.name),
    contextWindow: count(m.context_window) ?? spec.contextWindow,
    maxOutputTokens: count(m.max_output_tokens) ?? spec.maxOutputTokens,
    imageInput: input.length ? input.includes("image") : undefined,
    effort: levels.length
      ? {
          levels,
          ...(effortLevel(preset) ? { default: preset } : {}),
          source: "the provider's /models listing",
        }
      : undefined,
  });
}

interface Page {
  entries: unknown[];
  next?: string;
}

interface Dialect {
  url: string;
  headers: Record<string, string>;
  page: (body: Json) => Page | undefined;
  parse: (raw: unknown) => Entry | undefined;
}

/** `{ data: [...] }`, the shape most listings use. */
const dataPage = (body: Json): Page | undefined =>
  Array.isArray(body.data) ? { entries: body.data } : undefined;

function withQuery(url: string, query: Record<string, string>): string {
  const out = new URL(url);
  for (const [k, v] of Object.entries(query)) out.searchParams.set(k, v);
  return out.toString();
}

/** Where and how to ask one provider. */
function dialect(
  provider: ProviderConfig,
  base: string | undefined,
  key: string | undefined,
  bearer: Record<string, string>,
): Dialect | undefined {
  const root = base?.replace(/\/+$/, "");
  const wire: WireApi = provider.wireApi;
  if (wire === "anthropic-messages") {
    const url = `${root ?? "https://api.anthropic.com"}/v1/models`;
    const { Authorization: _, ...rest } = bearer;
    return {
      url: withQuery(url, { limit: "1000" }),
      headers: { ...rest, "anthropic-version": "2023-06-01", ...(key ? { "x-api-key": key } : {}) },
      page: (body) => {
        const page = dataPage(body);
        const last = text(body.last_id);
        return page && body.has_more === true && last
          ? { ...page, next: withQuery(url, { limit: "1000", after_id: last }) }
          : page;
      },
      parse: anthropicEntry,
    };
  }
  if (wire === "gemini-generate-content") {
    const url = `${root ?? "https://generativelanguage.googleapis.com"}/v1beta/models`;
    const { Authorization: _, ...rest } = bearer;
    return {
      url: withQuery(url, { pageSize: "1000" }),
      headers: { ...rest, ...(key ? { "x-goog-api-key": key } : {}) },
      page: (body) => {
        if (!Array.isArray(body.models)) return undefined;
        const token = text(body.nextPageToken);
        return {
          entries: body.models,
          ...(token ? { next: withQuery(url, { pageSize: "1000", pageToken: token }) } : {}),
        };
      },
      parse: geminiEntry,
    };
  }
  if (provider.id === "qwen" && root?.endsWith("/compatible-mode/v1")) {
    const url = `${root.slice(0, -"/compatible-mode/v1".length)}/api/v1/models`;
    return {
      url: withQuery(url, { page_no: "1", page_size: "100" }),
      headers: bearer,
      page: (body) => {
        const output = record(body.output);
        if (!Array.isArray(output.models)) return undefined;
        const page = count(output.page_no) ?? 1;
        const size = count(output.page_size) ?? output.models.length;
        return {
          entries: output.models,
          ...(output.models.length > 0 && page * size < (count(output.total) ?? 0)
            ? { next: withQuery(url, { page_no: String(page + 1), page_size: String(size) }) }
            : {}),
        };
      },
      parse: dashScopeEntry,
    };
  }
  const url = root ?? (provider.id === "openai" ? "https://api.openai.com/v1" : undefined);
  return url ? { url: `${url}/models`, headers: bearer, page: dataPage, parse: compatibleEntry } : undefined;
}

/** What the model takes on this provider's connection, as far as anything says (see `effortSupport`). */
export function modelEffort(
  registry: ProviderRegistry,
  providerId: string,
  model: string,
): EffortSupport | undefined {
  const provider = registry.get(providerId);
  return (
    provider &&
    effortSupport(
      providerId,
      model,
      provider.wireApi,
      provider.compat,
      registry.listedEffort(providerId, model),
    )
  );
}

/**
 * List `providerId`'s models and remember their windows and thinking levels in the registry. Never throws for anything the provider or the network does: the reason comes
 * back in `error`, together with whatever pages were read before it.
 */
export async function listModels(
  registry: ProviderRegistry,
  providerId: string,
  options: ListModelsOptions = {},
): Promise<ModelListing> {
  const provider = registry.get(providerId);
  const failed = (error: string): ModelListing => ({ models: [], filtered: 0, error });
  if (!provider) return failed(`Unknown provider "${providerId}".`);
  const key = registry.resolveApiKeys(provider, options.apiKey, options.env)[0];
  if (!key) return failed(`No API key for "${providerId}".`);
  const asked = dialect(
    provider,
    options.baseUrl ?? provider.baseUrl,
    key === LOCAL_GATEWAY_PLACEHOLDER_KEY ? undefined : key,
    registry.discoveryHeaders(provider, options),
  );
  if (!asked) return failed(`"${providerId}" has no base URL to list models from.`);

  const signal = AbortSignal.timeout(options.timeoutMs ?? 10_000);
  const found = new Map<string, ListedModel>();
  let filtered = 0;
  let url: string | undefined = asked.url;
  let error: string | undefined;
  for (let n = 0; url && n < MAX_PAGES; n++) {
    let page: Page | undefined;
    try {
      const res: Response = await (options.fetchImpl ?? fetch)(url, { headers: asked.headers, signal });
      if (!res.ok) {
        error = `The model listing answered HTTP ${res.status}.`;
        break;
      }
      page = asked.page(record(await res.json()));
    } catch (err) {
      // The message of a failed fetch may quote the address; the address never holds the key.
      error = signal.aborted
        ? "The model listing did not answer in time."
        : `The model listing could not be read: ${err instanceof Error ? err.message : String(err)}`;
      break;
    }
    if (!page) {
      error = "The model listing is not in the expected shape.";
      break;
    }
    for (const raw of page.entries) {
      const parsed = asked.parse(raw);
      if (!parsed) continue;
      const { chat, ...model } = parsed;
      if (!chat) {
        filtered++;
        continue;
      }
      found.set(model.id, model);
      if (model.contextWindow) registry.rememberDetectedWindow(providerId, model.id, model.contextWindow);
      if (model.maxOutputTokens) registry.rememberListedOutput(providerId, model.id, model.maxOutputTokens);
      if (model.effort) registry.rememberListedEffort(providerId, model.id, model.effort);
    }
    url = page.next;
  }
  if (url && !error) error = `The model listing did not end after ${MAX_PAGES} pages.`;
  return {
    models: [...found.values()].sort((a, b) => a.id.localeCompare(b.id)),
    filtered,
    ...(error ? { error } : {}),
  };
}
