import type { WorkerConfig } from "../shared/agent-protocol";
import type { ProjectView } from "../shared/project";
import {
  envKeyAllowed,
  KEY_ENV,
  modelSpec,
  PROVIDER_IDS,
  type ProviderId,
  type Settings,
} from "../shared/settings";
import type { HostLocation } from "./host-locate";

/**
 * 启动 Worker 要的配置和环境：设置页保存的内容为底，环境变量覆盖（开发和 e2e 用）。
 * 项目目录来自用户打开的文件夹（`NEXTEDA_PROJECT_DIR` 能覆盖，开发和测试用）；没有项目一律只读，
 * 有项目也默认只读，用户在界面上信任这个项目（或开发时设 `NEXTEDA_TRUST=1`）才放开本机 shell 和写项目目录。
 * 密钥只进 Worker 的进程环境（运行时按 `$ANTHROPIC_API_KEY` 等展开），不进配置对象。
 */
export function workerLaunch(
  processEnv: Readonly<Record<string, string | undefined>>,
  settings: Settings,
  keys: Partial<Record<ProviderId, string>>,
  project: ProjectView = { dir: null, trusted: false },
  host?: HostLocation,
): { config: WorkerConfig; env: Record<string, string | undefined> } {
  const envDir = processEnv.NEXTEDA_PROJECT_DIR?.trim() || undefined;
  const projectDir = envDir ?? project.dir ?? undefined;
  const trusted = envDir ? processEnv.NEXTEDA_TRUST === "1" : project.trusted;
  const baseUrl = processEnv.NEXTEDA_BASE_URL?.trim() || undefined;
  const envModel = processEnv.NEXTEDA_MODEL?.trim() || undefined;
  const lead = envModel ?? modelSpec(settings.lead);
  // 环境变量换了主程模型时，设置页给原来那个模型填的窗口不算数
  const windows = [...(envModel ? [] : [settings.lead]), ...(settings.reviewer ? [settings.reviewer] : [])]
    .filter((c) => c.contextWindow !== undefined)
    .map((c) => ({ provider: c.provider, model: c.model, tokens: c.contextWindow as number }));
  const env = { ...processEnv };
  // 没同意用的环境变量密钥不给 Worker。Windows 的环境变量名不分大小写，复制出来的对象分
  const blocked = new Set(
    PROVIDER_IDS.filter((id) => !envKeyAllowed(settings, processEnv, id)).map((id) => KEY_ENV[id]),
  );
  for (const name of Object.keys(env)) if (blocked.has(name.toUpperCase())) delete env[name];
  // 设置页保存的密钥压过继承来的同名环境变量
  for (const [id, key] of Object.entries(keys) as [ProviderId, string][]) env[KEY_ENV[id]] = key;
  return {
    config: {
      model: lead,
      ...(settings.reviewer ? { reviewer: modelSpec(settings.reviewer) } : {}),
      ...(settings.custom ? { custom: settings.custom } : {}),
      ...(windows.length > 0 ? { contextWindows: windows } : {}),
      ...(baseUrl ? { baseUrl } : {}),
      ...(projectDir ? { projectDir } : {}),
      readonly: !projectDir || !trusted,
      ...(positiveInt(processEnv.NEXTEDA_BOARD_POLL_MS)
        ? { boardPollMs: positiveInt(processEnv.NEXTEDA_BOARD_POLL_MS) }
        : {}),
      ...(projectDir && host
        ? { host: withReviewTimeout(host, processEnv.NEXTEDA_HOST_REVIEW_TIMEOUT_SECS) }
        : {}),
    },
    env,
  };
}

const positiveInt = (raw: string | undefined): number | undefined => {
  const n = Number(raw);
  return Number.isInteger(n) && n > 0 ? n : undefined;
};

/** `NEXTEDA_HOST_REVIEW_TIMEOUT_SECS`：宿主等人回答的秒数，测试里调短；不是正整数就不用 */
function withReviewTimeout(host: HostLocation, raw: string | undefined): NonNullable<WorkerConfig["host"]> {
  const secs = positiveInt(raw);
  return secs ? { ...host, reviewTimeoutSecs: secs } : host;
}
