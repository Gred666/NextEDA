import {
  ModelRouter,
  OfficialSdkTransport,
  type ProviderRegistry,
  parseModelSpec,
  type RoutingConfig,
  type TurnTarget,
} from "@nexteda/agent-runtime";
import type { WorkerConfig } from "../shared/agent-protocol";
import { KEY_ENV, PROVIDER_IDS } from "../shared/settings";
import { customWindowProbe, providerRegistry } from "./registry";
import { leadTarget } from "./target";

/** 模型这一块里能在对话中途换掉的部分 */
export type ModelConfig = Pick<WorkerConfig, "model" | "reviewer" | "custom" | "contextWindows" | "baseUrl">;

function parse(config: ModelConfig) {
  const spec = parseModelSpec(config.model);
  if (!spec)
    throw new Error(`模型写法不对：「${config.model}」，应为 provider/model 或 provider/model#effort`);
  const reviewer = config.reviewer ? parseModelSpec(config.reviewer) : undefined;
  if (config.reviewer && !reviewer) throw new Error(`复核模型写法不对：「${config.reviewer}」`);
  return { spec, reviewer };
}

/**
 * 运行时要的模型部件。换模型只换里面的内容（登记表、路由、主程目标），对象还是那几个，
 * 所以对话历史、宿主连接和还开着的东西都不动。
 */
export function liveModels(initial: ModelConfig) {
  let current = parse(initial);
  const registry: ProviderRegistry = providerRegistry(initial);
  const transport = new OfficialSdkTransport({ registry });
  const routing: RoutingConfig = {
    default: current.spec,
    ...(current.reviewer ? { overrides: { reviewer: current.reviewer } } : {}),
  };
  const router = new ModelRouter({ registry, transport, routing });
  const prober = (config: ModelConfig) =>
    customWindowProbe(
      registry,
      config,
      [current.spec, current.reviewer].filter((s) => s?.provider === "custom").map((s) => s?.model ?? ""),
    );
  let probe = prober(initial);
  let target: TurnTarget = leadTarget(initial, current.spec);
  void probe();
  return {
    transport,
    router,
    spec: () => current.spec,
    target: () => target,
    probeWindows: () => probe(),
    apply(config: ModelConfig): TurnTarget {
      current = parse(config);
      const fresh = providerRegistry(config);
      for (const id of PROVIDER_IDS) {
        const provider = fresh.get(id);
        if (provider) registry.register(provider);
      }
      routing.default = current.spec;
      routing.overrides = current.reviewer ? { reviewer: current.reviewer } : {};
      target = leadTarget(config, current.spec);
      probe = prober(config);
      void probe();
      return target;
    },
  };
}

/** 主进程给的密钥换进进程环境：运行时发请求时才读 `$…_API_KEY`。没给的就是删掉了 */
export function setKeys(env: Record<string, string | undefined>, keys: Record<string, unknown>): void {
  for (const id of PROVIDER_IDS) {
    const key = keys[KEY_ENV[id]];
    if (typeof key === "string" && key !== "") env[KEY_ENV[id]] = key;
    else delete env[KEY_ENV[id]];
  }
}
