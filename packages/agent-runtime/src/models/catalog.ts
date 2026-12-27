import { MODELS_DEV_LIMITS, MODELS_DEV_PRESET_SOURCES } from "./models-dev-snapshot.js";
import {
  BUILTIN_PROVIDER_PRESETS,
  type ModelCatalog,
  type ProviderRegistry,
  setDefaultModelCatalog,
} from "./registry.js";
import type { ProviderConfig } from "./types.js";

/**
 * Gateway presets whose model ids name the model they relay (`anthropic/claude-…` or a bare vendor id), so
 * the snapshot's window for that model holds there too. Not Ollama: its window is whatever `num_ctx` it is
 * sent, and a snapshot window there would make it allocate that much.
 */
const NAMED_MODEL_GATEWAYS = new Set([
  "openrouter",
  "magpie",
  "magpie-anthropic",
  "orcarouter",
  "orcarouter-local",
]);

/** The vendors a gateway's bare model id is looked up in, in this order. */
const VENDOR_SOURCES = [
  "anthropic",
  "openai",
  "google",
  "deepseek",
  "alibaba-cn",
  "moonshotai-cn",
  "minimax-cn",
];

/** models.dev writes `claude-fable-5-1` for Anthropic and `claude-fable-5.1` on OpenRouter. */
function normalise(id: string): string {
  return id.toLowerCase().replace(/\./g, "-");
}

/** [context, output] of one model in one source. */
function limitsOf(source: string, model: string): readonly number[] | undefined {
  const table = MODELS_DEV_LIMITS[source];
  if (!table) return undefined;
  if (table[model]) return table[model];
  const wanted = normalise(model);
  for (const [id, limits] of Object.entries(table)) if (normalise(id) === wanted) return limits;
  return undefined;
}

const lookup = (source: string, model: string) => limitsOf(source, model)?.[0];

/**
 * [context, output] of a model served over the Messages API: from the provider's own table, else by name
 * from Anthropic's, since a relay's Claude is the same model and takes the same `max_tokens`.
 */
function messagesModelLimits(providerId: string, model: string): readonly number[] | undefined {
  const source = MODELS_DEV_PRESET_SOURCES[providerId];
  return (
    (source === undefined ? undefined : limitsOf(source, model)) ??
    limitsOf("anthropic", model.slice(model.lastIndexOf("/") + 1))
  );
}

/**
 * The most a reply is let run to by default: what Anthropic suggests starting at for deep effort
 * (platform.claude.com, build-with-claude/effort, read 2026-12-26). Only what is generated is billed.
 */
const DEFAULT_OUTPUT_CEILING = 64_000;
/** For a model nothing is known about: more could be refused outright, and a cut reply is continued. */
const UNKNOWN_OUTPUT = 8_192;

/**
 * `max_tokens` for a Messages request whose caller set none: the model's own limit, at most the ceiling,
 * and at most a quarter of its window so a small one keeps room for the conversation.
 */
export function messagesOutputLimit(registry: ProviderRegistry, providerId: string, model: string): number {
  const limits = messagesModelLimits(providerId, model);
  const own = registry.listedOutput(providerId, model) ?? limits?.[1] ?? UNKNOWN_OUTPUT;
  const window = registry.knownWindow(providerId, model) ?? limits?.[0];
  return Math.max(1, Math.min(own, DEFAULT_OUTPUT_CEILING, window ? Math.floor(window / 4) : own));
}

/**
 * A model's context window from the models.dev snapshot (#238), or undefined. On a shipped vendor's own
 * endpoint the vendor's table is asked; on a gateway that relays named models, OpenRouter's table by the
 * full id, then the vendors' tables by the id after its last `/`. A shipped vendor pointed at another
 * address, or a provider we don't ship, gets nothing: a relay may serve a smaller window than the vendor.
 */
export const modelsDevWindow: ModelCatalog = (providerId, model, provider?: ProviderConfig) => {
  const shipped = BUILTIN_PROVIDER_PRESETS.find((p) => p.id === providerId);
  if (!shipped || (provider && provider.baseUrl !== shipped.baseUrl)) return undefined;
  if (NAMED_MODEL_GATEWAYS.has(providerId)) {
    const routed = lookup("openrouter", model);
    if (routed !== undefined) return routed;
    const bare = model.slice(model.lastIndexOf("/") + 1);
    for (const source of VENDOR_SOURCES) {
      const hit = lookup(source, bare);
      if (hit !== undefined) return hit;
    }
    return undefined;
  }
  const source = MODELS_DEV_PRESET_SOURCES[providerId];
  return source === undefined ? undefined : lookup(source, model);
};

setDefaultModelCatalog(modelsDevWindow);
