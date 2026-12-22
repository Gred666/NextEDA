import type { TurnTarget } from "@nexteda/agent-runtime";
import type { WorkerConfig } from "../shared/agent-protocol";

/**
 * 主程的模型目标。桌面端是人在回路里，经常停顿超过 5 分钟，Anthropic 的缓存默认的 5 分钟会在两次发言之间过期，
 * 所以前缀缓存用 1 小时（`promptCacheTtl: "1h"`）。这个字段对 provider 为 anthropic 的目标生效，也对 qwen 厂商的
 * qwen4-max、qwen4-35b-a3b 生效（百炼自动断点带 `ttl: "1h"`，创建约按输入价 200%）；运行时对 Anthropic 兼容端点
 * （DeepSeek、Qwen、自定义端点）一律退回 5 分钟，不发它们可能不认的 `ttl`。
 */
export function leadTarget(
  config: Pick<WorkerConfig, "baseUrl">,
  spec: { provider: string; model: string; effort?: TurnTarget["effort"] },
): TurnTarget {
  return {
    provider: spec.provider,
    model: spec.model,
    effort: spec.effort ?? "medium",
    promptCacheTtl: "1h",
    ...(config.baseUrl ? { baseUrl: config.baseUrl } : {}),
  };
}
