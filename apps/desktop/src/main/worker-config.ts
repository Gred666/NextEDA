import type { WorkerConfig } from "../shared/agent-protocol";

export const DEFAULT_MODEL = "anthropic/claude-sonnet-5-5";
/**
 * 过渡期的配置入口（打开项目文件夹的界面做完后换掉）：只读环境变量，不碰渲染进程。
 * 没有项目目录一律只读，这样不会在不明目录里开 shell 或写会话文件。
 */
export function workerConfigFromEnv(env: Readonly<Record<string, string | undefined>>): WorkerConfig {
  const projectDir = env.NEXTEDA_PROJECT_DIR?.trim() || undefined;
  const baseUrl = env.NEXTEDA_BASE_URL?.trim() || undefined;
  return {
    model: env.NEXTEDA_MODEL?.trim() || DEFAULT_MODEL,
    ...(baseUrl ? { baseUrl } : {}),
    ...(projectDir ? { projectDir } : {}),
    readonly: !projectDir || env.NEXTEDA_READONLY === "1",
  };
}
