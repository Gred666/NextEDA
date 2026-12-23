import { MODELS_DEV_LIMITS, MODELS_DEV_PRESET_SOURCES } from "./models-dev-snapshot.js";
import { BUILTIN_PROVIDER_PRESETS, type ModelCatalog, setDefaultModelCatalog } from "./registry.js";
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

function lookup(source: string, model: string): number | undefined {
  const table = MODELS_DEV_LIMITS[source];
  if (!table) return undefined;
  const exact = table[model]?.[0];
  if (exact !== undefined) return exact;
  const wanted = normalise(model);
  for (const [id, limits] of Object.entries(table)) if (normalise(id) === wanted) return limits[0];
  return undefined;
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
