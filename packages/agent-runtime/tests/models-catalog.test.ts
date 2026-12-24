import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
// @ts-expect-error: a plain .mjs build script with no type declarations
import { providerTable, readLimits } from "../scripts/models-dev-snapshot.mjs";
import {
  DEFAULT_CONTEXT_LIMIT_TOKENS,
  MODELS_DEV_LICENSE,
  MODELS_DEV_SOURCE,
  ModelRouter,
  type ModelTransport,
  modelsDevWindow,
  ProviderRegistry,
  resolveWaterMarks,
  UNKNOWN_MODEL_WINDOW,
} from "../src/index.js";
import { MODELS_DEV_LIMITS } from "../src/models/models-dev-snapshot.js";

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

const noTransport: ModelTransport = {
  complete: async () => {
    throw new Error("not called");
  },
};

describe("the models.dev snapshot as the registry's catalog (#238)", () => {
  it("gives a shipped vendor's model its window with no network", () => {
    const registry = new ProviderRegistry();
    expect(registry.contextWindow("anthropic", "claude-opus-5-5")).toBe(1_000_000);
    expect(registry.contextWindow("anthropic", "claude-haiku-4-5")).toBe(200_000);
    expect(registry.contextWindow("qwen", "qwen4-max")).toBe(1_000_000);
    expect(registry.contextWindow("deepseek", "deepseek-v4-flash")).toBe(1_048_576);
    expect(registry.contextWindow("gemini", "gemini-3.1-flash-lite")).toBe(1_048_576);
  });

  it("keeps the order: stated, then read, then the snapshot, then the provider's default", () => {
    const registry = new ProviderRegistry([
      {
        ...(new ProviderRegistry().get("anthropic") as NonNullable<ReturnType<ProviderRegistry["get"]>>),
        contextWindows: { "claude-opus-5-5": 400_000 },
        defaultContextWindow: 50_000,
      },
    ]);
    // A stated window beats the snapshot.
    expect(registry.contextWindow("anthropic", "claude-opus-5-5")).toBe(400_000);
    // The snapshot beats the provider default.
    expect(registry.contextWindow("anthropic", "claude-haiku-4-5")).toBe(200_000);
    // A model the snapshot lacks falls to the provider default.
    expect(registry.contextWindow("anthropic", "claude-next")).toBe(50_000);
    // A window read from the endpoint beats the snapshot too.
    registry.rememberDetectedWindow("anthropic", "claude-haiku-4-5", 150_000);
    expect(registry.contextWindow("anthropic", "claude-haiku-4-5")).toBe(150_000);
    // And a server's refusal caps all of them.
    registry.capContextWindow("anthropic", "claude-haiku-4-5", 100_000);
    expect(registry.contextWindow("anthropic", "claude-haiku-4-5")).toBe(100_000);
  });

  it("looks a gateway's model up by its name: OpenRouter's table first, then the vendor's", () => {
    const registry = new ProviderRegistry();
    expect(registry.contextWindow("openrouter", "anthropic/claude-haiku-4.5")).toBe(200_000);
    // Magpie relays bare Anthropic ids; OrcaRouter writes OpenRouter-style ids.
    expect(registry.contextWindow("magpie-anthropic", "claude-opus-5-5")).toBe(1_000_000);
    expect(registry.contextWindow("orcarouter", "anthropic/claude-fable-5.1")).toBe(1_000_000);
    // A model only OpenRouter lists comes from its table, by the full id.
    expect(registry.contextWindow("openrouter", "amazon/nova-2-lite-v1")).toBe(
      MODELS_DEV_LIMITS.openrouter?.["amazon/nova-2-lite-v1"]?.[0],
    );
    expect(registry.contextWindow("openrouter", "amazon/nova-2-lite-v1")).not.toBe(UNKNOWN_MODEL_WINDOW);
    // A dated vendor id OpenRouter doesn't list comes from the vendor's table, by the part after the `/`.
    expect(registry.contextWindow("orcarouter", "anthropic/claude-haiku-4-5-20251001")).toBe(200_000);
    // `claude-fable-5.1` and `claude-fable-5-1` name the same model.
    expect(modelsDevWindow("magpie", "claude-fable-5.1", undefined)).toBe(1_000_000);
  });

  it("gives an unknown model on a gateway, or any model on an endpoint we don't ship, the 32K default", () => {
    const registry = new ProviderRegistry([
      { id: "relay", name: "Relay", wireApi: "openai-chat-completions", baseUrl: "https://relay.example/v1" },
    ]);
    expect(registry.contextWindow("openrouter", "someone/new-model")).toBe(UNKNOWN_MODEL_WINDOW);
    // A relay serving a known model name still gets 32K: it may serve less than the vendor does.
    expect(registry.contextWindow("relay", "claude-opus-5-5")).toBe(UNKNOWN_MODEL_WINDOW);
    expect(registry.contextWindow("nobody", "claude-opus-5-5")).toBe(UNKNOWN_MODEL_WINDOW);
    // A shipped vendor's own endpoint with a model nobody knows keeps no window (the 80K / 30K marks).
    expect(registry.contextWindow("anthropic", "claude-next")).toBeUndefined();
  });

  it("ignores the snapshot for a shipped vendor pointed at another address", () => {
    const shipped = new ProviderRegistry().get("anthropic");
    if (!shipped) throw new Error("expected the anthropic preset");
    const registry = new ProviderRegistry([{ ...shipped, baseUrl: "https://my-relay.example" }]);
    expect(registry.contextWindow("anthropic", "claude-opus-5-5")).toBe(UNKNOWN_MODEL_WINDOW);
  });

  it("leaves Ollama on its num_ctx default, even for a model name the snapshot knows", () => {
    const registry = new ProviderRegistry();
    expect(registry.contextWindow("ollama", "deepseek-v4-flash")).toBe(32_768);
    expect(registry.contextWindow("ollama", "qwen4-max")).toBe(32_768);
  });

  it("asks no catalog when told not to, and a given one instead of the default", () => {
    const registry = new ProviderRegistry();
    registry.useCatalog(null);
    expect(registry.contextWindow("anthropic", "claude-opus-5-5")).toBeUndefined();
    registry.useCatalog((provider, model) => (provider === "anthropic" && model === "x" ? 9_000 : undefined));
    expect(registry.contextWindow("anthropic", "x")).toBe(9_000);
    expect(registry.contextWindow("anthropic", "claude-opus-5-5")).toBeUndefined();
  });

  it("feeds the fold marks: a 32K unknown model folds early, a known large one at the default limit", () => {
    const registry = new ProviderRegistry([
      { id: "local", name: "Local", wireApi: "openai-chat-completions", baseUrl: "http://127.0.0.1:8000/v1" },
    ]);
    const marks = (provider: string, model: string) =>
      resolveWaterMarks({
        contextWindowTokens: new ModelRouter({
          registry,
          transport: noTransport,
          routing: { default: { provider, model } },
        }).contextWindowFor("lead"),
      });
    expect(marks("local", "whatever")).toEqual(
      resolveWaterMarks({ contextWindowTokens: UNKNOWN_MODEL_WINDOW }),
    );
    expect(marks("local", "whatever").highWaterTokens).toBe(19_660); // 60% of 32K, under the 80K default
    expect(marks("anthropic", "claude-opus-5-5")).toEqual(
      resolveWaterMarks({ contextWindowTokens: 1_000_000 }),
    );
    expect(marks("anthropic", "claude-opus-5-5").highWaterTokens).toBe(DEFAULT_CONTEXT_LIMIT_TOKENS);
    // A shipped vendor's unknown model keeps the defaults.
    expect(marks("anthropic", "claude-next")).toEqual({ highWaterTokens: 80_000, lowWaterTokens: 30_000 });
  });

  it("ships with the MIT licence and the commit it came from", () => {
    expect(MODELS_DEV_LICENSE).toMatch(/^MIT License\n\nCopyright \(c\) 2025 models\.dev/);
    expect(MODELS_DEV_LICENSE).toContain(
      "The above copyright notice and this permission notice shall be included",
    );
    expect(MODELS_DEV_SOURCE.commit).toMatch(/^[0-9a-f]{40}$/);
    for (const table of Object.values(MODELS_DEV_LIMITS))
      for (const limits of Object.values(table)) expect(limits[0]).toBeGreaterThan(0);
  });
});

