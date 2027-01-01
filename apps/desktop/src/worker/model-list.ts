// 给界面的模型清单：每家配好密钥的厂商有哪些能对话的模型、各自的上下文上限和思考档位（#238）。
import {
  discoverModelSpecs,
  listModels,
  modelEffort,
  type ProviderRegistry,
  type WorkflowRunOptions,
} from "@nexteda/agent-runtime";
import type { ModelInfo, ModelsReport, WorkerConfig } from "../shared/agent-protocol";
import { KEY_ENV, PROVIDER_IDS, type ProviderId } from "../shared/settings";

/** 一个模型现在已知的事实；不知道的不填 */
export function modelInfo(
  registry: ProviderRegistry,
  provider: string,
  id: string,
  name?: string,
): ModelInfo {
  const contextWindow = registry.contextWindow(provider, id);
  const effort = modelEffort(registry, provider, id);
  return {
    id,
    ...(name ? { name } : {}),
    ...(contextWindow ? { contextWindow } : {}),
    ...(effort
      ? {
          effort: {
            levels: [...effort.levels],
            ...(effort.default ? { default: effort.default } : {}),
          },
        }
      : {}),
  };
}

export interface ModelListDeps {
  registry: ProviderRegistry;
  env: Readonly<Record<string, string | undefined>>;
  /** 主程和复核正在用的模型 */
  current: { lead: { provider: string; model: string }; reviewer?: { provider: string; model: string } };
  fetchImpl?: typeof fetch;
}

/**
 * 向每家有密钥的厂商要一次模型列表（自定义端点要先配了网址），各家互不相等：一家列不出只带它自己的原因。
 * 正在用的模型单独给一份，列表取不到、名字是手输的也有它的档位和上限。错误原文先过 `redact`。
 */
export async function reportModels(
  config: Pick<WorkerConfig, "baseUrl" | "custom">,
  deps: ModelListDeps,
  redact: (text: string) => string,
): Promise<ModelsReport> {
  const { registry, current } = deps;
  const configured = PROVIDER_IDS.filter((id) =>
    id === "custom" ? config.custom !== undefined : !!deps.env[KEY_ENV[id]]?.trim(),
  );
  const providers = await Promise.all(
    configured.map(async (provider: ProviderId) => {
      const listing = await listModels(registry, provider, {
        env: deps.env,
        // 开发和测试把主程的请求指向别处时，它的列表也从那里要，不去打厂商的正式地址
        ...(config.baseUrl && provider === current.lead.provider ? { baseUrl: config.baseUrl } : {}),
        ...(deps.fetchImpl ? { fetchImpl: deps.fetchImpl } : {}),
      });
      return {
        provider,
        models: listing.models.map((m) => modelInfo(registry, provider, m.id, m.name)),
        filtered: listing.filtered,
        ...(listing.error ? { error: redact(listing.error) } : {}),
      };
    }),
  );
  const used = (c: { provider: string; model: string }) => ({
    provider: c.provider,
    ...modelInfo(registry, c.provider, c.model),
  });
  return {
    providers,
    lead: used(current.lead),
    ...(current.reviewer ? { reviewer: used(current.reviewer) } : {}),
  };
}

const PRICES_TIMEOUT_MS = 10_000;

/**
 * 流程限花费要用的标价，只有 OpenRouter 给。设置页没有这一家（密钥从环境变量来），上面的清单不会问它，也不带价格。
 * 每次核对现取：启动时没有网，后来有了也能用。取不到就当没有标价，核对时会说明。
 */
export const openRouterPrices =
  (
    registry: ProviderRegistry,
    env: Readonly<Record<string, string | undefined>>,
    fetchImpl: typeof fetch = fetch,
  ): NonNullable<WorkflowRunOptions["listing"]> =>
  async () => {
    const models = await discoverModelSpecs(registry, "openrouter", {
      env,
      fetchImpl: (url, init) => fetchImpl(url, { ...init, signal: AbortSignal.timeout(PRICES_TIMEOUT_MS) }),
    }).catch(() => []);
    return ({ model }) => models.find((m) => m.id === model);
  };
