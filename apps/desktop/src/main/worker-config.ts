import type { WorkerConfig } from "../shared/agent-protocol";
import { KEY_ENV, modelSpec, type ProviderId, type Settings } from "../shared/settings";

/**
 * 启动 Worker 要的配置和环境：设置页保存的内容为底，环境变量覆盖（开发和 e2e 用）。
 * 没有项目目录一律只读，这样不会在不明目录里开 shell 或写会话文件；有项目目录也默认只读，
 * 要放开本机 shell 得显式信任（`NEXTEDA_TRUST=1`，界面上的信任选择在打开项目文件夹的 PR 里做）。
 * 密钥只进 Worker 的进程环境（运行时按 `$ANTHROPIC_API_KEY` 等展开），不进配置对象。
 */
export function workerLaunch(
  processEnv: Readonly<Record<string, string | undefined>>,
  settings: Settings,
  keys: Partial<Record<ProviderId, string>>,
): { config: WorkerConfig; env: Record<string, string | undefined> } {
  const projectDir = processEnv.NEXTEDA_PROJECT_DIR?.trim() || undefined;
  const baseUrl = processEnv.NEXTEDA_BASE_URL?.trim() || undefined;
  const lead = processEnv.NEXTEDA_MODEL?.trim() || modelSpec(settings.lead);
  const env = { ...processEnv };
  // 设置页保存的密钥压过继承来的同名环境变量
  for (const [id, key] of Object.entries(keys) as [ProviderId, string][]) env[KEY_ENV[id]] = key;
  return {
    config: {
      model: lead,
      ...(settings.reviewer ? { reviewer: modelSpec(settings.reviewer) } : {}),
      ...(settings.custom ? { custom: settings.custom } : {}),
      ...(baseUrl ? { baseUrl } : {}),
      ...(projectDir ? { projectDir } : {}),
      readonly: !projectDir || processEnv.NEXTEDA_TRUST !== "1",
    },
    env,
  };
}