describe("the snapshot generator", () => {
  it("reads [limit] context and output, with underscores and comments, and the base model", () => {
    const text = [
      "# a comment",
      'base_model = "anthropic/claude-x"',
      "[capabilities]",
      "context = 5 # not a limit",
      "[limit]",
      "context = 1_000_000 # tokens",
      "output = 128_000",
      "[cost]",
      "output = 3",
    ].join("\n");
    expect(readLimits(text)).toEqual({ base: "anthropic/claude-x", context: 1_000_000, output: 128_000 });
  });

  it("takes a model's own limit, else its base model's, and leaves out models with none", () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-modelsdev-"));
    dirs.push(root);
    const put = (rel: string, text: string) => {
      mkdirSync(path.dirname(path.join(root, rel)), { recursive: true });
      writeFileSync(path.join(root, rel), text);
    };
    put("models/lab/base.toml", "[limit]\ncontext = 200_000\noutput = 64_000\n");
    put("providers/p/models/own.toml", 'base_model = "lab/base"\n[limit]\ncontext = 100_000\n');
    put("providers/p/models/inherits.toml", 'base_model = "lab/base"\n');
    put("providers/p/models/vendor/nested.toml", 'base_model = "lab/base"\n');
    put("providers/p/models/none.toml", 'base_model = "lab/missing"\n');
    expect(providerTable(root, "p")).toEqual({
      inherits: [200_000, 64_000],
      own: [100_000, 64_000],
      "vendor/nested": [200_000, 64_000],
    });
  });
});
