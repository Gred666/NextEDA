import { ProviderRegistry } from "@nexteda/agent-runtime";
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
