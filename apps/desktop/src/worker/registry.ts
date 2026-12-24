import { detectContextWindows, ProviderRegistry } from "@nexteda/agent-runtime";
import type { WorkerConfig } from "../shared/agent-protocol";
import { CUSTOM_DEFAULT_WINDOW, KEY_ENV } from "../shared/settings";

/**
 * Worker 用的厂商登记表：内置预设，加上自定义兼容端点（厂商 id 为 custom，密钥从环境变量读，和内置预设一样的
 * $ENV 写法），再把用户在设置页选的上下文按厂商和模型名记上（#238）：它是整理历史前最多用到多少，不超过
 * 模型窗口；模型的窗口什么都没说时，它也当窗口用。自定义端点两样都没有时按 `CUSTOM_DEFAULT_WINDOW` 算。内置厂商没选的不记，运行时按厂商公布的数和 models.dev
 * 快照的窗口，都没有的按默认水位折叠。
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
    registry.register({ ...found, contextLimits: { ...found.contextLimits, [model]: tokens } });
  }
  return registry;
}

/**
 * 自定义端点的模型窗口从端点自己的接口读（#238）：`/models` 列表（OpenRouter、vLLM、SGLang），本机 Ollama 再问
 * `/api/ps` 和 `/api/show`。Ollama 的模型要先加载才报真实窗口，所以启动时读一次，之后每轮结束再读还没读到的，
 * 最多 3 次。读到的是模型窗口，用户选的上下文不超过它；读不到就按用户选的，没选按 32K。
 */
export function customWindowProbe(
  registry: ProviderRegistry,
  config: Pick<WorkerConfig, "custom">,
  models: string[],
  fetchImpl?: typeof fetch,
): () => Promise<void> {
  const pending = new Set(models);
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
