/**
 * Model families for cross-vendor review (#238): a reviewer from the same family as the lead shares its blind
 * spots and tends to favour its own work (Panickssery, Bowman & Feng, NeurIPS 2024), so "another vendor"
 * means another family of models, not another endpoint. A gateway (OpenRouter, Magpie, OrcaRouter, a local
 * server) can serve any family, so the family comes from the model's name before the endpoint's.
 */

export type VendorFamily = string;

/** Model-name patterns, tried in order on the part after any `vendor/` prefix. */
const NAME_PATTERNS: ReadonlyArray<readonly [RegExp, VendorFamily]> = [
  [/claude/i, "anthropic"],
  [/gemini|gemma/i, "google"],
  [/deepseek/i, "deepseek"],
  [/qwen|qwq/i, "qwen"],
  [/kimi|moonshot/i, "kimi"],
  [/minimax|abab/i, "minimax"],
  [/glm|chatglm/i, "zhipu"],
  [/llama/i, "meta"],
  [/mistral|mixtral|codestral|magistral|devstral/i, "mistral"],
  [/grok/i, "xai"],
  [/^(gpt|o\d|chatgpt|codex)/i, "openai"],
];

/** `vendor/` prefixes as gateways write them. */
const PREFIX_FAMILIES: Readonly<Record<string, VendorFamily>> = {
  anthropic: "anthropic",
  openai: "openai",
  google: "google",
  deepseek: "deepseek",
  qwen: "qwen",
  alibaba: "qwen",
  moonshotai: "kimi",
  minimax: "minimax",
  "z-ai": "zhipu",
  zhipuai: "zhipu",
  "meta-llama": "meta",
  mistralai: "mistral",
  "x-ai": "xai",
};

/** Built-in providers that serve one family only. */
const PROVIDER_FAMILIES: Readonly<Record<string, VendorFamily>> = {
  anthropic: "anthropic",
  openai: "openai",
  gemini: "google",
  deepseek: "deepseek",
  qwen: "qwen",
  kimi: "kimi",
  minimax: "minimax",
};

/**
 * The family of a model, or undefined when neither its name nor its provider tells (a router like
 * `orcarouter/auto`, or a custom name on a gateway): such a model is never counted as a second vendor.
 */
export function vendorFamily(provider: string, model: string): VendorFamily | undefined {
  const name = model.trim().replace(/^~/, "");
  const slash = name.indexOf("/");
  if (slash > 0) {
    const byPrefix = PREFIX_FAMILIES[name.slice(0, slash).toLowerCase()];
    if (byPrefix) return byPrefix;
  }
  const bare = slash > 0 ? name.slice(slash + 1) : name;
  for (const [pattern, family] of NAME_PATTERNS) if (pattern.test(bare)) return family;
  return PROVIDER_FAMILIES[provider];
}
