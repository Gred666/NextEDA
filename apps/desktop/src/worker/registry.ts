import { detectContextWindows, ProviderRegistry } from "@nexteda/agent-runtime";
import type { WorkerConfig } from "../shared/agent-protocol";
import { CUSTOM_DEFAULT_WINDOW, KEY_ENV } from "../shared/settings";

/**
 * Worker 用的厂商登记表：内置预设，加上自定义兼容端点（厂商 id 为 custom，密钥从环境变量读，和内置预设一样的
 * $ENV 写法），再把用户在设置页填的上下文窗口按厂商和模型名记上（#238）。自定义端点的模型没填窗口时按
 * `CUSTOM_DEFAULT_WINDOW` 算；内置厂商没填的不记，运行时照旧按默认水位折叠。
 */
export function providerRegistry(config: Pick<WorkerConfig, "custom" | "contextWindows">): ProviderRegistry {
  const registry = new ProviderRegistry(
    config.custom
      ? [
          {
            id: "custom",
            name: "自定义兼容端点",
            wireApi: config.custom.wireApi,
            baseUrl: config.custom.baseUrl,
            apiKeys: [`$${KEY_ENV.custom}`],
            defaultContextWindow: CUSTOM_DEFAULT_WINDOW,
          },
        ]
      : [],
  );
  for (const { provider, model, tokens } of config.contextWindows ?? []) {
    const found = registry.get(provider);
    if (!found) continue;
    registry.register({ ...found, contextWindows: { ...found.contextWindows, [model]: tokens } });
  }
  return registry;
}

/**
 * 自定义端点的模型窗口从端点自己的接口读（#238）：`/models` 列表（OpenRouter、vLLM、SGLang），本机 Ollama 再问
 * `/api/ps` 和 `/api/show`。用户在设置页填了窗口的模型不读。Ollama 的模型要先加载才报真实窗口，所以启动时读一次，
 * 之后每轮结束再读还没读到的，最多 3 次。读到的低于用户填的、高于 32K 的默认值；读不到照旧按 32K。
 */
export function customWindowProbe(
  registry: ProviderRegistry,
  config: Pick<WorkerConfig, "custom" | "contextWindows">,
  models: string[],
  fetchImpl?: typeof fetch,
): () => Promise<void> {
  const stated = new Set(
    (config.contextWindows ?? []).filter((w) => w.provider === "custom").map((w) => w.model),
  );
  const pending = new Set(models.filter((m) => !stated.has(m)));
  let tries = 0;
  let running: Promise<void> | undefined;
  return () => {
    if (!config.custom || pending.size === 0 || tries >= 3) return Promise.resolve();
    running ??= (async () => {
      tries++;
      try {
        const found = await detectContextWindows(registry, "custom", [...pending], {
          ...(fetchImpl ? { fetchImpl } : {}),
        });
        for (const model of Object.keys(found)) pending.delete(model);
      } finally {
        running = undefined;
      }
    })();
    return running;
  };
}
